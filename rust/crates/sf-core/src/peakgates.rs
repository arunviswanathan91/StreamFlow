//! "Create gates on peaks" (FlowJo's histogram tool): one range gate per peak of a histogram, adjacent gates meeting
//! at the valley between their peaks, so together they hold every event.
//!
//! Written from the behaviour FlowJo documents (a gate per peak; "Too few peaks." when there is nothing to split).
//! The peaks and valleys are the app's own distribution shape ([`crate::shape::shape`], the same peaks
//! `channel_summary` reports): a binned Gaussian KDE with Silverman's bandwidth, a peak holding at least `min_share`
//! of the events, two peaks separate only when the valley between them dips at least 10 %. With more peaks than
//! `max_peaks`, the largest (by share of events) are kept and each pair of kept neighbours is split at the deepest
//! valley between them. The outer edges are the smallest value and just above the largest, so the gates (half-open)
//! cover the whole population.

use crate::shape::shape;

#[derive(Debug, Clone, PartialEq)]
pub struct PeakGates {
    /// Peak positions (display space), left to right.
    pub peaks: Vec<f64>,
    /// `peaks.len() + 1` edges: gate `i` is `[edges[i], edges[i + 1])`.
    pub edges: Vec<f64>,
    /// Share of the events under each kept peak, as the shape reports it.
    pub shares: Vec<f64>,
}

/// The default smallest peak, as a share of the events (as `channel_summary`).
pub const MIN_SHARE: f64 = 0.01;

/// `values`: the population's values on the axis (display space). `max_peaks` >= 2.
pub fn gates_on_peaks(values: &[f64], max_peaks: usize, min_share: f64) -> Result<PeakGates, String> {
    let v: Vec<f64> = values.iter().copied().filter(|x| x.is_finite()).collect();
    if v.len() < 10 {
        return Err(format!("Too few events ({}) to find peaks.", v.len()));
    }
    let lo = v.iter().cloned().fold(f64::INFINITY, f64::min);
    let hi = v.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    if !(hi > lo) {
        return Err("Too few peaks: every value is the same.".into());
    }
    let sh = shape(&v, 1.0, min_share, 0.1)?;
    if sh.peaks.len() < 2 {
        return Err(format!("Too few peaks: found {} on this histogram, a gate per peak needs at least 2.", sh.peaks.len()));
    }
    // keep the largest peaks, in order along the axis
    let mut keep: Vec<usize> = (0..sh.peaks.len()).collect();
    keep.sort_by(|&a, &b| sh.peaks[b].share.partial_cmp(&sh.peaks[a].share).unwrap());
    keep.truncate(max_peaks.max(2));
    keep.sort_unstable();
    let mut edges = vec![lo];
    for w in keep.windows(2) {
        // valleys w[0]..w[1]-1 lie between these two kept peaks: the deepest one
        let best = (w[0]..w[1]).max_by(|&a, &b| sh.valleys[a].depth.partial_cmp(&sh.valleys[b].depth).unwrap()).unwrap();
        edges.push(sh.valleys[best].at);
    }
    // just above the largest value, so the last half-open gate holds it
    edges.push(hi + (hi - lo) * 1e-9 + f64::EPSILON * hi.abs());
    Ok(PeakGates { peaks: keep.iter().map(|&i| sh.peaks[i].at).collect(), shares: keep.iter().map(|&i| sh.peaks[i].share).collect(), edges })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    fn normal(rng: &mut Rng) -> f64 {
        let (u, v) = (rng.next_f64().max(1e-300), rng.next_f64());
        (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
    }

    #[test]
    fn three_separated_populations_get_three_gates_that_split_at_the_valleys() {
        let mut rng = Rng::new(42);
        let mut v = Vec::new();
        let truth = [(1.0, 0.15, 5000), (2.5, 0.2, 3000), (4.0, 0.15, 2000)];
        for &(m, s, n) in &truth {
            v.extend((0..n).map(|_| m + s * normal(&mut rng)));
        }
        let g = gates_on_peaks(&v, 8, MIN_SHARE).unwrap();
        assert_eq!(g.peaks.len(), 3, "{g:?}");
        for (p, t) in g.peaks.iter().zip(&truth) {
            assert!((p - t.0).abs() < 0.08, "peak {p} vs {}", t.0);
        }
        // valleys sit between the populations (equal-SD neighbours split near the midpoint, weighted by size)
        assert!(g.edges[1] > 1.5 && g.edges[1] < 2.0 && g.edges[2] > 3.0 && g.edges[2] < 3.5, "{:?}", g.edges);
        // every event in exactly one gate; each gate holds its population to within 0.5 %
        let count = |a: f64, b: f64| v.iter().filter(|&&x| x >= a && x < b).count();
        let counts: Vec<usize> = (0..3).map(|i| count(g.edges[i], g.edges[i + 1])).collect();
        assert_eq!(counts.iter().sum::<usize>(), v.len());
        for (c, t) in counts.iter().zip(&truth) {
            assert!((*c as f64 - t.2 as f64).abs() < 0.005 * v.len() as f64, "{counts:?}");
        }
        // asking for 2 keeps the two largest (5000 and 3000) and splits between them at their valley
        let two = gates_on_peaks(&v, 2, MIN_SHARE).unwrap();
        assert_eq!(two.peaks.len(), 2);
        assert!((two.peaks[0] - 1.0).abs() < 0.08 && (two.peaks[1] - 2.5).abs() < 0.08, "{two:?}");
        assert_eq!(two.edges[1], g.edges[1]);
    }

    #[test]
    fn one_peak_is_too_few() {
        let mut rng = Rng::new(1);
        let v: Vec<f64> = (0..5000).map(|_| normal(&mut rng)).collect();
        let e = gates_on_peaks(&v, 8, MIN_SHARE).unwrap_err();
        assert!(e.starts_with("Too few peaks"), "{e}");
        assert!(gates_on_peaks(&[1.0; 50], 8, MIN_SHARE).is_err());
        assert!(gates_on_peaks(&[1.0, 2.0], 8, MIN_SHARE).is_err());
    }
}
