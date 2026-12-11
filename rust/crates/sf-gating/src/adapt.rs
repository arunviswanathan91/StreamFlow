//! Adaptive gate transfer by landmark registration.
//!
//! A gate drawn on one sample is moved onto another so that it keeps the same place relative to the populations,
//! not the same coordinates: on each axis the density peaks of the gate's parent population are found in both
//! samples (`sf_core::shape`), paired in order by an alignment that may leave a peak without a counterpart
//! ([`match_landmarks`]: distance, difference in share, and a price for every unpaired peak), and the gate's
//! coordinates are carried through the piecewise-linear map between the paired peaks (beyond the outermost peaks,
//! the nearest peak's shift).
//!
//! This is the landmark-registration idea of Hahne et al., "Per-channel basis normalization methods for flow
//! cytometry data", Cytometry A 77:121-131 (2010) (flowStats `gaussNorm` / `warpSet`), applied to the gate rather
//! than to the data, so the sample's values are never changed. It stays conservative: when no peak corresponds,
//! or a pair would move too far to be the same population, the axis is left as drawn with the reason; and every
//! adapted gate gets a [`confidence`] from how well the peaks correspond and whether a narrower or wider density
//! kernel would have moved it to the same events.

use crate::gate::{Gate, GateKind};
use sf_core::shape::shape;

/// A monotone map of one axis from the source sample to the target sample.
#[derive(Debug, Clone, PartialEq)]
pub struct AxisWarp {
    /// Matched landmarks (peak positions), source and target, increasing. Empty = identity.
    pub src: Vec<f64>,
    pub dst: Vec<f64>,
    /// Why the axis was left as drawn (identity), or which peaks had no counterpart (partial match).
    pub note: Option<String>,
}

impl AxisWarp {
    pub fn identity(note: Option<String>) -> AxisWarp {
        AxisWarp { src: vec![], dst: vec![], note }
    }

    pub fn is_identity(&self) -> bool {
        self.src.is_empty()
    }

    /// Carry a coordinate through the map.
    pub fn map(&self, x: f64) -> f64 {
        let k = self.src.len();
        if k == 0 || !x.is_finite() {
            return x;
        }
        if x <= self.src[0] {
            return x + (self.dst[0] - self.src[0]);
        }
        if x >= self.src[k - 1] {
            return x + (self.dst[k - 1] - self.src[k - 1]);
        }
        let i = self.src.windows(2).position(|w| x >= w[0] && x <= w[1]).unwrap_or(0);
        let t = (x - self.src[i]) / (self.src[i + 1] - self.src[i]);
        self.dst[i] + t * (self.dst[i + 1] - self.dst[i])
    }
}

/// Settings for finding landmarks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LandmarkOptions {
    /// A peak needs at least this share of the parent's events to be a landmark (default 5%).
    pub min_share: f64,
    /// Valleys shallower than this (relative depth 0..1) do not separate peaks (default 0.2).
    pub min_depth: f64,
    /// A matched pair further apart than this fraction of the source's 1st-99th percentile span is not trusted
    /// (default 0.5): the axis is left as drawn.
    pub max_shift: f64,
    /// Kernel bandwidth multiplier for the density (default 1).
    pub adjust: f64,
}

impl Default for LandmarkOptions {
    fn default() -> Self {
        LandmarkOptions { min_share: 0.05, min_depth: 0.2, max_shift: 0.5, adjust: 1.0 }
    }
}

/// A landmark: a density peak with the share of events under it and its rank (share of events below the peak's
/// middle, 0..1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Landmark {
    pub at: f64,
    pub share: f64,
    pub rank: f64,
}

/// Cost of pairing two peaks: difference in rank in units of 0.16 (a shift or stretch of the axis does not change
/// a peak's rank, so a batch shift costs nothing here), + 0.3 x |log ratio of their shares|, + the distance on the
/// axis in units of the source's 1st-99th percentile span (which breaks ties in favour of the nearer peak).
fn pair_cost(a: Landmark, b: Landmark, span: f64) -> f64 {
    (a.rank - b.rank).abs() / 0.16 + 0.3 * (a.share.max(1e-6) / b.share.max(1e-6)).ln().abs() + (a.at - b.at).abs() / span
}

/// Cost of leaving a peak unpaired.
fn gap_cost(a: Landmark) -> f64 {
    0.4 + a.share
}

/// Pair the peaks of two samples in order (an alignment by dynamic programming, as in sequence alignment): every
/// peak is either paired with one peak of the other sample, keeping the order, or left unpaired. Returns the pairs
/// (index in `a`, index in `b`) and the total cost.
pub fn match_landmarks(a: &[Landmark], b: &[Landmark], span: f64) -> (Vec<(usize, usize)>, f64) {
    let (n, m) = (a.len(), b.len());
    let span = span.max(1e-12);
    let mut d = vec![vec![0.0f64; m + 1]; n + 1];
    for i in 1..=n {
        d[i][0] = d[i - 1][0] + gap_cost(a[i - 1]);
    }
    for j in 1..=m {
        d[0][j] = d[0][j - 1] + gap_cost(b[j - 1]);
    }
    for i in 1..=n {
        for j in 1..=m {
            let pair = d[i - 1][j - 1] + pair_cost(a[i - 1], b[j - 1], span);
            let skip_a = d[i - 1][j] + gap_cost(a[i - 1]);
            let skip_b = d[i][j - 1] + gap_cost(b[j - 1]);
            d[i][j] = pair.min(skip_a).min(skip_b);
        }
    }
    let (mut i, mut j, mut pairs) = (n, m, Vec::new());
    while i > 0 && j > 0 {
        if (d[i][j] - (d[i - 1][j - 1] + pair_cost(a[i - 1], b[j - 1], span))).abs() < 1e-12 {
            pairs.push((i - 1, j - 1));
            i -= 1;
            j -= 1;
        } else if (d[i][j] - (d[i - 1][j] + gap_cost(a[i - 1]))).abs() < 1e-12 {
            i -= 1;
        } else {
            j -= 1;
        }
    }
    pairs.reverse();
    (pairs, d[n][m])
}

/// One axis registered between two samples.
#[derive(Debug, Clone, PartialEq)]
pub struct Registration {
    pub warp: AxisWarp,
    /// How well the peaks correspond, 0..1: the share of events under peaks that found a counterpart, in whichever
    /// sample has less (1 = every peak paired; a population that appears or vanishes lowers it). A change in the
    /// populations' proportions does not: that is what the gate is there to measure.
    pub alignment: f64,
    /// The same registration with a narrower (x0.7) and a wider (x1.4) density kernel, for the agreement check.
    pub variants: Vec<AxisWarp>,
}

fn landmarks(v: &[f64], opts: &LandmarkOptions) -> Result<Vec<Landmark>, String> {
    let s = shape(v, opts.adjust, opts.min_share, opts.min_depth)?;
    let mut below = 0.0;
    let mut out = Vec::new();
    for p in &s.peaks {
        if p.share >= opts.min_share {
            out.push(Landmark { at: p.at, share: p.share, rank: below + p.share / 2.0 });
        }
        below += p.share;
    }
    Ok(out)
}

fn warp_and_correspondence(src: &[f64], dst: &[f64], span: f64, opts: &LandmarkOptions) -> (AxisWarp, f64) {
    let (a, b) = match (landmarks(src, opts), landmarks(dst, opts)) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(e), _) | (_, Err(e)) => return (AxisWarp::identity(Some(format!("no density to register ({e})"))), 0.0),
    };
    if a.is_empty() || b.is_empty() {
        return (AxisWarp::identity(Some("no clear peak in one of the samples".into())), 0.0);
    }
    let (pairs, _) = match_landmarks(&a, &b, span);
    // correspondence: the share of events under paired peaks, in whichever sample has less of them
    let paired = |side: &[Landmark], pick: &dyn Fn(&(usize, usize)) -> usize| -> f64 { pairs.iter().map(|p| side[pick(p)].share).sum::<f64>() / side.iter().map(|l| l.share).sum::<f64>().max(1e-12) };
    let corr = paired(&a, &|p| p.0).min(paired(&b, &|p| p.1));
    if pairs.is_empty() {
        return (AxisWarp::identity(Some(format!("{} peak(s) in the source and {} in the target, none of which correspond: left as drawn", a.len(), b.len()))), 0.0);
    }
    if let Some(&(i, j)) = pairs.iter().find(|&&(i, j)| (b[j].at - a[i].at).abs() > opts.max_shift * span) {
        return (
            AxisWarp::identity(Some(format!("peak {} would move by {:.0}% of the data's range, too far to be the same population: left as drawn", i + 1, 100.0 * (b[j].at - a[i].at).abs() / span))),
            0.0,
        );
    }
    let note = (pairs.len() < a.len().max(b.len())).then(|| format!("{} of {} source peak(s) paired with {} of {} target peak(s); the rest have no counterpart", pairs.len(), a.len(), pairs.len(), b.len()));
    // a partial match is still used (the warp is not identity); the note says which peaks had no counterpart
    (AxisWarp { src: pairs.iter().map(|p| a[p.0].at).collect(), dst: pairs.iter().map(|p| b[p.1].at).collect(), note }, corr)
}

/// Landmarks of one axis: `src` / `dst` are the parent population's values on the gate's scale in each sample.
/// Peaks are paired by [`match_landmarks`], so a peak that appears or disappears between samples does not shift
/// the pairing of the others.
pub fn axis_warp(src: &[f64], dst: &[f64], opts: &LandmarkOptions) -> AxisWarp {
    register_axis(src, dst, opts).warp
}

/// [`axis_warp`] with how well the peaks correspond and two bandwidth variants.
pub fn register_axis(src: &[f64], dst: &[f64], opts: &LandmarkOptions) -> Registration {
    let f: Vec<f64> = src.iter().copied().filter(|x| x.is_finite()).collect();
    let span = (sf_core::stats::percentile(&f, 99.0) - sf_core::stats::percentile(&f, 1.0)).max(1e-12);
    let (warp, alignment) = warp_and_correspondence(src, dst, span, opts);
    let variants = [0.7, 1.4].iter().map(|&k| warp_and_correspondence(src, dst, span, &LandmarkOptions { adjust: opts.adjust * k, ..*opts }).0).collect();
    Registration { warp, alignment, variants }
}

/// Share of the union selected by both: |A and B| / |A or B| (1 when both are empty).
pub fn jaccard(a: &[bool], b: &[bool]) -> f64 {
    let (mut both, mut either) = (0usize, 0usize);
    for (&x, &y) in a.iter().zip(b) {
        both += (x && y) as usize;
        either += (x || y) as usize;
    }
    if either == 0 { 1.0 } else { both as f64 / either as f64 }
}

/// Confidence in one adapted gate, 0..1, = agreement x sqrt(alignment) x boundary:
/// `agreement` the smallest Jaccard between the adapted gate's events and those of the bandwidth variants,
/// `alignment` the poorer of the two axes' peak correspondence, `boundary` 1 unless the adapted gate's edge sits
/// in a denser place than the plain copy's (then plain / adapted edge sensitivity). Below 0.8: review it.
pub fn confidence(agreement: f64, alignment: f64, boundary: f64) -> f64 {
    (agreement.clamp(0.0, 1.0) * alignment.clamp(0.0, 1.0).sqrt() * boundary.clamp(0.0, 1.0)).clamp(0.0, 1.0)
}

/// The gate carried through the axis maps (`yw` is ignored for a one-axis gate). Rectangle, interval, polygon
/// and quadrant coordinates are mapped exactly; an ellipse's extents are mapped, which keeps its centre on the
/// population and stretches it with the axes. A curly quad's centre is mapped and its two curliness values (raw
/// data units, not positions: `xs[1]`, `ys[1]`) are kept. Indexed gates (fixed event sets) cannot be moved, and
/// percentile and tethered gates find their bounds on each sample by themselves.
pub fn adapt_gate(gate: &Gate, xw: &AxisWarp, yw: &AxisWarp) -> Result<Gate, String> {
    match gate.kind {
        GateKind::Indexed(_) => return Err("a fixed event set has no shape to move".into()),
        GateKind::Percentile { .. } | GateKind::Tethered { .. } => return Err("a percentile or tethered gate finds its bounds on each sample by itself: there is nothing to adapt".into()),
        _ => {}
    }
    let (nx, ny) = positions(gate);
    let mut g = gate.clone();
    g.xs.iter_mut().take(nx).for_each(|x| *x = xw.map(*x));
    if gate.y_chan.is_some() {
        g.ys.iter_mut().take(ny).for_each(|y| *y = yw.map(*y));
    }
    Ok(g)
}

/// How many of a gate's `xs` and `ys` are positions on the axes (the rest are not coordinates: a curly quad's
/// curliness), for anything that moves a gate.
pub fn positions(gate: &Gate) -> (usize, usize) {
    match gate.kind {
        GateKind::CurlyQuad(_) => (1, 1),
        _ => (gate.xs.len(), gate.ys.len()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sf_core::rng::Rng;

    fn two_peaks(rng: &mut Rng, n: usize, lo: f64, hi: f64, share_hi: f64) -> Vec<f64> {
        (0..n)
            .map(|_| {
                let (u, v) = (rng.next_f64().max(1e-12), rng.next_f64());
                let z = (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos();
                if rng.next_f64() < share_hi { hi + 0.3 * z } else { lo + 0.3 * z }
            })
            .collect()
    }

    /// A curly quad's centre moves with the axes; its curliness (raw units, not a position) stays as drawn.
    #[test]
    fn a_curly_quads_curliness_is_not_moved_as_a_coordinate() {
        use crate::gate::Quad;
        let id = sf_core::scale::ScaleSpec::Identity;
        let g = Gate::curly_quad("CD4", "CD8", Quad::Q1, 100.0, 200.0, 5.0, 3.0, id.clone(), id.clone()).unwrap();
        let (xw, yw) = (AxisWarp { src: vec![100.0], dst: vec![900.0], note: None }, AxisWarp { src: vec![200.0], dst: vec![50.0], note: None });
        let a = adapt_gate(&g, &xw, &yw).unwrap();
        assert_eq!((a.xs.clone(), a.ys.clone()), (vec![900.0, 5.0], vec![50.0, 3.0]));
        assert!(Gate::new(a.kind.clone(), &a.x_chan, a.y_chan.as_deref(), a.xs.clone(), a.ys.clone()).is_ok(), "still a valid curly quad");
        assert_eq!(positions(&g), (1, 1));
        // percentile and tethered gates find their own bounds per sample: refused with the reason
        let p = Gate::new(GateKind::Percentile { lo: 5.0, hi: 95.0 }, "CD4", None, vec![1.0, 2.0], vec![]).unwrap();
        assert!(adapt_gate(&p, &xw, &yw).unwrap_err().contains("nothing to adapt"));
    }

    #[test]
    fn a_shifted_and_stretched_axis_is_registered_on_its_peaks() {
        let mut rng = Rng::new(1);
        let src = two_peaks(&mut rng, 20_000, 1.0, 4.0, 0.4);
        // target: shifted up by 1.6 with the high peak 0.6 further, and a different mix (more high cells)
        let dst = two_peaks(&mut rng, 20_000, 2.6, 5.6, 0.6);
        let w = axis_warp(&src, &dst, &LandmarkOptions::default());
        assert!(w.note.is_none(), "{:?}", w.note);
        assert_eq!(w.src.len(), 2);
        assert!((w.map(1.0) - 2.6).abs() < 0.1 && (w.map(4.0) - 5.6).abs() < 0.1, "{w:?}");
        // the valley between the peaks moves with them (2.5 sits half way: 4.1 in the target)
        assert!((w.map(2.5) - 4.1).abs() < 0.1, "{}", w.map(2.5));
        // beyond the outer peaks: the nearest peak's shift
        assert!((w.map(7.0) - (7.0 + w.dst[1] - w.src[1])).abs() < 1e-12);
        // a threshold gate in the valley keeps selecting the high population despite the shift
        let gate = Gate::interval("CD4", 2.5, 10.0).unwrap();
        let moved = adapt_gate(&gate, &w, &AxisWarp::identity(None)).unwrap();
        let share = |g: &Gate, v: &[f64]| v.iter().filter(|&&x| g.contains(x, 0.0)).count() as f64 / v.len() as f64;
        assert!((share(&moved, &dst) - 0.6).abs() < 0.02, "adapted {}", share(&moved, &dst));
        assert!(share(&gate, &dst) > 0.8, "the static copy takes in the low population too: {}", share(&gate, &dst));
    }

    #[test]
    fn unmatched_peaks_or_a_jump_leave_the_axis_as_drawn_with_the_reason() {
        let mut rng = Rng::new(2);
        let src = two_peaks(&mut rng, 10_000, 1.0, 4.0, 0.5);
        let one = two_peaks(&mut rng, 10_000, 1.0, 1.0, 0.5);
        // one peak left in the target, where the source's low peak was: that pair is kept, the high peak has none
        let w = axis_warp(&src, &one, &LandmarkOptions::default());
        assert!(!w.is_identity() && w.src.len() == 1 && (w.src[0] - 1.0).abs() < 0.15 && (w.dst[0] - 1.0).abs() < 0.15, "{w:?}");
        assert!(w.note.as_deref().unwrap().contains("1 of 2 source peak(s)"), "{w:?}");
        assert!((w.map(3.3) - 3.3).abs() < 0.15);
        let far = two_peaks(&mut rng, 10_000, 4.0, 7.0, 0.5);
        let w = axis_warp(&src, &far, &LandmarkOptions { max_shift: 0.3, ..Default::default() });
        assert!(w.is_identity() && w.note.as_deref().unwrap().contains("too far"), "{w:?}");
        assert!(adapt_gate(&Gate::indexed(vec![1, 2]), &w, &w).is_err());
    }

    #[test]
    fn a_peak_that_appears_does_not_shift_the_pairing_of_the_others() {
        let mut rng = Rng::new(3);
        let gauss = |rng: &mut Rng, m: f64| {
            let (u, v) = (rng.next_f64().max(1e-12), rng.next_f64());
            m + 0.3 * (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
        };
        // source: negatives at 1 and positives at 5; target: shifted by +0.5, and a new intermediate population at 3
        let src: Vec<f64> = (0..20_000).map(|i| gauss(&mut rng, if i % 2 == 0 { 1.0 } else { 5.0 })).collect();
        let dst: Vec<f64> = (0..30_000).map(|i| gauss(&mut rng, [1.5, 3.5, 5.5][i % 3])).collect();
        let r = register_axis(&src, &dst, &LandmarkOptions::default());
        let w = &r.warp;
        assert_eq!(w.src.len(), 2, "{w:?}");
        assert!((w.dst[0] - 1.5).abs() < 0.15 && (w.dst[1] - 5.5).abs() < 0.15, "{w:?}");
        assert!(w.note.as_deref().unwrap().contains("2 of 2 source peak(s) paired with 2 of 3"), "{w:?}");
        assert!((r.alignment - 2.0 / 3.0).abs() < 0.05, "a new population holding a third of the target is unpaired: {}", r.alignment);
        // the same samples registered against themselves correspond perfectly
        let same = register_axis(&src, &src, &LandmarkOptions::default());
        assert!(same.alignment > 0.999 && same.variants.iter().all(|v| v.src.len() == 2), "{same:?}");
        let (pairs, cost) = match_landmarks(&[], &[], 1.0);
        assert!(pairs.is_empty() && cost == 0.0);
        assert!((jaccard(&[true, true, false, false], &[true, false, true, false]) - 1.0 / 3.0).abs() < 1e-12);
        assert!((confidence(0.9, 0.81, 1.0) - 0.81).abs() < 1e-12);
    }
}
