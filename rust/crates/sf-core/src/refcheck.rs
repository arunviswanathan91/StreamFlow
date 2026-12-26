//! Reference-error detection for compensation, after CompensAID (Olsman, Bonte, Hofmans, Buysse, Van der Borght,
//! Saeys, van der Velden, Van Gassen: "CompensAID: an automated detection tool for reference errors", Cytometry A
//! 2026;109(2):124-134, doi:10.1002/cyto.a.70016).
//!
//! Clean-room, from the paper's abstract and the package's documented interface only (the package is GPL-3; its code
//! was not read). What the paper describes: the negative and positive populations of a primary marker are gated, the
//! positive population is divided into equally sized segments (four by default, at least 50 events each; sparse
//! segments are merged), and the Secondary Stain Index (SSI) of each segment is computed in the secondary channel
//! against the negative population; a marker pair is flagged when the LAST (brightest) segment's SSI is below -1.
//! The SSI here is the stain index taken in the secondary channel: (median of the segment - median of the negatives)
//! / (2 x SD of the negatives), the SD being the robust SD (half the 15.87-84.13 percentile spread).
//!
//! StreamFLOW applies the idea in two places:
//!
//! * **On a single-stain control** (the reference itself), where nothing else is stained, so both signs matter. Each
//!   segment gives its own spillover estimate, (Y_k - Y_neg) / (P_k - P_neg), and the local slope between segments.
//!   With a true spillover s and a negative whose secondary level is off by d from the positives' own background,
//!   Y_k - Y_neg = s (P_k - P_neg) + d: the local slopes stay at s while the per-segment estimates fall (or rise) like
//!   d / (P_k - P_neg) - a negative that does not match the positives' autofluorescence. A spillover that changes with
//!   intensity (a degrading tandem, a detector out of its linear range) bends the local slopes themselves. Compensated
//!   with the control's own medians coefficient, the brightest segment then sits off the negatives: its SSI is the
//!   practical size of the error (|SSI| >= 1 means the brightest cells sit 2 negative SDs off).
//! * **On a stained sample**, as the paper does, to catch a reference that does not represent the sample (a different
//!   tandem lot, a tandem degraded in the sample, fixation): the compensated primary-positive, secondary-negative cells
//!   are segmented and an SSI below -1 in the brightest segment is flagged. Only the negative side is judged there, as
//!   in the paper: on a stained sample a raised secondary can be co-expression.

use crate::stats;

/// Segments of the positive population (the paper's default).
pub const SEGMENTS: usize = 4;
/// Fewest events a segment may hold before it is merged with its neighbour (the paper's default).
pub const MIN_EVENTS: usize = 50;
/// |SSI| of the brightest segment at or above this is a reference error (the paper flags SSI < -1).
pub const SSI_LIMIT: f64 = 1.0;
/// A drift or offset counts only when it stands this many standard errors from zero.
pub const Z_LIMIT: f64 = 3.0;

/// Options of the segment analysis.
#[derive(Debug, Clone, Copy)]
pub struct Opts {
    pub segments: usize,
    pub min_events: usize,
    /// Cofactor of the arcsinh scale the segments are equally wide on (a fluorescence display scale).
    pub cofactor: f64,
}

impl Default for Opts {
    fn default() -> Self {
        Opts { segments: SEGMENTS, min_events: MIN_EVENTS, cofactor: 150.0 }
    }
}

/// One segment of the positive population, on one secondary detector.
#[derive(Debug, Clone, PartialEq)]
pub struct SegStat {
    pub n: usize,
    /// Median primary (raw) value of the segment.
    pub primary: f64,
    /// Median secondary (raw) value of the segment.
    pub secondary: f64,
    /// The segment's own spillover estimate, (Y_k - Y_neg) / (P_k - P_neg).
    pub coefficient: f64,
    /// SSI of the segment once compensated with the control's own medians coefficient.
    pub ssi_self: f64,
    /// SSI of the segment once compensated with the matrix (when one was given).
    pub ssi_matrix: Option<f64>,
}

/// What is wrong with one primary -> secondary pair, if anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    None,
    /// The local spillover slope changes with intensity (tandem degradation, non-linearity).
    Curved,
    /// The negatives' secondary level does not match the positives' own background (autofluorescence mismatch).
    NegativeMismatch,
}

/// One primary -> secondary pair of a single-stain control.
#[derive(Debug, Clone)]
pub struct PairReport {
    pub segments: Vec<SegStat>,
    /// Median and robust SD of the negatives in the secondary detector.
    pub neg_secondary: f64,
    pub neg_sd: f64,
    /// Spillover by the medians method over all positives, and its standard error.
    pub coefficient: f64,
    pub coefficient_se: f64,
    /// Slope of the line through the segment medians (weighted by their precision).
    pub slope: f64,
    /// Local slope in the dim half and in the bright half of the positives (NaN with fewer than 3 segments).
    pub slope_dim: f64,
    pub slope_bright: f64,
    /// How many standard errors apart the two local slopes are.
    pub drift_z: f64,
    /// Where the segments' line meets the negatives' primary level, minus the negatives' secondary median (raw
    /// units), and how many standard errors that is.
    pub offset: f64,
    pub offset_z: f64,
    /// SSI of the brightest segment compensated with the control's own coefficient, and with the matrix.
    pub last_ssi_self: f64,
    pub last_ssi_matrix: Option<f64>,
    pub fault: Fault,
}

impl PairReport {
    /// How strongly this pair points at a reference error (for ranking the worst pairs).
    pub fn score(&self) -> f64 {
        let m = self.last_ssi_matrix.map_or(0.0, f64::abs);
        let f = if self.fault == Fault::None { 0.0 } else { 0.5 };
        self.last_ssi_self.abs().max(m) + f
    }
}

/// Robust SD with a floor (a negative population clamped at one value would otherwise divide by zero).
fn rsd_floor(v: &[f64]) -> f64 {
    stats::rsd(v).max(1.0)
}

/// Standard error of a median, from the robust SD (1.2533 sigma / sqrt n).
fn se_median(v: &[f64]) -> f64 {
    if v.is_empty() {
        return f64::INFINITY;
    }
    1.2533 * stats::rsd(v).max(1e-9) / (v.len() as f64).sqrt()
}

fn pick(v: &[f64], rows: &[usize]) -> Vec<f64> {
    rows.iter().map(|&r| v[r]).collect()
}

/// The positives (rows of `primary`) in equally wide segments on the arcsinh scale, dimmest first, from the dimmest
/// positive to the positives' 99.9th percentile (brighter events join the last segment). A segment with fewer than
/// `min_events` events is merged into its dimmer neighbour (the dimmest into the next brighter one).
pub fn segments(primary: &[f64], pos: &[usize], opts: &Opts) -> Vec<Vec<usize>> {
    let k = opts.segments.max(1);
    if pos.len() < opts.min_events.max(1) {
        return vec![];
    }
    let t = |v: f64| (v / opts.cofactor).asinh();
    let tv: Vec<f64> = pos.iter().map(|&r| t(primary[r])).collect();
    let lo = tv.iter().cloned().fold(f64::INFINITY, f64::min);
    let hi = stats::percentile(&tv, 99.9).max(lo);
    let width = (hi - lo) / k as f64;
    let mut segs: Vec<Vec<usize>> = vec![Vec::new(); k];
    for (i, &r) in pos.iter().enumerate() {
        let s = if width > 0.0 { (((tv[i] - lo) / width) as usize).min(k - 1) } else { 0 };
        segs[s].push(r);
    }
    // merge sparse segments: the brightest are the sparse ones as a rule, so they go into their dimmer neighbour
    loop {
        if segs.len() <= 1 {
            break;
        }
        let Some(i) = (0..segs.len()).rev().find(|&i| segs[i].len() < opts.min_events) else { break };
        let moved = segs.remove(i);
        let into = if i > 0 { i - 1 } else { 0 };
        segs[into].extend(moved);
    }
    segs.retain(|s| s.len() >= opts.min_events);
    segs
}

/// Analyse one pair of a single-stain control: `primary` and `secondary` raw values of its events, `comp` the
/// secondary compensated with the matrix (when there is one), `pos` / `neg` the positive and negative rows and `segs`
/// the positives' segments (from [`segments`]).
pub fn check_pair(primary: &[f64], secondary: &[f64], comp: Option<&[f64]>, pos: &[usize], neg: &[usize], segs: &[Vec<usize>]) -> Result<PairReport, String> {
    if neg.len() < 3 || pos.len() < 3 || segs.is_empty() {
        return Err("too few positive or negative events".into());
    }
    let (pn, yn) = (pick(primary, neg), pick(secondary, neg));
    let (p_neg, y_neg) = (stats::median(&pn), stats::median(&yn));
    let sd = rsd_floor(&yn);
    let (pp, yp) = (pick(primary, pos), pick(secondary, pos));
    let dp = stats::median(&pp) - p_neg;
    if !(dp > 0.0) {
        return Err("the positives are not brighter than the negatives".into());
    }
    let c = (stats::median(&yp) - y_neg) / dp;
    let c_se = (se_median(&yp).powi(2) + se_median(&yn).powi(2)).sqrt() / dp;
    let (cneg, csd) = match comp {
        Some(cv) => {
            let v = pick(cv, neg);
            (stats::median(&v), rsd_floor(&v))
        }
        None => (0.0, 1.0),
    };
    // per segment: medians, their standard errors and the two SSIs
    let mut out = Vec::new();
    let mut se = Vec::new();
    for s in segs {
        let (ps, ys) = (pick(primary, s), pick(secondary, s));
        let (p, y) = (stats::median(&ps), stats::median(&ys));
        let dpk = p - p_neg;
        let coefficient = if dpk > 0.0 { (y - y_neg) / dpk } else { f64::NAN };
        let ssi_self = (y - y_neg - c * dpk) / (2.0 * sd);
        let ssi_matrix = comp.map(|cv| (stats::median(&pick(cv, s)) - cneg) / (2.0 * csd));
        se.push(se_median(&ys));
        out.push(SegStat { n: s.len(), primary: p, secondary: y, coefficient, ssi_self, ssi_matrix });
    }
    // the weighted line through the segment medians: slope, and where it meets the negatives' primary level
    let w: Vec<f64> = se.iter().map(|s| 1.0 / s.max(1e-9).powi(2)).collect();
    let sw: f64 = w.iter().sum();
    let xm = out.iter().zip(&w).map(|(s, w)| w * s.primary).sum::<f64>() / sw;
    let ym = out.iter().zip(&w).map(|(s, w)| w * s.secondary).sum::<f64>() / sw;
    let sxx: f64 = out.iter().zip(&w).map(|(s, w)| w * (s.primary - xm).powi(2)).sum();
    let (slope, offset, offset_z) = if out.len() >= 2 && sxx > 0.0 {
        let b = out.iter().zip(&w).map(|(s, w)| w * (s.primary - xm) * (s.secondary - ym)).sum::<f64>() / sxx;
        let at_neg = ym + b * (p_neg - xm);
        let var = 1.0 / sw + (p_neg - xm).powi(2) / sxx + se_median(&yn).powi(2);
        let off = at_neg - y_neg;
        (b, off, off / var.sqrt().max(1e-12))
    } else {
        (c, 0.0, 0.0)
    };
    // the dim half's and the bright half's local slopes
    let k = out.len();
    let (slope_dim, slope_bright, drift_z) = if k >= 3 {
        let m = k / 2;
        let (d1, d2) = (out[m].primary - out[0].primary, out[k - 1].primary - out[m].primary);
        if d1.abs() > 1e-9 && d2.abs() > 1e-9 {
            let lo = (out[m].secondary - out[0].secondary) / d1;
            let hi = (out[k - 1].secondary - out[m].secondary) / d2;
            // both slopes use the middle segment, so its error enters their difference twice over
            let var = (se[0] / d1).powi(2) + (se[m] * (1.0 / d1 + 1.0 / d2)).powi(2) + (se[k - 1] / d2).powi(2);
            (lo, hi, (hi - lo) / var.sqrt().max(1e-12))
        } else {
            // segments on one level (the detector is at its end): there is no slope to compare
            (f64::NAN, f64::NAN, 0.0)
        }
    } else {
        (f64::NAN, f64::NAN, 0.0)
    };
    let last = out.last().unwrap();
    let (last_ssi_self, last_ssi_matrix) = (last.ssi_self, last.ssi_matrix);
    // a drift counts when it is real (z) and large enough to matter: at least a fifth of the spillover, or half a
    // percentage point when there is little spillover
    let drift_big = (slope_bright - slope_dim).abs() >= 0.2 * c.abs().max(0.025);
    let fault = if drift_z.abs() >= Z_LIMIT && drift_big {
        Fault::Curved
    } else if offset_z.abs() >= Z_LIMIT && offset.abs() >= 2.0 * sd {
        Fault::NegativeMismatch
    } else {
        Fault::None
    };
    Ok(PairReport { segments: out, neg_secondary: y_neg, neg_sd: sd, coefficient: c, coefficient_se: c_se, slope, slope_dim, slope_bright, drift_z, offset, offset_z, last_ssi_self, last_ssi_matrix, fault })
}

/// A control's verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Verdict {
    Ok,
    Suspect,
    Bad,
}

impl Verdict {
    pub fn label(self) -> &'static str {
        match self {
            Verdict::Ok => "ok",
            Verdict::Suspect => "suspect",
            Verdict::Bad => "bad",
        }
    }
}

/// How bright a control is, and whether it is bright enough for the samples.
#[derive(Debug, Clone, PartialEq)]
pub struct Brightness {
    /// (median of the positives - median of the negatives) / (2 x robust SD of the negatives), on the primary.
    pub stain_index: f64,
    /// The positives' 99.5th percentile on the primary (raw).
    pub top: f64,
    /// The stained samples' 99.5th percentile on the primary, when samples were given.
    pub sample_top: Option<f64>,
}

impl Brightness {
    /// Dimmer than the samples (by a quarter or more), or a weak stain.
    pub fn dim(&self) -> bool {
        self.sample_top.is_some_and(|s| s > 1.25 * self.top) || self.stain_index < 3.0
    }
}

pub fn brightness(primary: &[f64], pos: &[usize], neg: &[usize], sample_top: Option<f64>) -> Brightness {
    let (pp, pn) = (pick(primary, pos), pick(primary, neg));
    let stain_index = (stats::median(&pp) - stats::median(&pn)) / (2.0 * rsd_floor(&pn));
    Brightness { stain_index, top: stats::percentile(&pp, 99.5), sample_top }
}

/// The uncertainty of a pair's coefficient carried to the samples' brightest level, in SSI units: how far off the
/// samples' brightest cells may sit in the secondary detector from the coefficient's standard error alone.
pub fn extrapolated_ssi(p: &PairReport, level: f64, p_neg: f64) -> f64 {
    p.coefficient_se * (level - p_neg).max(0.0) / (2.0 * p.neg_sd)
}

/// A control's verdict from its pairs and its brightness: bad when a fault (or the matrix) leaves the brightest
/// segment at |SSI| >= 1, or a dim control's coefficient uncertainty reaches 1 SSI at the samples' brightest level;
/// suspect when a fault is real but smaller, the control is dim, or too few segments are left to test.
pub fn verdict(pairs: &[PairReport], b: &Brightness, n_segments: usize, p_neg: f64) -> Verdict {
    let mut v = Verdict::Ok;
    for p in pairs {
        let big = p.last_ssi_self.abs() >= SSI_LIMIT;
        match p.fault {
            Fault::Curved | Fault::NegativeMismatch if big => v = v.max(Verdict::Bad),
            Fault::Curved | Fault::NegativeMismatch => v = v.max(Verdict::Suspect),
            // (a matrix that does not fit a consistent control is the matrix's fault, and is said with the matrix)
            Fault::None => {}
        }
    }
    if b.dim() {
        let carried = b.sample_top.map_or(0.0, |top| pairs.iter().map(|p| extrapolated_ssi(p, top, p_neg)).fold(0.0, f64::max));
        v = v.max(if b.sample_top.is_some_and(|s| s > 1.25 * b.top) && carried >= SSI_LIMIT { Verdict::Bad } else { Verdict::Suspect });
    }
    if n_segments < 3 {
        v = v.max(Verdict::Suspect);
    }
    v
}

/// The density cut between a negative and a positive population (Otsu on the arcsinh scale), when the two are
/// clearly apart: the positives' median at least 4 robust SDs of the negatives above the negatives' median, and
/// each side holding at least 1 % of the events. `None` for a single population.
pub fn bimodal_cut(v: &[f64], cofactor: f64) -> Option<f64> {
    if v.len() < 20 {
        return None;
    }
    let t: Vec<f64> = v.iter().map(|&x| (x / cofactor).asinh()).collect();
    let cut = cofactor * stats::otsu(&t).sinh();
    let (lo, hi): (Vec<f64>, Vec<f64>) = v.iter().partition(|&&x| x <= cut);
    let min = (v.len() / 100).max(5);
    if lo.len() < min || hi.len() < min {
        return None;
    }
    (stats::median(&hi) - stats::median(&lo) >= 4.0 * rsd_floor(&lo)).then_some(cut)
}

/// CompensAID on a stained, compensated sample for one marker pair: the primary-positive cells that are negative in
/// the secondary, in segments, each one's SSI against the cells negative for both. `None` when the primary has no
/// clear positive population (positives' median under 2 stain-index units above the negatives) or too few events.
pub fn sample_pair_ssi(primary: &[f64], secondary: &[f64], opts: &Opts) -> Option<Vec<(usize, f64, f64)>> {
    let n = primary.len().min(secondary.len());
    let pc = bimodal_cut(&primary[..n], opts.cofactor)?;
    // the secondary's own positives are set from the primary-negative cells, whose secondary no compensation error
    // of this pair moves; without a clear positive population there, every cell counts as secondary-negative
    let pneg_rows: Vec<usize> = (0..n).filter(|&r| primary[r] <= pc).collect();
    let sc = bimodal_cut(&pick(secondary, &pneg_rows), opts.cofactor).unwrap_or(f64::INFINITY);
    let reference: Vec<usize> = pneg_rows.iter().copied().filter(|&r| secondary[r] <= sc).collect();
    let pos: Vec<usize> = (0..n).filter(|&r| primary[r] > pc && secondary[r] <= sc).collect();
    if reference.len() < opts.min_events || pos.len() < opts.min_events {
        return None;
    }
    let sref = pick(secondary, &reference);
    let (m, sd) = (stats::median(&sref), rsd_floor(&sref));
    let segs = segments(primary, &pos, opts);
    if segs.is_empty() {
        return None;
    }
    Some(segs.iter().map(|s| (s.len(), stats::median(&pick(primary, s)), (stats::median(&pick(secondary, s)) - m) / (2.0 * sd))).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    fn gauss(rng: &mut Rng) -> f64 {
        let (u1, u2) = (rng.next_f64().max(1e-300), rng.next_f64());
        (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos()
    }

    /// A control: 40 % negatives, 60 % positives with lognormal brightness around `bright`. The secondary carries
    /// `spill(p)` x p plus `neg_shift` on the negatives only (their autofluorescence differs from the positives').
    fn control(seed: u64, bright: f64, neg_shift: f64, spill: impl Fn(f64) -> f64) -> (Vec<f64>, Vec<f64>) {
        let mut rng = Rng::new(seed);
        let (mut p, mut y) = (Vec::new(), Vec::new());
        for i in 0..20_000 {
            let is_pos = i % 5 >= 2;
            let dye = if is_pos { bright * (0.8 * gauss(&mut rng)).exp() } else { 0.0 };
            p.push(200.0 + dye + 60.0 * gauss(&mut rng));
            y.push(300.0 + spill(dye) * dye + 60.0 * gauss(&mut rng) + if is_pos { 0.0 } else { neg_shift });
        }
        (p, y)
    }

    fn run(p: &[f64], y: &[f64]) -> (PairReport, usize, Brightness) {
        let cut = 200.0 + 4.0 * 60.0;
        let pos: Vec<usize> = (0..p.len()).filter(|&r| p[r] > cut).collect();
        let neg: Vec<usize> = (0..p.len()).filter(|&r| p[r] <= cut).collect();
        let segs = segments(p, &pos, &Opts::default());
        (check_pair(p, y, None, &pos, &neg, &segs).unwrap(), segs.len(), brightness(p, &pos, &neg, None))
    }

    #[test]
    fn a_good_control_is_flat_in_every_segment() {
        let (p, y) = control(1, 20_000.0, 0.0, |_| 0.12);
        let (r, k, b) = run(&p, &y);
        assert_eq!(k, 4);
        assert_eq!(r.fault, Fault::None, "{r:?}");
        assert!((r.coefficient - 0.12).abs() < 0.005 && (r.slope - 0.12).abs() < 0.005, "{r:?}");
        assert!(r.last_ssi_self.abs() < 1.0, "{r:?}");
        assert_eq!(verdict(&[r], &b, k, 200.0), Verdict::Ok);
    }

    #[test]
    fn a_tandem_whose_spillover_grows_with_intensity_bends_the_local_slopes() {
        // spillover 5 % for dim cells rising to about 20 % for the brightest (a degrading tandem)
        let (p, y) = control(2, 20_000.0, 0.0, |d| 0.05 + 0.15 * (d / 60_000.0).min(1.0));
        let (r, k, b) = run(&p, &y);
        assert_eq!(r.fault, Fault::Curved, "{r:?}");
        assert!(r.slope_bright > r.slope_dim, "{r:?}");
        assert!(r.last_ssi_self >= 1.0, "the brightest cells are left under-compensated: {r:?}");
        assert_eq!(verdict(&[r], &b, k, 200.0), Verdict::Bad);
    }

    #[test]
    fn a_negative_brighter_than_the_positives_background_shows_as_an_offset() {
        // the negatives sit 400 higher in the secondary than the positives' own background
        let (p, y) = control(3, 20_000.0, 400.0, |_| 0.10);
        let (r, k, b) = run(&p, &y);
        assert_eq!(r.fault, Fault::NegativeMismatch, "{r:?}");
        assert!((r.offset + 400.0).abs() < 80.0, "offset {}", r.offset);
        assert!((r.slope - 0.10).abs() < 0.01, "the slope is not fooled: {}", r.slope);
        assert!(r.segments.first().unwrap().coefficient < r.segments.last().unwrap().coefficient, "per-segment estimates climb towards the true value: {:?}", r.segments);
        assert!(verdict(&[r], &b, k, 200.0) >= Verdict::Suspect);
    }

    #[test]
    fn a_dim_control_is_suspect_and_bad_when_the_samples_are_much_brighter() {
        let (p, y) = control(4, 900.0, 0.0, |_| 0.12);
        let cut = 200.0 + 4.0 * 60.0;
        let pos: Vec<usize> = (0..p.len()).filter(|&r| p[r] > cut).collect();
        let neg: Vec<usize> = (0..p.len()).filter(|&r| p[r] <= cut).collect();
        let segs = segments(&p, &pos, &Opts::default());
        let r = check_pair(&p, &y, None, &pos, &neg, &segs).unwrap();
        let alone = brightness(&p, &pos, &neg, None);
        let vs = brightness(&p, &pos, &neg, Some(200_000.0));
        assert!(vs.dim());
        assert!(extrapolated_ssi(&r, 200_000.0, 200.0) >= 1.0, "{}", extrapolated_ssi(&r, 200_000.0, 200.0));
        assert_eq!(verdict(&[r.clone()], &vs, segs.len(), 200.0), Verdict::Bad);
        assert!(verdict(&[r], &alone, segs.len(), 200.0) <= Verdict::Suspect);
    }

    #[test]
    fn sparse_segments_are_merged_and_a_stained_sample_flags_an_over_compensated_bright_end() {
        let p: Vec<f64> = (0..200).map(|i| 1000.0 + i as f64).chain(std::iter::once(1e6)).collect();
        let pos: Vec<usize> = (0..p.len()).collect();
        let s = segments(&p, &pos, &Opts::default());
        assert!(s.iter().all(|x| x.len() >= MIN_EVENTS) && s.iter().map(Vec::len).sum::<usize>() == p.len(), "{:?}", s.iter().map(Vec::len).collect::<Vec<_>>());
        // a sample: CD3+ cells over-compensated in the secondary by 8 % of their brightness
        let mut rng = Rng::new(5);
        let (mut a, mut b) = (Vec::new(), Vec::new());
        for i in 0..20_000 {
            let d = if i % 2 == 0 { 30_000.0 * (0.6 * gauss(&mut rng)).exp() } else { 0.0 };
            a.push(d + 50.0 * gauss(&mut rng));
            b.push(-0.08 * d + 50.0 * gauss(&mut rng));
        }
        let ssi = sample_pair_ssi(&a, &b, &Opts::default()).unwrap();
        assert!(ssi.last().unwrap().2 < -1.0, "{ssi:?}");
        let flat: Vec<f64> = (0..20_000).map(|_| 50.0 * gauss(&mut rng)).collect();
        let ok = sample_pair_ssi(&a, &flat, &Opts::default()).unwrap();
        assert!(ok.last().unwrap().2.abs() < 1.0, "{ok:?}");
    }
}
