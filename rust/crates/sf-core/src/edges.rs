//! Events on a plot's edges: how many of a population's events sit on (or beyond) each edge of a plot at its
//! current scales and range, as FlowJo warns "n % of events are on the chart edges". Such events are piled where the
//! plot can no longer show their value: below the axis (off-scale low: clamped at the detector's floor, or pushed
//! below the plot by compensation) or above it (off-scale high: saturated at the detector's maximum). Statistics and
//! gates drawn there count a pile, not a distribution.
//!
//! An event counts as on an edge when, on the plot's display scale, it lies beyond the plot's range (it is drawn on
//! the frame), or when it is part of a PILE at the edge where the data end (the plot's own edge when the data run
//! past it, else the data's own extreme, which a plot fitted to its data shows against the frame): the band one
//! pixel wide (1/512 of the axis span) there holds more than 3 times as many events as the band just inside it. A
//! distribution that merely reaches the edge, or ends abruptly, is not a pile; clamped or saturated events are.

/// The share of a population on one edge, in percent, from which the edge is named in a warning.
pub const NOTE_PCT: f64 = 0.5;
/// The edge band, as a fraction of the axis span (one pixel of a 512-pixel plot).
pub const BAND: f64 = 1.0 / 512.0;
/// How many times fuller than the band just inside it the edge band must be to be a pile.
pub const PILE: f64 = 3.0;

/// One axis's two edges.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct AxisEdges {
    /// Events on or beyond the low edge, and of them how many lie beyond the plot's range.
    pub low: usize,
    pub low_beyond: usize,
    /// Events on or beyond the high edge, and of them how many lie beyond the plot's range.
    pub high: usize,
    pub high_beyond: usize,
    /// Events at the detector's maximum (raw value at 99.9 % of its range or above): saturated.
    pub saturated: usize,
}

/// A plot's edges for one population.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Edges {
    /// Events with a finite position on the plot.
    pub n: usize,
    pub x: AxisEdges,
    /// `None` for a histogram.
    pub y: Option<AxisEdges>,
    /// Events on at least one edge.
    pub any: usize,
}

impl Edges {
    pub fn pct(&self, k: usize) -> f64 {
        if self.n == 0 { 0.0 } else { 100.0 * k as f64 / self.n as f64 }
    }
}

/// The two edge tests of one axis: `(at or below the low edge, beyond it, at or above the high edge, beyond it)`.
fn tests(v: &[f64], lo: f64, hi: f64) -> impl Fn(f64) -> (bool, bool, bool, bool) + use<> {
    let fin = v.iter().copied().filter(|x| x.is_finite());
    let (dmin, dmax) = fin.fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), x| (a.min(x), b.max(x)));
    let tol = (hi - lo).abs() * BAND;
    let (e_lo, e_hi) = (lo.max(dmin), hi.min(dmax));
    // a pile: the edge band holds more than PILE times the band just inside it (and at least 2 events)
    let count = |a: f64, b: f64| v.iter().filter(|&&x| x > a && x <= b).count();
    let band_lo = v.iter().filter(|&&x| x >= lo && x <= e_lo + tol).count();
    let band_hi = v.iter().filter(|&&x| x <= hi && x >= e_hi - tol).count();
    let pile_lo = band_lo >= 2 && band_lo as f64 > PILE * count(e_lo + tol, e_lo + 2.0 * tol) as f64;
    let pile_hi = band_hi >= 2 && band_hi as f64 > PILE * count(e_hi - 2.0 * tol, e_hi - tol - f64::EPSILON * e_hi.abs()) as f64;
    move |x: f64| (x < lo || (pile_lo && x <= e_lo + tol), x < lo, x > hi || (pile_hi && x >= e_hi - tol), x > hi)
}

/// Count the events of `points` (display coordinates) on each edge of the plot range `(x0, x1, y0, y1)`; for a
/// histogram (`hist`) only x is judged. `raw_x` / `raw_y`: the raw values with the detector's range, to count
/// saturated events.
pub fn plot_edges(points: &[(f64, f64)], range: (f64, f64, f64, f64), hist: bool, raw_x: Option<(&[f64], f64)>, raw_y: Option<(&[f64], f64)>) -> Edges {
    let pts: Vec<(f64, f64)> = points.iter().copied().filter(|p| p.0.is_finite() && (hist || p.1.is_finite())).collect();
    let (x0, x1, y0, y1) = range;
    let xs: Vec<f64> = pts.iter().map(|p| p.0).collect();
    let ys: Vec<f64> = pts.iter().map(|p| p.1).collect();
    let tx = tests(&xs, x0, x1);
    let ty = tests(&ys, y0, y1);
    let mut e = Edges { n: pts.len(), x: AxisEdges::default(), y: if hist { None } else { Some(AxisEdges::default()) }, any: 0 };
    for &(a, b) in &pts {
        let (l, lb, h, hb) = tx(a);
        let mut on = l || h;
        e.x.low += l as usize;
        e.x.low_beyond += lb as usize;
        e.x.high += h as usize;
        e.x.high_beyond += hb as usize;
        if let Some(y) = e.y.as_mut() {
            let (l, lb, h, hb) = ty(b);
            on |= l || h;
            y.low += l as usize;
            y.low_beyond += lb as usize;
            y.high += h as usize;
            y.high_beyond += hb as usize;
        }
        e.any += on as usize;
    }
    let sat = |raw: Option<(&[f64], f64)>| raw.map_or(0, |(v, top)| if top > 0.0 { v.iter().filter(|&&x| x >= 0.999 * top).count() } else { 0 });
    e.x.saturated = sat(raw_x);
    if let Some(y) = e.y.as_mut() {
        y.saturated = sat(raw_y);
    }
    e
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn piles_on_each_edge_are_counted_and_a_smooth_cloud_has_none() {
        let mut rng = crate::rng::Rng::new(7);
        // 10 000 events spread uniformly over 100..900 x 100..900 (ending abruptly: still no pile)
        let mut pts: Vec<(f64, f64)> = (0..10_000).map(|_| (100.0 + 800.0 * rng.next_f64(), 100.0 + 800.0 * rng.next_f64())).collect();
        let clean = plot_edges(&pts, (90.0, 910.0, 90.0, 910.0), false, None, None);
        assert_eq!(clean.any, 0, "{clean:?}");
        // then 400 clamped at x = 0 and 150 saturated at y = 1000
        pts.extend((0..400).map(|i| (0.0, 200.0 + i as f64)));
        pts.extend((0..150).map(|i| (300.0 + i as f64, 1000.0)));
        let raw_y: Vec<f64> = pts.iter().map(|p| p.1).collect();
        let e = plot_edges(&pts, (-10.0, 1010.0, -10.0, 1010.0), false, None, Some((&raw_y, 1000.0)));
        assert_eq!(e.n, 10_550);
        assert_eq!(e.x.low, 400, "{e:?}");
        assert_eq!(e.y.unwrap().high, 150);
        assert_eq!(e.y.unwrap().saturated, 150);
        assert_eq!(e.x.low_beyond, 0);
        assert_eq!(e.any, 550);
        // a fixed range that cuts the cloud: the events beyond it are on the edge and counted as beyond
        let cut = plot_edges(&pts, (50.0, 1010.0, -10.0, 1010.0), false, None, None);
        assert_eq!((cut.x.low, cut.x.low_beyond), (400, 400));
        let h = plot_edges(&pts, (-10.0, 1010.0, 0.0, 1.0), true, None, None);
        assert!(h.y.is_none() && h.x.low == 400);
    }
}
