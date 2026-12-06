//! Adaptive gate transfer by landmark registration.
//!
//! A gate drawn on one sample is moved onto another so that it keeps the same place relative to the populations,
//! not the same coordinates: on each axis the density peaks of the gate's parent population are found in both
//! samples (`sf_core::shape`), matched in order, and the gate's coordinates are carried through the
//! piecewise-linear map between the matched peaks (beyond the outermost peaks, the nearest peak's shift).
//!
//! This is the landmark-registration idea of Hahne et al., "Per-channel basis normalization methods for flow
//! cytometry data", Cytometry A 77:121-131 (2010) (flowStats `gaussNorm` / `warpSet`), applied to the gate rather
//! than to the data, so the sample's values are never changed. It is deliberately conservative: an axis whose peak
//! counts differ between the samples is left as drawn and the reason is given, because pairing peaks that do not
//! correspond would move the gate onto a different population.

use crate::gate::{Gate, GateKind};
use sf_core::shape::shape;

/// A monotone map of one axis from the source sample to the target sample.
#[derive(Debug, Clone, PartialEq)]
pub struct AxisWarp {
    /// Matched landmarks (peak positions), source and target, increasing. Empty = identity.
    pub src: Vec<f64>,
    pub dst: Vec<f64>,
    /// Why the axis was left as drawn, when it was.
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
}

impl Default for LandmarkOptions {
    fn default() -> Self {
        LandmarkOptions { min_share: 0.05, min_depth: 0.2, max_shift: 0.5 }
    }
}

/// Landmarks of one axis: `src` / `dst` are the parent population's values on the gate's scale in each sample.
pub fn axis_warp(src: &[f64], dst: &[f64], opts: &LandmarkOptions) -> AxisWarp {
    let peaks = |v: &[f64]| -> Result<Vec<f64>, String> {
        let s = shape(v, 1.0, opts.min_share, opts.min_depth)?;
        Ok(s.peaks.iter().filter(|p| p.share >= opts.min_share).map(|p| p.at).collect())
    };
    let (a, b) = match (peaks(src), peaks(dst)) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(e), _) | (_, Err(e)) => return AxisWarp::identity(Some(format!("no density to register ({e})"))),
    };
    if a.is_empty() || b.is_empty() {
        return AxisWarp::identity(Some("no clear peak in one of the samples".into()));
    }
    if a.len() != b.len() {
        return AxisWarp::identity(Some(format!("{} peak(s) in the source and {} in the target: which corresponds to which is not clear, so this axis is left as drawn", a.len(), b.len())));
    }
    let f: Vec<f64> = src.iter().copied().filter(|x| x.is_finite()).collect();
    let span = sf_core::stats::percentile(&f, 99.0) - sf_core::stats::percentile(&f, 1.0);
    if let Some(i) = (0..a.len()).find(|&i| (b[i] - a[i]).abs() > opts.max_shift * span.max(1e-12)) {
        return AxisWarp::identity(Some(format!("peak {} would move by {:.0}% of the data's range, too far to be the same population: left as drawn", i + 1, 100.0 * (b[i] - a[i]).abs() / span.max(1e-12))));
    }
    AxisWarp { src: a, dst: b, note: None }
}

/// The gate carried through the axis maps (`yw` is ignored for a one-axis gate). Rectangle, interval, polygon
/// and quadrant coordinates are mapped exactly; an ellipse's extents are mapped, which keeps its centre on the
/// population and stretches it with the axes. Indexed gates (fixed event sets) cannot be moved.
pub fn adapt_gate(gate: &Gate, xw: &AxisWarp, yw: &AxisWarp) -> Result<Gate, String> {
    if matches!(gate.kind, GateKind::Indexed(_)) {
        return Err("a fixed event set has no shape to move".into());
    }
    let mut g = gate.clone();
    g.xs = gate.xs.iter().map(|&x| xw.map(x)).collect();
    if gate.y_chan.is_some() {
        g.ys = gate.ys.iter().map(|&y| yw.map(y)).collect();
    }
    Ok(g)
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
        let w = axis_warp(&src, &one, &LandmarkOptions::default());
        assert!(w.is_identity() && w.note.as_deref().unwrap().contains("2 peak(s) in the source and 1"), "{w:?}");
        assert_eq!(w.map(3.3), 3.3);
        let far = two_peaks(&mut rng, 10_000, 4.0, 7.0, 0.5);
        let w = axis_warp(&src, &far, &LandmarkOptions { max_shift: 0.3, ..Default::default() });
        assert!(w.is_identity() && w.note.as_deref().unwrap().contains("too far"), "{w:?}");
        assert!(adapt_gate(&Gate::indexed(vec![1, 2]), &w, &w).is_err());
    }
}
