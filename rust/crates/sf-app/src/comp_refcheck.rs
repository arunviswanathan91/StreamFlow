//! Reference checks of single-stain controls (after CompensAID; the maths is in `sf_core::refcheck`): for a control
//! sample and its detector, each other detector's per-segment spillover and SSI, a verdict and the reason in words;
//! and the CompensAID check of a stained sample under a matrix. Also the picture of the per-segment spillover.

use crate::comp_auto::{split_control_at, UNSTAINED_PERCENTILE};
use crate::figure::{Align, Figure, Item, Stroke, Text, VAlign};
use crate::sample::{CompInfo, LoadedSample};
use sf_core::compensation::{Compensation, Mode};
use sf_core::refcheck::{self, Brightness, Fault, Opts, PairReport, Verdict};

/// At most this many events of a control are used (evenly spaced, so the numbers repeat).
pub const MAX_EVENTS: usize = 200_000;

/// One control's reference check.
#[derive(Debug, Clone)]
pub struct ControlCheck {
    pub sample: usize,
    pub name: String,
    pub detector: String,
    pub n_used: usize,
    pub saturated: usize,
    pub n_pos: usize,
    pub n_neg: usize,
    /// The positive cut, and whether it came from an unstained tube (else the control's own split).
    pub cut: f64,
    pub cut_from_unstained: bool,
    /// The negatives' median on the control's own detector.
    pub p_neg: f64,
    /// The segments actually used (after merging): events and primary median.
    pub segments: Vec<(usize, f64)>,
    pub brightness: Brightness,
    /// Every other detector, worst first.
    pub pairs: Vec<(String, PairReport)>,
    pub verdict: Verdict,
    pub reasons: Vec<String>,
    /// Remarks that do not change the verdict (the matrix, not the control, is off).
    pub notes: Vec<String>,
}

fn rows(n: usize, max: usize) -> Vec<usize> {
    if n <= max { (0..n).collect() } else { (0..max).map(|k| k * n / max).collect() }
}

fn short(d: &str) -> String {
    d.trim_end_matches("-A").to_string()
}

/// The raw values of `dets` for the chosen rows (k columns, row-major) and, with a matrix, the same compensated.
fn blocks(s: &LoadedSample, dets: &[String], matrix: Option<&CompInfo>) -> Result<(Vec<f64>, Option<Vec<f64>>, Vec<usize>), String> {
    let cols: Vec<usize> = dets.iter().map(|d| s.channel_index(d).ok_or_else(|| format!("{} has no detector {d}", s.name))).collect::<Result<_, _>>()?;
    let d = s.channels.len();
    let k = dets.len();
    // saturated events (at a detector's maximum) are left out: their true value is unknown
    let tops: Vec<f64> = cols.iter().map(|&c| s.ranges.get(c).copied().unwrap_or(0.0)).collect();
    let valid: Vec<usize> = (0..s.n_events).filter(|&r| cols.iter().zip(&tops).all(|(&c, &t)| !(t > 0.0) || (s.events[r * d + c] as f64) < 0.999 * t)).collect();
    let pick: Vec<usize> = rows(valid.len(), MAX_EVENTS).into_iter().map(|i| valid[i]).collect();
    let mut raw = Vec::with_capacity(pick.len() * k);
    for &r in &pick {
        for &c in &cols {
            raw.push(s.events[r * d + c] as f64);
        }
    }
    let comp = match matrix {
        Some(m) => {
            let c = Compensation::new(m.detectors.clone(), m.spill.clone()).map_err(|e| format!("{e:?}"))?;
            let mcols: Vec<usize> = m.detectors.iter().map(|x| dets.iter().position(|d| d == x).ok_or_else(|| format!("the matrix detector {x} is not among the control's detectors"))).collect::<Result<_, _>>()?;
            let km = m.detectors.len();
            let mut buf: Vec<f32> = pick.iter().enumerate().flat_map(|(i, _)| mcols.iter().map(move |&j| (i, j))).map(|(i, j)| raw[i * k + j] as f32).collect();
            c.apply(&mut buf, km, &(0..km).collect::<Vec<_>>(), Mode::Standard).map_err(|e| format!("{e:?}"))?;
            // back into the control's detector order; detectors outside the matrix stay raw
            let mut out = raw.clone();
            for i in 0..pick.len() {
                for (mj, &j) in mcols.iter().enumerate() {
                    out[i * k + j] = buf[i * km + mj] as f64;
                }
            }
            Some(out)
        }
        None => None,
    };
    Ok((raw, comp, valid))
}

/// Check one single-stain control (`s`, already cut to the cells when a population was given) for `detector`,
/// against every other detector of `dets`. `matrix`: also judge the segments compensated with it. `unstained_cut`:
/// the unstained tube's 99.5th percentile on `detector`. `sample_top`: the stained samples' 99.5th percentile on it.
#[allow(clippy::too_many_arguments)]
pub fn check_control(si: usize, s: &LoadedSample, detector: &str, dets: &[String], matrix: Option<&CompInfo>, unstained_cut: Option<f64>, sample_top: Option<f64>, opts: &Opts) -> Result<ControlCheck, String> {
    let i = dets.iter().position(|d| d == detector).ok_or_else(|| format!("{detector} is not a detector of {}", s.name))?;
    let k = dets.len();
    let (raw, comp, valid) = blocks(s, dets, matrix)?;
    let n = raw.len() / k.max(1);
    let col = |v: &[f64], j: usize| -> Vec<f64> { (0..n).map(|r| v[r * k + j]).collect() };
    let primary = col(raw.as_slice(), i);
    let split = split_control_at(&primary, unstained_cut);
    if split.pos.len() < opts.min_events {
        return Err(format!("{}: only {} events are positive for {detector}; at least {} are needed", s.name, split.pos.len(), opts.min_events));
    }
    if split.neg.len() < opts.min_events {
        return Err(format!("{}: only {} events are negative for {detector}: a reference check needs a negative population in the control", s.name, split.neg.len()));
    }
    let cut = split.from_unstained.unwrap_or_else(|| split.pos.iter().map(|&r| primary[r]).fold(f64::INFINITY, f64::min));
    let segs = refcheck::segments(&primary, &split.pos, opts);
    if segs.is_empty() {
        return Err(format!("{}: too few positive events for even one segment of {}", s.name, opts.min_events));
    }
    let p_neg = sf_core::stats::median(&split.neg.iter().map(|&r| primary[r]).collect::<Vec<_>>());
    let mut pairs = Vec::new();
    for j in (0..k).filter(|&j| j != i) {
        let y = col(raw.as_slice(), j);
        let cy = comp.as_ref().map(|c| col(c.as_slice(), j));
        let r = refcheck::check_pair(&primary, &y, cy.as_deref(), &split.pos, &split.neg, &segs)?;
        pairs.push((dets[j].clone(), r));
    }
    pairs.sort_by(|a, b| b.1.score().total_cmp(&a.1.score()));
    let brightness = refcheck::brightness(&primary, &split.pos, &split.neg, sample_top);
    let reports: Vec<PairReport> = pairs.iter().map(|p| p.1.clone()).collect();
    let verdict = refcheck::verdict(&reports, &brightness, segs.len(), p_neg);
    let segments: Vec<(usize, f64)> = segs.iter().map(|g| (g.len(), sf_core::stats::median(&g.iter().map(|&r| primary[r]).collect::<Vec<_>>()))).collect();
    let mut c = ControlCheck {
        sample: si,
        name: s.name.clone(),
        detector: detector.to_string(),
        n_used: n,
        saturated: s.n_events - valid.len(),
        n_pos: split.pos.len(),
        n_neg: split.neg.len(),
        cut,
        cut_from_unstained: split.from_unstained.is_some(),
        p_neg,
        segments,
        brightness,
        pairs,
        verdict,
        reasons: vec![],
        notes: vec![],
    };
    c.reasons = reasons(&c);
    Ok(c)
}

fn pct(v: f64) -> String {
    format!("{:.2} %", 100.0 * v)
}

/// The verdict's reasons in plain words, worst first.
fn reasons(c: &ControlCheck) -> Vec<String> {
    let det = short(&c.detector);
    let mut out = Vec::new();
    for (sec, p) in c.pairs.iter().filter(|(_, p)| p.fault != Fault::None).take(3) {
        let sec = short(sec);
        let segs: Vec<String> = p.segments.iter().map(|s| pct(s.coefficient)).collect();
        match p.fault {
            Fault::Curved => out.push(format!(
                "{det} into {sec}: the spillover changes with brightness ({} in the dim half of the positives, {} in the bright half, {:.0} standard errors apart; per segment {}). Compensated with one value, the brightest cells sit {:+.1} SSI off in {sec} (|SSI| >= 1 = more than 2 negative SDs). Typical of a tandem dye that is degrading or of another lot than the samples', or of a detector beyond its linear range: use a fresh control of the same vial as the samples",
                pct(p.slope_dim),
                pct(p.slope_bright),
                p.drift_z.abs(),
                segs.join(" -> "),
                p.last_ssi_self
            )),
            Fault::NegativeMismatch => out.push(format!(
                "{det} into {sec}: the negatives do not match the positives' own background: the line through the positive segments meets the negatives' {det} level {:+.0} from the negatives' {sec} median ({:+.1} negative SDs), so the per-segment spillover drifts ({}). The medians method gives {} here, the slope through the positives {}; the brightest cells sit {:+.1} SSI off with the medians value. Use negatives of the same cells as the positives (the control's own negatives, or an unstained tube of the same cells), or a slope-based method (refined, huber)",
                p.offset,
                p.offset / p.neg_sd,
                segs.join(" -> "),
                pct(p.coefficient),
                pct(p.slope),
                p.last_ssi_self
            )),
            Fault::None => {}
        }
    }
    let b = &c.brightness;
    if b.dim() {
        let worst = b.sample_top.and_then(|t| c.pairs.iter().map(|(s, p)| (s, refcheck::extrapolated_ssi(p, t, c.p_neg))).max_by(|a, b| a.1.total_cmp(&b.1)));
        out.push(match (b.sample_top, worst) {
            (Some(t), Some((s, x))) if t > 1.25 * b.top => format!(
                "dim positive: the stained samples reach {t:.0} on {det} (99.5th percentile), {:.1}x the control's own 99.5th percentile {:.0} (stain index {:.1}): spillover measured below that is carried to brighter cells untested, and the coefficient's uncertainty alone puts the samples' brightest cells up to {x:.1} SSI off (worst into {}). Use a control at least as bright as the samples (beads or a brighter marker with the same dye)",
                t / b.top.max(1.0),
                b.top,
                b.stain_index,
                short(s)
            ),
            _ => format!("dim positive: stain index {:.1} (positives' median under 3 x 2 negative SDs above the negatives): every spillover value from this control is noisy", b.stain_index),
        });
    }
    if c.segments.len() < 3 {
        out.push(format!("only {} segment(s) of at least {} positive events: too few to test the reference across brightness", c.segments.len(), refcheck::MIN_EVENTS));
    }
    out
}

/// Notes on the matrix: pairs whose control is consistent but whose brightest segment the matrix leaves off.
pub fn matrix_notes(c: &ControlCheck, matrix: &str) -> Vec<String> {
    c.pairs
        .iter()
        .filter(|(_, p)| p.fault == Fault::None && p.last_ssi_matrix.is_some_and(|m| m.abs() >= refcheck::SSI_LIMIT))
        .take(3)
        .map(|(sec, p)| format!("with the {matrix} matrix the brightest {} cells sit {:+.1} SSI off in {}, while the control itself is consistent: the matrix value, not the reference, is off (check_compensation, set_spillover)", short(&c.detector), p.last_ssi_matrix.unwrap_or(0.0), short(sec)))
        .collect()
}

/// The 99.5th percentile of `detector` over the stained samples (unsaturated events), the level a control must reach.
pub fn sample_top(samples: &[&LoadedSample], detector: &str) -> Option<f64> {
    let mut v = Vec::new();
    for s in samples {
        let Some(c) = s.channel_index(detector) else { continue };
        let d = s.channels.len();
        let top = s.ranges.get(c).copied().unwrap_or(0.0);
        let n = s.n_events;
        for r in rows(n, 100_000) {
            let x = s.events[r * d + c] as f64;
            if x.is_finite() && (!(top > 0.0) || x < 0.999 * top) {
                v.push(x);
            }
        }
    }
    (v.len() >= 100).then(|| sf_core::stats::percentile(&v, 99.5))
}

/// The unstained tube's cut on a detector (its 99.5th percentile, unsaturated events).
pub fn unstained_cut(u: &LoadedSample, detector: &str) -> Option<f64> {
    let c = u.channel_index(detector)?;
    let v: Vec<f64> = crate::comp_auto::unsaturated_rows(u, &[c]).iter().map(|&r| u.events[r * u.channels.len() + c] as f64).collect();
    (v.len() >= 100).then(|| sf_core::stats::percentile(&v, UNSTAINED_PERCENTILE))
}

/// CompensAID on a stained sample: for each (primary, secondary) pair, the segments' (events, primary median, SSI)
/// of the sample compensated with `m`. Pairs without a clear positive population are left out.
pub fn check_sample(s: &LoadedSample, m: &CompInfo, pairs: &[(String, String)], opts: &Opts) -> Result<Vec<(String, String, Vec<(usize, f64, f64)>)>, String> {
    let (_, comp, _) = blocks(s, &m.detectors, Some(m))?;
    let comp = comp.unwrap_or_default();
    let k = m.detectors.len();
    let n = comp.len() / k.max(1);
    let col = |j: usize| -> Vec<f64> { (0..n).map(|r| comp[r * k + j]).collect() };
    let mut out = Vec::new();
    for (a, b) in pairs {
        let (Some(i), Some(j)) = (m.detectors.iter().position(|d| d == a), m.detectors.iter().position(|d| d == b)) else { continue };
        if let Some(seg) = refcheck::sample_pair_ssi(&col(i), &col(j), opts) {
            out.push((a.clone(), b.clone(), seg));
        }
    }
    Ok(out)
}

/// The picture: one panel per control, each other detector's per-segment spillover (%) from the dimmest to the
/// brightest segment for its worst pairs (up to 4), with the medians value as a dashed line.
pub fn figure(checks: &[ControlCheck]) -> Figure {
    let (pw, ph) = (300.0f32, 200.0f32);
    let per_row = 3usize.min(checks.len().max(1));
    let rows_n = checks.len().div_ceil(per_row).max(1);
    let mut fig = Figure::new(pw * per_row as f32 + 10.0, ph * rows_n as f32 + 10.0);
    let colours: [[u8; 4]; 4] = [[200, 50, 50, 255], [40, 110, 200, 255], [40, 150, 70, 255], [150, 90, 180, 255]];
    for (ci, c) in checks.iter().enumerate() {
        let (ox, oy) = (5.0 + pw * (ci % per_row) as f32, 5.0 + ph * (ci / per_row) as f32);
        let (l, t, w, h) = (ox + 46.0, oy + 34.0, pw - 64.0, ph - 70.0);
        let colour = match c.verdict {
            Verdict::Ok => [40, 130, 60, 255],
            Verdict::Suspect => [190, 120, 20, 255],
            Verdict::Bad => [190, 40, 40, 255],
        };
        fig.push(Item::Text(Text::new(ox + 4.0, oy + 10.0, format!("{} ({})", c.name.trim_end_matches(".fcs"), short(&c.detector)), 8.0).align(Align::Left, VAlign::Middle).bold()));
        fig.push(Item::Text(Text::new(ox + 4.0, oy + 22.0, c.verdict.label().to_uppercase(), 8.0).align(Align::Left, VAlign::Middle).bold().color(colour)));
        fig.push(Item::Rect { x: l, y: t, w, h, fill: None, stroke: Some(Stroke::new([150, 150, 150, 255], 0.6)) });
        let shown: Vec<&(String, PairReport)> = c.pairs.iter().take(4).collect();
        let vals: Vec<f64> = shown.iter().flat_map(|(_, p)| p.segments.iter().map(|s| 100.0 * s.coefficient).chain(std::iter::once(100.0 * p.coefficient))).filter(|v| v.is_finite()).collect();
        if vals.is_empty() {
            continue;
        }
        let (mut y0, mut y1) = vals.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), &v| (a.min(v), b.max(v)));
        let pad = ((y1 - y0) * 0.1).max(0.5);
        y0 -= pad;
        y1 += pad;
        let ky = |v: f64| t + h - ((v - y0) / (y1 - y0)) as f32 * h;
        let nseg = c.segments.len().max(1);
        let kx = |s: usize| if nseg == 1 { l + w / 2.0 } else { l + 8.0 + (w - 16.0) * s as f32 / (nseg - 1) as f32 };
        for (v, a) in [(y0 + pad, Align::Right), (y1 - pad, Align::Right)] {
            fig.push(Item::Text(Text::new(l - 3.0, ky(v), format!("{v:.1}%"), 6.0).align(a, VAlign::Middle)));
        }
        for (s, (_, med)) in c.segments.iter().enumerate() {
            fig.push(Item::Text(Text::new(kx(s), t + h + 8.0, format!("{med:.0}"), 6.0).align(Align::Center, VAlign::Middle).color([110, 110, 110, 255])));
        }
        fig.push(Item::Text(Text::new(l + w / 2.0, t + h + 18.0, format!("segment median on {} (dim -> bright)", short(&c.detector)), 6.0).align(Align::Center, VAlign::Middle).color([110, 110, 110, 255])));
        for (pi, (sec, p)) in shown.iter().enumerate() {
            let col = colours[pi % 4];
            let pts: Vec<(f32, f32)> = p.segments.iter().enumerate().filter(|(_, s)| s.coefficient.is_finite()).map(|(s, g)| (kx(s), ky(100.0 * g.coefficient))).collect();
            if pts.len() >= 2 {
                fig.push(Item::Poly { pts: pts.clone(), closed: false, fill: None, stroke: Some(Stroke::new(col, 1.4)) });
            }
            for &(x, y) in &pts {
                fig.push(Item::Rect { x: x - 2.0, y: y - 2.0, w: 4.0, h: 4.0, fill: Some(col), stroke: None });
            }
            let yc = ky(100.0 * p.coefficient);
            fig.push(Item::Line { a: (l, yc), b: (l + w, yc), stroke: Stroke::dashed(col, 0.7, 3.0, 2.0) });
            let tag = match p.fault {
                Fault::Curved => " (bends)",
                Fault::NegativeMismatch => " (negative off)",
                Fault::None => "",
            };
            fig.push(Item::Text(Text::new(l + w + 2.0 - 70.0, t + 6.0 + 9.0 * pi as f32, format!("{}{tag}", short(sec)), 6.0).align(Align::Left, VAlign::Middle).color(col)));
        }
    }
    fig
}

#[cfg(test)]
mod tests {
    use super::*;
    use sf_core::rng::Rng;

    fn gauss(rng: &mut Rng) -> f64 {
        let (u1, u2) = (rng.next_f64().max(1e-300), rng.next_f64());
        (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos()
    }

    /// A PE control with FITC and APC: PE spills 15 % into FITC... (row of the true matrix), with a fault.
    pub(crate) fn control(seed: u64, name: &str, bright: f64, neg_shift: f64, curve: bool) -> LoadedSample {
        let mut rng = Rng::new(seed);
        let ev: Vec<f32> = (0..20_000)
            .flat_map(|i| {
                let pos = i % 4 == 0;
                let d = if pos { bright * (0.8 * gauss(&mut rng)).exp() } else { 0.0 };
                let into_apc = if curve { 0.03 + 0.17 * (d / 60_000.0).min(1.0) } else { 0.10 };
                let shift = if pos { 0.0 } else { neg_shift };
                [
                    50_000.0 + 500.0 * gauss(&mut rng) as f32,
                    (300.0 + 0.02 * d + 60.0 * gauss(&mut rng) + shift) as f32,
                    (200.0 + d + 60.0 * gauss(&mut rng)) as f32,
                    (300.0 + into_apc * d + 60.0 * gauss(&mut rng)) as f32,
                ]
            })
            .collect();
        LoadedSample::synthetic(name, &["FSC-A", "FITC-A", "PE-A", "APC-A"], vec![262_144.0; 4], ev)
    }

    fn dets() -> Vec<String> {
        ["FITC-A", "PE-A", "APC-A"].iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn good_dim_mismatched_and_bending_controls_get_their_verdicts_and_reasons() {
        let o = Opts::default();
        let good = check_control(0, &control(1, "pe good.fcs", 20_000.0, 0.0, false), "PE-A", &dets(), None, None, None, &o).unwrap();
        assert_eq!(good.verdict, Verdict::Ok, "{:?}", good.reasons);
        assert_eq!(good.segments.len(), 4);
        let bend = check_control(0, &control(2, "pe tandem.fcs", 20_000.0, 0.0, true), "PE-A", &dets(), None, None, None, &o).unwrap();
        assert_eq!(bend.verdict, Verdict::Bad, "{:?}", bend.reasons);
        assert_eq!(bend.pairs[0].0, "APC-A");
        assert!(bend.reasons[0].contains("changes with brightness"), "{:?}", bend.reasons);
        let neg = check_control(0, &control(3, "pe neg.fcs", 20_000.0, 500.0, false), "PE-A", &dets(), None, None, None, &o).unwrap();
        assert!(neg.verdict >= Verdict::Suspect, "{:?}", neg.reasons);
        assert_eq!(neg.pairs[0].0, "FITC-A");
        assert!(neg.reasons[0].contains("negatives do not match"), "{:?}", neg.reasons);
        let dim_s = control(4, "pe dim.fcs", 900.0, 0.0, false);
        let dim = check_control(0, &dim_s, "PE-A", &dets(), None, None, Some(150_000.0), &o).unwrap();
        assert_eq!(dim.verdict, Verdict::Bad, "{:?}", dim.reasons);
        assert!(dim.reasons.iter().any(|r| r.starts_with("dim positive: the stained samples reach")), "{:?}", dim.reasons);
        // a matrix with the wrong PE -> APC value: the control is consistent, the matrix is not
        let m = CompInfo { detectors: dets(), spill: vec![1.0, 0.0, 0.0, 0.02, 1.0, 0.04, 0.0, 0.0, 1.0], source: "test".into() };
        let with = check_control(0, &control(1, "pe good.fcs", 20_000.0, 0.0, false), "PE-A", &dets(), Some(&m), None, None, &o).unwrap();
        assert_eq!(with.verdict, Verdict::Ok);
        let notes = matrix_notes(&with, "test");
        assert!(notes.iter().any(|n| n.contains("in APC") && n.contains("matrix value")), "{notes:?}");
        let png = crate::raster::to_png(&crate::raster::rasterize(&figure(&[good, bend, neg, dim]), 100.0, false).unwrap(), 100.0).unwrap();
        assert!(png.len() > 1000);
    }
}
