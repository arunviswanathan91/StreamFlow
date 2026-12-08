//! Checks of a compensation matrix BEFORE (or after) it is applied: any matrix in the editor (calculated, imported,
//! embedded or edited by hand) is applied on the fly to a sample's raw detector values.
//!
//! * Residual correlation (the old engine's `comp_residual`): the Pearson r of every pair of compensated channels.
//!   After good compensation a single-stain control shows no correlation between its own channel and the others;
//!   |r| > 0.2 flags the pair: r > 0 = under-compensated (spill still there), r < 0 = over-compensated. In a STAINED
//!   sample, markers that are truly co-expressed also correlate, so a flag there is a question, not a verdict.
//! * Before/after: the raw and the compensated values of any two detectors, for a side-by-side picture.
//!
//! Large files are thinned to evenly spaced events (no randomness, so the numbers repeat).

use crate::sample::{CompInfo, LoadedSample};
use sf_core::compensation::{Compensation, Mode};
use sf_core::stats;

/// |r| above this is flagged (the old engine's default).
pub const RESIDUAL_THRESHOLD: f64 = 0.2;
/// At most this many events are used.
pub const MAX_EVENTS: usize = 50_000;

#[derive(Debug, Clone, PartialEq)]
pub struct Flag {
    pub a: usize,
    pub b: usize,
    pub r: f64,
}

impl Flag {
    /// "under" when spill remains (r > 0), "over" when too much was removed (r < 0).
    pub fn verdict(&self) -> &'static str {
        if self.r > 0.0 { "under-compensated" } else { "over-compensated" }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Residual {
    pub detectors: Vec<String>,
    /// `k x k` Pearson r, row-major; NaN where a channel is constant.
    pub r: Vec<f64>,
    /// Pairs with |r| above the threshold, strongest first.
    pub flagged: Vec<Flag>,
    /// Events used.
    pub n: usize,
}

/// Evenly spaced event rows, at most `max`.
fn rows(n: usize, max: usize) -> Vec<usize> {
    if n <= max {
        (0..n).collect()
    } else {
        (0..max).map(|k| k * n / max).collect()
    }
}

/// The raw detector values of the chosen rows (`rows.len() x k`, row-major) and the same compensated with `matrix`.
pub fn raw_and_compensated(sample: &LoadedSample, matrix: &CompInfo, mode: Mode, max: usize) -> Result<(Vec<f32>, Vec<f32>), String> {
    let k = matrix.detectors.len();
    if k == 0 {
        return Err("the matrix has no detectors".into());
    }
    let cols: Vec<usize> = matrix.detectors.iter().map(|d| sample.channel_index(d).ok_or_else(|| format!("{} has no detector {d}", sample.name))).collect::<Result<_, _>>()?;
    let d = sample.channels.len();
    let pick = rows(sample.n_events, max);
    let mut raw = Vec::with_capacity(pick.len() * k);
    for &r in &pick {
        for &c in &cols {
            raw.push(sample.events[r * d + c]);
        }
    }
    let comp_m = Compensation::new(matrix.detectors.clone(), matrix.spill.clone()).map_err(|e| format!("{e:?}"))?;
    let mut comp = raw.clone();
    comp_m.apply(&mut comp, k, &(0..k).collect::<Vec<_>>(), mode).map_err(|e| format!("{e:?}"))?;
    Ok((raw, comp))
}

/// Residual correlation of the compensated detectors of `sample` under `matrix`.
pub fn residual(sample: &LoadedSample, matrix: &CompInfo, mode: Mode, threshold: f64) -> Result<Residual, String> {
    let k = matrix.detectors.len();
    if k < 2 {
        return Err("a residual check needs at least two detectors".into());
    }
    let (raw, comp) = raw_and_compensated(sample, matrix, mode, MAX_EVENTS)?;
    // saturated events (at a detector's maximum) are left out: compensated, they land far off and rule a correlation
    let tops: Vec<f64> = matrix.detectors.iter().map(|d| sample.channel_index(d).and_then(|c| sample.ranges.get(c).copied()).unwrap_or(0.0)).collect();
    let rows: Vec<usize> = (0..comp.len() / k).filter(|&i| (0..k).all(|j| !(tops[j] > 0.0) || (raw[i * k + j] as f64) < 0.999 * tops[j])).collect();
    let n = rows.len();
    if n < 3 {
        return Err(format!("{} has too few events", sample.name));
    }
    let col = |j: usize| -> Vec<f64> { rows.iter().map(|&i| comp[i * k + j] as f64).collect() };
    let columns: Vec<Vec<f64>> = (0..k).map(col).collect();
    let mut r = vec![f64::NAN; k * k];
    let mut flagged = Vec::new();
    for a in 0..k {
        r[a * k + a] = 1.0;
        for b in (a + 1)..k {
            let v = sf_core::stats::correlation(&columns[a], &columns[b]);
            r[a * k + b] = v;
            r[b * k + a] = v;
            if v.is_finite() && v.abs() > threshold {
                flagged.push(Flag { a, b, r: v });
            }
        }
    }
    flagged.sort_by(|x, y| y.r.abs().total_cmp(&x.r.abs()));
    Ok(Residual { detectors: matrix.detectors.clone(), r, flagged, n })
}

/// How a single-stain control's positive population is tilted after compensation, in every other detector: the
/// slope of y against x WITHIN the positive events (Sievers-Theil-Sen through quantile bins), i.e. how far y drifts
/// as the stain goes from dim-positive to bright. That is what the eye judges on the picture (flat, tilted up or
/// down), and it is not the medians method's own measure, so a medians matrix cannot pass it by construction. A
/// correlation over all events misses it when the stained population is small. `(detector, residual slope, drift
/// across the population's 5th to 95th percentile, noise, offset)`; noise is the robust SD of y in the positives;
/// offset is how far the positives' median sits above the negatives' in y, as a fraction of the stain's own rise
/// (positives' minus negatives' median in the stained detector): a flat but raised population is the stained cells'
/// own autofluorescence, which no spillover value can remove.
pub fn bright_residuals(sample: &LoadedSample, matrix: &CompInfo, mode: Mode, stained: &str, unstained_cut: Option<f64>) -> Result<(usize, Vec<(String, f64, f64, f64, f64)>), String> {
    let k = matrix.detectors.len();
    let xi = matrix.detectors.iter().position(|d| d == stained).ok_or_else(|| format!("{stained} is not in the matrix"))?;
    let (raw, comp) = raw_and_compensated(sample, matrix, mode, MAX_EVENTS)?;
    let n = comp.len() / k;
    // saturated events (at a detector's maximum) are left out: their true value is unknown
    let tops: Vec<f64> = matrix.detectors.iter().map(|d| sample.channel_index(d).and_then(|c| sample.ranges.get(c).copied()).unwrap_or(0.0)).collect();
    let rows: Vec<usize> = (0..n).filter(|&i| (0..k).all(|j| !(tops[j] > 0.0) || (raw[i * k + j] as f64) < 0.999 * tops[j])).collect();
    let col = |j: usize| -> Vec<f64> { rows.iter().map(|&i| comp[i * k + j] as f64).collect() };
    let x = col(xi);
    // positives above the unstained tube (raw and compensated agree there for a single stain's own detector)
    let split = crate::comp_auto::split_control_at(&x, unstained_cut);
    if split.pos.len() < 50 || split.neg.len() < 50 {
        return Err("too few stained or unstained events to judge the bright population".into());
    }
    let med = |rows: &[usize], c: &[f64]| sf_core::stats::median(&rows.iter().map(|&r| c[r]).collect::<Vec<_>>());
    let rise = med(&split.pos, &x) - med(&split.neg, &x);
    if !(rise > 0.0) {
        return Err("the stained events are not brighter than the rest".into());
    }
    // the two ends of the positive population, as the eye compares them: its dimmest and its brightest tenth. A fit
    // through every positive is ruled by the dense dim end and missed the CD8-APC tail tilting to -300 in AF700
    let mut by_x = split.pos.clone();
    by_x.sort_by(|&a, &b| x[a].total_cmp(&x[b]));
    let tenth = (by_x.len() / 10).max(30);
    if by_x.len() < 3 * tenth {
        return Err(format!("only {} positive events: too few to judge a tilt", by_x.len()));
    }
    let (dim, bright) = (&by_x[..tenth], &by_x[by_x.len() - tenth..]);
    let dx = med(bright, &x) - med(dim, &x);
    if !(dx > 0.0) {
        return Err("the positive events do not span enough brightness to judge a tilt".into());
    }
    let mut out = Vec::new();
    for j in (0..k).filter(|&j| j != xi) {
        let y = col(j);
        let drift = med(bright, &y) - med(dim, &y);
        // the spread at one end: a drift within it is not a tilt the eye would see
        let dy: Vec<f64> = dim.iter().map(|&r| y[r]).collect();
        let m = sf_core::stats::median(&dy);
        let mad = sf_core::stats::median(&dy.iter().map(|v| (v - m).abs()).collect::<Vec<_>>()) * 1.4826;
        let offset = (med(&split.pos, &y) - med(&split.neg, &y)) / rise;
        out.push((matrix.detectors[j].clone(), drift / dx, drift, mad, offset));
    }
    Ok((split.pos.len(), out))
}

/// Raw and compensated (x, y) pairs of two detectors of the matrix, for the before/after picture.
pub fn preview(sample: &LoadedSample, matrix: &CompInfo, mode: Mode, x: &str, y: &str, max: usize) -> Result<(Vec<(f64, f64)>, Vec<(f64, f64)>), String> {
    let k = matrix.detectors.len();
    let xi = matrix.detectors.iter().position(|d| d == x).ok_or_else(|| format!("{x} is not in the matrix"))?;
    let yi = matrix.detectors.iter().position(|d| d == y).ok_or_else(|| format!("{y} is not in the matrix"))?;
    let (raw, comp) = raw_and_compensated(sample, matrix, mode, max)?;
    let n = raw.len() / k;
    let pts = |v: &[f32]| (0..n).map(|i| (v[i * k + xi] as f64, v[i * k + yi] as f64)).collect();
    Ok((pts(&raw), pts(&comp)))
}

/// One channel of already compensated or unmixed data: where its negative population sits (ALTRA-14).
#[derive(Debug, Clone)]
pub struct NegativeLevel {
    pub channel: String,
    /// Median and robust SD of the events below the channel's negative / positive cut.
    pub centre: f64,
    pub spread: f64,
    pub n_negative: usize,
    /// The negatives sit well away from 0: more than twice their own spread and more than 500.
    pub offset: bool,
}

/// One pair: B's NEGATIVE events, low in A against bright in A. On correctly unmixed data B's negatives stay where
/// they are as A rises; a drift up means A's signal is left in B (under-compensated / under-unmixed), down means too
/// much is taken out. Conditioning on B's negatives is what separates this from co-expression (a B+ subset among
/// A-bright cells changes how many are positive, not where the negatives sit).
#[derive(Debug, Clone)]
pub struct NegativeDrift {
    pub a: String,
    pub b: String,
    /// Median of B's negatives among A-bright events minus among A-negative events.
    pub drift: f64,
    pub spread: f64,
    pub n_bright: usize,
}

#[derive(Debug, Clone)]
pub struct UnmixedCheck {
    pub levels: Vec<NegativeLevel>,
    /// Pairs whose drift exceeds half the negatives' spread (and 50), largest first.
    pub drifts: Vec<NegativeDrift>,
    pub n: usize,
}

/// The residual check for data that are already compensated or unmixed and come with no matrix (ALTRA-5): it judges
/// the data as they are. Cuts between negative and positive are Otsu on asinh(x / cofactor): 150 for conventional
/// data, the spectral cofactor (thousands) for spectral data, whose negatives spread far wider. With `only_a`, only
/// pairs with that channel as A are measured: in a single-stain control the other channels carry no stain to judge.
pub fn unmixed_check(sample: &LoadedSample, channels: &[String], cofactor: f64, only_a: Option<&str>) -> Result<UnmixedCheck, String> {
    let cof = if cofactor > 0.0 { cofactor } else { 150.0 };
    let cols: Vec<usize> = channels.iter().map(|c| sample.channel_index(c).ok_or_else(|| format!("{}: no channel {c}", sample.name))).collect::<Result<_, _>>()?;
    if cols.len() < 2 {
        return Err("the check needs at least two channels".into());
    }
    let d = sample.channels.len();
    let step = (sample.n_events / MAX_EVENTS).max(1);
    let rows: Vec<usize> = (0..sample.n_events).step_by(step).filter(|&r| cols.iter().all(|&c| sample.events[r * d + c].is_finite())).collect();
    if rows.len() < 200 {
        return Err(format!("{} has too few events", sample.name));
    }
    let k = cols.len();
    let val = |r: usize, j: usize| sample.events[r * d + cols[j]] as f64;
    let asinh = |x: f64| (x / cof).asinh();
    let cuts: Vec<f64> = (0..k).map(|j| stats::otsu(&rows.iter().map(|&r| asinh(val(r, j))).collect::<Vec<_>>()).sinh() * cof).collect();
    let mut levels = Vec::with_capacity(k);
    for j in 0..k {
        let neg: Vec<f64> = rows.iter().map(|&r| val(r, j)).filter(|&v| v <= cuts[j]).collect();
        let (centre, spread) = (stats::median(&neg), stats::rsd(&neg));
        levels.push(NegativeLevel { channel: channels[j].clone(), centre, spread, n_negative: neg.len(), offset: neg.len() >= 100 && centre.abs() > 2.0 * spread && centre.abs() > 500.0 });
    }
    let mut drifts = Vec::new();
    for a in (0..k).filter(|&a| only_a.map_or(true, |o| channels[a] == o)) {
        // A-negative and A-bright (the top quarter of A's positives)
        let pos: Vec<f64> = rows.iter().map(|&r| val(r, a)).filter(|&v| v > cuts[a]).collect();
        if pos.len() < 200 {
            continue;
        }
        let bright_cut = stats::percentile(&pos, 75.0);
        for b in (0..k).filter(|&b| b != a) {
            // B's negative / positive cut from the A-negative events (no A signal there): halfway between B's
            // negative and positive peaks when they are well apart, else B's own cut. A cut from all events moved with
            // the very drift being measured and lost the shifted negatives.
            let reference: Vec<f64> = rows.iter().filter(|&&r| val(r, a) <= cuts[a]).map(|&r| val(r, b)).collect();
            let c_ref = stats::otsu(&reference.iter().map(|&v| asinh(v)).collect::<Vec<_>>()).sinh() * cof;
            let (neg_ref, pos_ref): (Vec<f64>, Vec<f64>) = reference.iter().partition(|&&v| v <= c_ref);
            let cut_b = match (stats::median(&neg_ref), stats::median(&pos_ref)) {
                (n, p) if pos_ref.len() * 100 >= reference.len() && p > n + 6.0 * stats::rsd(&neg_ref).max(1.0) => (n + p) / 2.0,
                _ => cuts[b],
            };
            let lo: Vec<f64> = rows.iter().filter(|&&r| val(r, a) <= cuts[a] && val(r, b) <= cut_b).map(|&r| val(r, b)).collect();
            let hi: Vec<f64> = rows.iter().filter(|&&r| val(r, a) >= bright_cut && val(r, b) <= cut_b).map(|&r| val(r, b)).collect();
            if lo.len() < 50 || hi.len() < 50 {
                continue;
            }
            let drift = stats::median(&hi) - stats::median(&lo);
            let spread = stats::rsd(&lo);
            if drift.abs() > (0.5 * spread).max(50.0) {
                drifts.push(NegativeDrift { a: channels[a].clone(), b: channels[b].clone(), drift, spread, n_bright: hi.len() });
            }
        }
    }
    drifts.sort_by(|x, y| (y.drift.abs() / y.spread.max(1.0)).total_cmp(&(x.drift.abs() / x.spread.max(1.0))));
    Ok(UnmixedCheck { levels, drifts, n: rows.len() })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A FITC single-stain-like sample: FITC varies, 15 % of FITC spills into PE, PE has its own noise.
    fn sample() -> LoadedSample {
        let mut ev = Vec::new();
        for i in 0..4000 {
            let fitc = (i % 100) as f32 * 100.0;
            let pe_own = ((i * 37) % 50) as f32;
            ev.extend([fitc, pe_own + 0.15 * fitc]);
        }
        LoadedSample::synthetic("FITC single.fcs", &["FITC-A", "PE-A"], vec![262_144.0; 2], ev)
    }

    fn matrix(s: f64) -> CompInfo {
        CompInfo { detectors: vec!["FITC-A".into(), "PE-A".into()], spill: vec![1.0, s, 0.0, 1.0], source: "test".into() }
    }

    #[test]
    fn a_small_bright_population_is_judged_on_its_tilt_with_saturated_events_left_out() {
        // 95 % autofluorescent negatives, 5 % stained cells spilling 10 % into PE, and a few saturated events
        let mut rng = sf_core::rng::Rng::new(4);
        let mut ev = Vec::new();
        for i in 0..8000 {
            let noise = |r: &mut sf_core::rng::Rng| (r.next_f64() - 0.5) * 200.0;
            let (fitc, pe) = if i % 400 == 0 {
                (262_143.0, 262_143.0)
            } else if i % 20 == 0 {
                let b = 1000.0 + 20_000.0 * rng.next_f64();
                (300.0 + b + noise(&mut rng), 300.0 + 0.10 * b + noise(&mut rng))
            } else {
                (300.0 + noise(&mut rng), 300.0 + noise(&mut rng))
            };
            ev.extend([fitc as f32, pe as f32]);
        }
        let s = LoadedSample::synthetic("FITC single.fcs", &["FITC-A", "PE-A"], vec![262_144.0; 2], ev);
        let tilt = |m: f64| bright_residuals(&s, &matrix(m), Mode::Standard, "FITC-A", Some(600.0)).unwrap().1[0].1;
        assert!(tilt(0.10).abs() < 0.01, "the right value is flat: {}", tilt(0.10));
        assert!((tilt(0.20) + 0.10).abs() < 0.02, "10 % too much shows as a 10 % downward tilt: {}", tilt(0.20));
        assert!((tilt(0.0) - 0.10).abs() < 0.02, "nothing removed tilts up by the spill: {}", tilt(0.0));
        // and the matrix computed with the unstained cut finds 10 %, the saturated events left out
        let neg = LoadedSample::synthetic("unstained.fcs", &["FITC-A", "PE-A"], vec![262_144.0; 2], (0..2000).flat_map(|i| [300.0 + (i % 200) as f32 - 100.0, 300.0]).collect());
        let det = vec!["FITC-A".to_string(), "PE-A".to_string()];
        let a = crate::comp_auto::spillover_from_controls_with(&[&s], &[(0, "FITC-A".into())], &det, crate::comp_auto::Estimator::Medians, Some(&neg)).unwrap();
        assert!((a.matrix.spill[1] - 0.10).abs() < 0.01, "{:?} {:?}", a.matrix.spill, a.notes);
        assert!(a.notes.iter().any(|n| n.contains("saturated")) && a.notes.iter().any(|n| n.contains("above the unstained tube")), "{:?}", a.notes);
    }

    #[test]
    fn the_right_matrix_leaves_no_residual_and_wrong_ones_are_flagged_with_the_right_sign() {
        let s = sample();
        let good = residual(&s, &matrix(0.15), Mode::Standard, RESIDUAL_THRESHOLD).unwrap();
        assert!(good.flagged.is_empty(), "{:?}", good.flagged);
        assert!(good.r[1].abs() < 0.05, "r {}", good.r[1]);
        // nothing applied: the spill is all still there
        let none = residual(&s, &matrix(0.0), Mode::Standard, RESIDUAL_THRESHOLD).unwrap();
        assert_eq!(none.flagged.len(), 1);
        assert_eq!(none.flagged[0].verdict(), "under-compensated");
        // too much removed
        let over = residual(&s, &matrix(0.30), Mode::Standard, RESIDUAL_THRESHOLD).unwrap();
        assert_eq!(over.flagged[0].verdict(), "over-compensated");
        assert_eq!(good.n, 4000);
    }

    #[test]
    fn the_preview_shows_raw_and_compensated_values_of_the_two_detectors() {
        let s = sample();
        let (raw, comp) = preview(&s, &matrix(0.15), Mode::Standard, "FITC-A", "PE-A", 1000).unwrap();
        assert_eq!((raw.len(), comp.len()), (1000, 1000), "thinned evenly to the limit");
        // raw PE carries 15 % of FITC; compensated PE is back to its own value
        for ((rx, ry), (cx, cy)) in raw.iter().zip(&comp) {
            assert!((rx - cx).abs() < 1e-3);
            assert!((cy - (ry - 0.15 * rx)).abs() < 1e-2, "{cy} vs {}", ry - 0.15 * rx);
        }
        assert!(preview(&s, &matrix(0.15), Mode::Standard, "FITC-A", "APC-A", 10).is_err());
    }

    #[test]
    fn unmixed_data_are_judged_by_where_the_negatives_sit() {
        // A and B independent, 30 % positive each; C's negatives rise with A (A left in C: 8 %); D's negatives sit at 3,000
        let mut rng = sf_core::rng::Rng::new(9);
        let mut gauss = move |m: f64, sd: f64| {
            let (u1, u2) = (rng.next_f64().max(1e-300), rng.next_f64());
            m + sd * (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos()
        };
        let mut ev = Vec::new();
        for i in 0..20_000 {
            let a = if i % 10 < 3 { gauss(20_000.0, 4_000.0) } else { gauss(0.0, 150.0) };
            let b = if i % 7 < 2 { gauss(15_000.0, 3_000.0) } else { gauss(0.0, 150.0) };
            let c = if i % 11 < 2 { gauss(25_000.0, 4_000.0) } else { gauss(0.0, 150.0) } + 0.08 * a;
            let d = if i % 13 < 2 { gauss(30_000.0, 4_000.0) } else { gauss(3_000.0, 200.0) };
            ev.extend([a as f32, b as f32, c as f32, d as f32]);
        }
        let s = LoadedSample::synthetic("u.fcs", &["FJComp-A", "FJComp-B", "FJComp-C", "FJComp-D"], vec![262_144.0; 4], ev);
        let names: Vec<String> = ["FJComp-A", "FJComp-B", "FJComp-C", "FJComp-D"].iter().map(|x| x.to_string()).collect();
        let r = unmixed_check(&s, &names, 150.0, None).unwrap();
        let off: Vec<&str> = r.levels.iter().filter(|l| l.offset).map(|l| l.channel.as_str()).collect();
        assert_eq!(off, ["FJComp-D"], "{:?}", r.levels);
        assert!(r.drifts.first().is_some_and(|x| x.a == "FJComp-A" && x.b == "FJComp-C" && x.drift > 1000.0), "{:?}", r.drifts);
        assert!(!r.drifts.iter().any(|x| (x.a == "FJComp-A" && x.b == "FJComp-B") || (x.a == "FJComp-B" && x.b == "FJComp-A")), "independent markers do not drift: {:?}", r.drifts);
    }
}
