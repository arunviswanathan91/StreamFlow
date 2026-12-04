//! Two drawing aids from the old app (its "differentiators" #1 and #4), on the plot's own display space:
//!
//! * **Valleys** for snapping: local minima of the smoothed marginal density between two real peaks (a dip below
//!   85 % of the lower flanking peak). A gate edge drawn within a few pixels of one snaps onto it, so a positive /
//!   negative split lands where the populations actually separate.
//! * **Boundary confidence**: the density along a gate's outline as a fraction of the plot's densest spot.
//!   An outline through empty space (low) separates cleanly; one cutting through a crowd (high) puts its count at
//!   the mercy of a pixel. Shown as a green / yellow / red dot, never as a change to the gate itself.
//!
//! Ported from the project's own Java `CytoPlot` (same smoothing, thresholds and grid sizes), with one change:
//! the Java version averaged the WHOLE outline, so a rectangle with one edge through the middle of a population
//! still scored clean (its three other edges in empty space diluted it; measured 0.08). Here the densest quarter
//! of the outline is averaged, so one bad edge is enough to warn. And a valley with a flat bottom (an empty gap)
//! is placed in the middle of the gap rather than at its first bin.

use crate::density::Range;
use sf_gating::{Gate, GateKind};

const BINS: usize = 256;
const GRID: usize = 128;

fn gauss_kernel(r: usize) -> Vec<f64> {
    let sig = (r as f64).max(1.0);
    let k: Vec<f64> = (-(r as i64)..=r as i64).map(|i| (-((i * i) as f64) / (2.0 * sig * sig)).exp()).collect();
    let s: f64 = k.iter().sum();
    k.into_iter().map(|v| v / s).collect()
}

fn blur1d(a: &[f64], r: usize) -> Vec<f64> {
    let k = gauss_kernel(r);
    let n = a.len() as i64;
    (0..n)
        .map(|i| (-(r as i64)..=r as i64).map(|j| a[(i + j).clamp(0, n - 1) as usize] * k[(j + r as i64) as usize]).sum())
        .collect()
}

fn blur2d(a: &[f64], w: usize, h: usize, r: usize) -> Vec<f64> {
    let k = gauss_kernel(r);
    let ri = r as i64;
    let mut tmp = vec![0.0; a.len()];
    for y in 0..h {
        for x in 0..w {
            tmp[y * w + x] = (-ri..=ri).map(|j| a[y * w + (x as i64 + j).clamp(0, w as i64 - 1) as usize] * k[(j + ri) as usize]).sum();
        }
    }
    let mut out = vec![0.0; a.len()];
    for y in 0..h {
        for x in 0..w {
            out[y * w + x] = (-ri..=ri).map(|j| tmp[(y as i64 + j).clamp(0, h as i64 - 1) as usize * w + x] * k[(j + ri) as usize]).sum();
        }
    }
    out
}

/// Valleys of the values' distribution over `[lo, hi]` (display space), lowest first.
pub fn valleys(values: impl Iterator<Item = f64>, lo: f64, hi: f64) -> Vec<f64> {
    if !(hi > lo) {
        return vec![];
    }
    let mut h = vec![0.0; BINS];
    for v in values {
        // NaN casts to bin 0 and a value just below `lo` truncates into it too: neither is a value of the first bin
        if !v.is_finite() {
            continue;
        }
        let b = ((v - lo) / (hi - lo) * (BINS - 1) as f64).floor() as i64;
        if (0..BINS as i64).contains(&b) {
            h[b as usize] += 1.0;
        }
    }
    let s = blur1d(&h, 6);
    let max = s.iter().cloned().fold(0.0, f64::max);
    if max <= 0.0 {
        return vec![];
    }
    let peaks: Vec<usize> = (1..BINS - 1).filter(|&i| s[i] > s[i - 1] && s[i] >= s[i + 1] && s[i] > max * 0.05).collect();
    peaks
        .windows(2)
        .filter_map(|p| {
            let (a, b) = (p[0], p[1]);
            let vi = (a..=b).min_by(|&x, &y| s[x].total_cmp(&s[y])).unwrap();
            let flank = s[a].min(s[b]);
            // a flat bottom (an empty gap between two populations): its middle, not its first bin
            let floor: Vec<usize> = (a..=b).filter(|&i| s[i] <= s[vi] + 0.02 * (flank - s[vi])).collect();
            let mid = floor.iter().sum::<usize>() as f64 / floor.len() as f64;
            (s[vi] < flank * 0.85).then(|| lo + mid / (BINS - 1) as f64 * (hi - lo))
        })
        .collect()
}

/// The nearest valley within `tol` (data units of that axis), else `v` itself.
pub fn snap(v: f64, valleys: &[f64], tol: f64) -> f64 {
    valleys.iter().copied().filter(|x| (x - v).abs() <= tol).min_by(|a, b| (a - v).abs().total_cmp(&(b - v).abs())).unwrap_or(v)
}

/// A smoothed 128 x 128 density of the plot over its view range.
#[derive(Debug, Clone)]
pub struct DensityGrid {
    cells: Vec<f64>,
    max: f64,
    range: Range,
}

impl DensityGrid {
    pub fn new(points: &[(f64, f64)], range: Range) -> DensityGrid {
        let mut g = vec![0.0; GRID * GRID];
        for &(x, y) in points {
            if let Some(i) = Self::cell(range, x, y) {
                g[i] += 1.0;
            }
        }
        let cells = blur2d(&g, GRID, GRID, 2);
        let max = cells.iter().cloned().fold(0.0, f64::max);
        DensityGrid { cells, max, range }
    }

    fn cell(r: Range, x: f64, y: f64) -> Option<usize> {
        // a point with no finite position is in no cell (NaN would otherwise cast to cell 0, a false crowd there)
        if !(x.is_finite() && y.is_finite()) {
            return None;
        }
        let cx = ((x - r.x0) / (r.x1 - r.x0) * (GRID - 1) as f64).floor() as i64;
        let cy = ((y - r.y0) / (r.y1 - r.y0) * (GRID - 1) as f64).floor() as i64;
        ((0..GRID as i64).contains(&cx) && (0..GRID as i64).contains(&cy)).then(|| cy as usize * GRID + cx as usize)
    }

    /// Density along the densest quarter of a gate's outline as a fraction of the densest cell (0..1); `None` for
    /// gates with no 2-D outline (interval, quadrant, event list) or when the outline is out of view.
    pub fn boundary_ratio(&self, g: &Gate) -> Option<f64> {
        if self.max <= 0.0 {
            return None;
        }
        let pts = outline(g, 64)?;
        // a gate smaller than two grid cells across has no outline the grid can see: no verdict rather than a false one
        let span = |f: fn(&(f64, f64)) -> f64, lo: f64, hi: f64| {
            let v: Vec<f64> = pts.iter().map(f).collect();
            (v.iter().cloned().fold(f64::NEG_INFINITY, f64::max) - v.iter().cloned().fold(f64::INFINITY, f64::min)) / (hi - lo) * (GRID - 1) as f64
        };
        let r = self.range;
        if span(|p| p.0, r.x0, r.x1) < 2.0 || span(|p| p.1, r.y0, r.y1) < 2.0 {
            return None;
        }
        let mut vals: Vec<f64> = pts.iter().filter_map(|&(x, y)| Self::cell(self.range, x, y).map(|i| self.cells[i])).collect();
        if vals.is_empty() {
            return None;
        }
        vals.sort_by(|a, b| b.total_cmp(a));
        let top = &vals[..(vals.len() / 4).max(1)];
        Some(top.iter().sum::<f64>() / top.len() as f64 / self.max)
    }
}

/// Points along a gate's outline, in its own (display) coordinates.
pub fn outline(g: &Gate, per: usize) -> Option<Vec<(f64, f64)>> {
    let mn = |v: &[f64]| v.iter().cloned().fold(f64::INFINITY, f64::min);
    let mx = |v: &[f64]| v.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    match g.kind {
        GateKind::Rectangle => {
            let (x0, x1, y0, y1) = (mn(&g.xs), mx(&g.xs), mn(&g.ys), mx(&g.ys));
            let mut out = Vec::with_capacity(per * 4);
            for k in 0..per {
                let t = k as f64 / per as f64;
                out.push((x0 + t * (x1 - x0), y0));
                out.push((x1, y0 + t * (y1 - y0)));
                out.push((x1 - t * (x1 - x0), y1));
                out.push((x0, y1 - t * (y1 - y0)));
            }
            Some(out)
        }
        GateKind::Ellipse => {
            let (cx, cy) = ((mn(&g.xs) + mx(&g.xs)) / 2.0, (mn(&g.ys) + mx(&g.ys)) / 2.0);
            let (rx, ry) = ((mx(&g.xs) - mn(&g.xs)) / 2.0, (mx(&g.ys) - mn(&g.ys)) / 2.0);
            let (c, s) = (g.angle.cos(), g.angle.sin());
            Some(
                (0..per * 4)
                    .map(|k| {
                        let a = std::f64::consts::TAU * k as f64 / (per * 4) as f64;
                        let (lx, ly) = (rx * a.cos(), ry * a.sin());
                        (cx + lx * c - ly * s, cy + lx * s + ly * c)
                    })
                    .collect(),
            )
        }
        GateKind::Polygon => {
            let m = g.xs.len();
            Some(
                (0..m)
                    .flat_map(|e| {
                        let j = (e + 1) % m;
                        (0..per).map(move |k| {
                            let t = k as f64 / per as f64;
                            (g.xs[e] + t * (g.xs[j] - g.xs[e]), g.ys[e] + t * (g.ys[j] - g.ys[e]))
                        })
                    })
                    .collect(),
            )
        }
        _ => None,
    }
}

/// Green below 0.15 (clean), yellow below 0.40, red above (the outline cuts through a crowd).
pub fn confidence_colour(ratio: f64) -> [u8; 3] {
    if ratio < 0.15 {
        [0x2E, 0xCC, 0x71]
    } else if ratio < 0.40 {
        [0xF1, 0xC4, 0x0F]
    } else {
        [0xE7, 0x4C, 0x3C]
    }
}

pub fn confidence_words(ratio: f64) -> &'static str {
    if ratio < 0.15 {
        "clean: the outline runs through sparse space"
    } else if ratio < 0.40 {
        "fair: the outline grazes populated space"
    } else {
        "uncertain: the outline cuts through a dense population; small moves change the count a lot"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sf_core::rng::Rng;

    /// A standard normal draw (Box-Muller).
    trait Normal {
        fn normal(&mut self) -> f64;
    }
    impl Normal for Rng {
        fn normal(&mut self) -> f64 {
            let (u, v) = (self.next_f64().max(1e-12), self.next_f64());
            (-2.0 * u.ln()).sqrt() * (std::f64::consts::TAU * v).cos()
        }
    }

    /// Two normal populations centred at 2 and 7 (sd 0.6).
    fn two_peaks() -> Vec<f64> {
        let mut r = Rng::new(4);
        (0..20_000).map(|i| (if i % 2 == 0 { 2.0 } else { 7.0 }) + 0.6 * r.normal()).collect()
    }

    #[test]
    fn the_valley_between_two_populations_is_found_and_snapped_to() {
        let v = valleys(two_peaks().into_iter(), 0.0, 10.0);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!((v[0] - 4.5).abs() < 0.3, "midway between the peaks: {v:?}");
        assert_eq!(snap(4.2, &v, 0.5), v[0]);
        assert_eq!(snap(3.0, &v, 0.5), 3.0, "too far: unchanged");
        // one population has no valley
        let mut r = Rng::new(5);
        assert!(valleys((0..10_000).map(|_| 5.0 + r.normal()), 0.0, 10.0).is_empty());
    }

    #[test]
    fn values_with_no_finite_position_make_no_peak_and_no_crowd() {
        // one population at 7, and as many NaN / just-below-range values: they must not make a peak at the bottom
        let mut r = Rng::new(8);
        let mut v: Vec<f64> = (0..10_000).map(|_| 7.0 + 0.6 * r.normal()).collect();
        v.extend((0..10_000).map(|i| if i % 2 == 0 { f64::NAN } else { -0.05 }));
        assert!(valleys(v.into_iter(), 0.0, 10.0).is_empty(), "a single real population has no valley");
        // a gate around the bottom-left corner is clean although NaN points would cast to that cell
        let mut pts: Vec<(f64, f64)> = (0..10_000).map(|_| (7.0 + r.normal(), 7.0 + r.normal())).collect();
        pts.extend((0..10_000).map(|_| (f64::NAN, f64::NAN)));
        let grid = DensityGrid::new(&pts, Range { x0: 0.0, x1: 10.0, y0: 0.0, y1: 10.0 });
        let corner = Gate::rectangle("x", "y", 0.0, 2.0, 0.0, 2.0).unwrap();
        assert!(grid.boundary_ratio(&corner).unwrap() < 0.05, "{:?}", grid.boundary_ratio(&corner));
    }

    #[test]
    fn an_outline_in_empty_space_is_clean_and_one_through_a_crowd_is_not() {
        let mut r = Rng::new(6);
        let pts: Vec<(f64, f64)> = (0..20_000).map(|_| (5.0 + r.normal(), 5.0 + r.normal())).collect();
        let grid = DensityGrid::new(&pts, Range { x0: 0.0, x1: 10.0, y0: 0.0, y1: 10.0 });
        let around = Gate::rectangle("x", "y", 1.0, 9.0, 1.0, 9.0).unwrap();
        let through = Gate::rectangle("x", "y", 5.0, 9.0, 1.0, 9.0).unwrap();
        let (a, t) = (grid.boundary_ratio(&around).unwrap(), grid.boundary_ratio(&through).unwrap());
        assert!(a < 0.15, "around the population: {a}");
        assert!(t > 0.15 && t > 5.0 * a, "through its middle: {t}");
        assert_eq!(confidence_colour(a), [0x2E, 0xCC, 0x71]);
        assert!(grid.boundary_ratio(&Gate::interval("x", 1.0, 2.0).unwrap()).is_none());
        let speck = Gate::rectangle("x", "y", 5.0, 5.05, 5.0, 5.05).unwrap();
        assert!(grid.boundary_ratio(&speck).is_none(), "a gate inside one grid cell gets no verdict");
        let ell = Gate::ellipse("x", "y", 5.0, 5.0, 4.0, 4.0, 0.3).unwrap();
        assert!(grid.boundary_ratio(&ell).unwrap() < 0.15);
        let poly = Gate::polygon("x", "y", &[(1.0, 1.0), (9.0, 1.0), (5.0, 9.0)]).unwrap();
        assert!(grid.boundary_ratio(&poly).is_some());
    }
}
