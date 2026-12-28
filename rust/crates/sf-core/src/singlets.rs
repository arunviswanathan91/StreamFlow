//! Single cells, multiplets and debris from the area and height of a scatter (or light-loss, or DNA) pulse.
//!
//! Single cells form a dense ridge: height rises in proportion to area. Two cells passing together add up their area
//! but not their height, so multiplets fall below the ridge (Wersto et al., Cytometry 2001). Debris is the dense
//! group far smaller than the cells. The ridge is the straight line that the most cells lie on, settled by a robust fit
//! (Theil 1950, Sen 1968) through the densest height at each area; its width is read above the ridge, where no multiplet falls. The result is a set of gate
//! corners, so it can be drawn and moved like any gate.

use crate::cyclegates::{one_sided_sd, peak_of};
use crate::{shape, stats};

#[derive(Debug, Clone, PartialEq)]
pub struct SingletGate {
    /// Area below this is debris (`None`: no debris group stands apart).
    pub debris_below: Option<f64>,
    /// Area range the gate covers.
    pub area: (f64, f64),
    /// The ridge: height = `intercept` + `slope` x area.
    pub slope: f64,
    pub intercept: f64,
    /// Spread of the height around the ridge, as a share of the ridge's height.
    pub spread: f64,
    /// Half-width of the gate in spreads.
    pub width: f64,
    /// Whether the events below the ridge form a group of their own. If not, they are the skirt of the single cells
    /// as much as multiplets.
    pub apart: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Singlet,
    Multiplet,
    Debris,
    /// Above the ridge or beyond its ends.
    Other,
}

impl SingletGate {
    pub fn ridge(&self, area: f64) -> f64 {
        self.intercept + self.slope * area
    }

    fn band(&self, area: f64) -> (f64, f64) {
        let h = self.ridge(area);
        let w = self.width * self.spread * h.abs();
        (h - w, h + w)
    }

    /// Corners (area, height) of the single-cell gate.
    pub fn singlets(&self) -> Vec<(f64, f64)> {
        let ((a, b), lo, hi) = (self.area, self.band(self.area.0), self.band(self.area.1));
        vec![(a, lo.0), (a, lo.1), (b, hi.1), (b, hi.0)]
    }

    /// Corners of the multiplet gate: under the ridge, down to no height.
    pub fn multiplets(&self) -> Vec<(f64, f64)> {
        let (a, b) = self.area;
        vec![(a, 0.0), (a, self.band(a).0), (b, self.band(b).0), (b, 0.0)]
    }

    pub fn kind(&self, area: f64, height: f64) -> Kind {
        if self.debris_below.is_some_and(|d| area < d) {
            return Kind::Debris;
        }
        if !(area >= self.area.0 && area < self.area.1) {
            return Kind::Other;
        }
        let (lo, hi) = self.band(area);
        if height < lo {
            Kind::Multiplet
        } else if height <= hi {
            Kind::Singlet
        } else {
            Kind::Other
        }
    }
}

/// Find the single-cell ridge. `width`: half-width of the gate in spreads (3 keeps nearly every single cell; smaller
/// is stricter). Values at the top of the range should be left out by the caller.
pub fn find(area: &[f64], height: &[f64], width: f64) -> Result<SingletGate, String> {
    if area.len() != height.len() {
        return Err("area and height differ in number".into());
    }
    if !(width > 0.0) {
        return Err("the gate width must be above zero".into());
    }
    let ev: Vec<(f64, f64)> = area.iter().copied().zip(height.iter().copied()).filter(|(a, h)| a.is_finite() && h.is_finite() && *a > 0.0 && *h > 0.0).collect();
    if ev.len() < 200 {
        return Err(format!("{} events are too few to find the single-cell ridge (200 are needed)", ev.len()));
    }
    // Debris: a group of its own less than a third as high as the highest group that holds a tenth of the events. By the
    // height, not the area: two cells together keep the height of one, so on a DNA dye nothing stands more than twice as
    // high as the G0/G1 cells and these are never taken for debris.
    let step = ev.len().div_ceil(50_000);
    let tall: Vec<f64> = ev.iter().step_by(step).map(|e| e.1.ln()).collect();
    let sh = shape::shape(&tall, 1.0, 0.02, 0.25)?;
    let biggest = sh.peaks.iter().filter(|p| p.share >= 0.1).map(|p| p.at).fold(f64::NEG_INFINITY, f64::max);
    let mut cells = sh.peaks.iter().position(|p| p.share >= 0.1 && p.at > biggest - 3.0_f64.ln()).unwrap_or(0);
    // Cells that copied their DNA twice hold four times the DNA of G0/G1. Three groups that double twice in a row are
    // 2N, 4N and 8N: the lowest is G0/G1, not debris. The doubling is read on the area, which follows the DNA; the
    // height rises more slowly (steps of 1.7 were seen on real cells).
    let area_at = |i: usize| peak_of(&ev.iter().filter(|e| (e.1.ln() - sh.peaks[i].at).abs() < 0.05).map(|e| e.0).collect::<Vec<f64>>());
    let doubles = |i: usize| matches!((area_at(i), area_at(i + 1)), (Some(a), Some(b)) if (1.7..=2.25).contains(&(b / a)));
    while cells > 0 && cells + 1 < sh.peaks.len() && doubles(cells - 1) && doubles(cells) {
        cells -= 1;
    }
    let debris_below = (cells > 0).then(|| {
        // the same border on the area axis: halfway between the two groups
        let cut = sh.valleys[cells - 1].at.exp();
        let of = |low: bool| ev.iter().filter(|e| (e.1 < cut) == low).map(|e| e.0).collect::<Vec<f64>>();
        (stats::percentile(&of(true), 98.0) * stats::percentile(&of(false), 1.0)).sqrt()
    });
    let cells: Vec<(f64, f64)> = ev.iter().copied().filter(|e| debris_below.is_none_or(|d| e.0 >= d)).collect();
    let areas: Vec<f64> = cells.iter().map(|e| e.0).collect();
    let start = debris_below.unwrap_or(stats::percentile(&areas, 0.1));
    let end = stats::percentile(&areas, 99.9);
    // the densest height in each twentieth of the cells
    let mut by_area = cells.clone();
    by_area.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut spots: Vec<(f64, f64)> = Vec::new();
    for part in by_area.chunks(by_area.len().div_ceil(20)) {
        let (a, h): (Vec<f64>, Vec<f64>) = part.iter().copied().unzip();
        if let Some(p) = peak_of(&h) {
            spots.push((stats::median(&a), p));
        }
    }
    // every pair of those points gives a line; the ridge is the one most cells lie on. A middle slope would be tilted
    // when many cells are multiplets, while the parallel band these form holds the most cells only when they outnumber
    // the single cells.
    let some: Vec<(f64, f64)> = cells.iter().copied().step_by(cells.len().div_ceil(5_000)).collect();
    let mut best = (0, 0.0, 0.0);
    let mut rises = false;
    for i in 0..spots.len() {
        for j in i + 1..spots.len() {
            if spots[j].0 > spots[i].0 {
                rises = true;
                let slope = (spots[j].1 - spots[i].1) / (spots[j].0 - spots[i].0);
                let at = spots[i].1 - slope * spots[i].0;
                let on = some.iter().filter(|e| (e.1 / (at + slope * e.0) - 1.0).abs() < 0.04).count();
                if slope > 0.0 && on > best.0 {
                    best = (on, slope, at);
                }
            }
        }
    }
    if !rises {
        return Err("all events have the same area".into());
    }
    // and settled on the points beside it (Theil-Sen)
    let near: Vec<(f64, f64)> = spots.iter().copied().filter(|s| (s.1 / (best.2 + best.1 * s.0) - 1.0).abs() < 0.08).collect();
    let mut slopes: Vec<f64> = Vec::new();
    for i in 0..near.len() {
        for j in i + 1..near.len() {
            if near[j].0 > near[i].0 {
                slopes.push((near[j].1 - near[i].1) / (near[j].0 - near[i].0));
            }
        }
    }
    let slope = if slopes.is_empty() { best.1 } else { stats::median(&slopes) };
    let intercept = if near.is_empty() { best.2 } else { stats::median(&near.iter().map(|s| s.1 - slope * s.0).collect::<Vec<_>>()) };
    if !(slope > 0.0) {
        return Err("height does not rise with area, so these two channels show no single-cell ridge".into());
    }
    let off: Vec<f64> = cells.iter().map(|e| e.1 / (intercept + slope * e.0) - 1.0).filter(|x| x.is_finite()).collect();
    let centre = peak_of(&off).unwrap_or(0.0);
    // the spread of the cells beside the ridge; the multiplets below would widen it
    let wide = stats::mad(&off).max(1e-6);
    let beside: Vec<f64> = off.iter().map(|x| (x - centre).max(0.0)).filter(|x| *x > 0.0 && *x < 3.0 * wide).collect();
    let near = if beside.is_empty() { wide } else { (stats::median(&beside) / 0.6745).clamp(1e-6, wide) };
    let spread = one_sided_sd(&off, centre, false, near);
    let shift = 1.0 + centre;
    let g = SingletGate { debris_below, area: (start, end), slope: slope * shift, intercept: intercept * shift, spread, width, apart: false };
    if g.ridge(start) <= 0.0 {
        return Err("the ridge does not reach the smallest cells; gate the cells on forward and side scatter first".into());
    }
    let below: Vec<f64> = cells.iter().step_by(step).map(|e| e.1 / g.ridge(e.0) - 1.0).filter(|x| x.is_finite() && *x < 5.0 * spread).collect();
    let apart = below.len() >= 100 && shape::shape(&below, 1.0, 0.01, 0.1).is_ok_and(|s| s.valleys.iter().any(|v| v.at < -spread));
    Ok(SingletGate { apart, ..g })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    /// PI of a dividing culture: G0/G1 at one, S between, G2/M at two, and doublets of G0/G1 cells.
    #[test]
    fn on_a_dna_dye_the_g1_peak_is_not_debris() {
        let mut r = Rng::new(9);
        let mut z = move || (-2.0 * (1.0 - r.next_f64()).ln()).sqrt() * (std::f64::consts::TAU * r.next_f64()).cos();
        let (mut a, mut h, mut g1) = (vec![], vec![], vec![]);
        for i in 0..10_000 {
            let dna = if i % 20 < 9 { 1.0 } else if i % 20 < 12 { 1.0 + (i % 97) as f64 / 97.0 } else { 2.0 };
            let v = 50_000.0 * dna * (1.0 + 0.04 * z());
            let two = i % 20 >= 17;
            a.push(if two { 2.0 * v } else { v });
            h.push(0.85 * v * (1.0 + 0.03 * z()));
            g1.push(i % 20 < 9);
        }
        let g = find(&a, &h, 3.0).unwrap();
        assert_eq!(g.debris_below, None);
        let kept = (0..a.len()).filter(|&i| g1[i] && g.kind(a[i], h[i]) == Kind::Singlet).count();
        assert!(kept as f64 > 0.97 * g1.iter().filter(|x| **x).count() as f64, "{kept}");
    }

    /// Most cells stopped at 4N and some went on to 8N (seen in a real knock-down): the few G0/G1 cells left stand less
    /// than a third as high as the 8N cells and are still single cells.
    #[test]
    fn the_g1_cells_of_a_culture_with_8n_cells_are_not_debris() {
        let mut r = Rng::new(17);
        let mut z = move || (-2.0 * (1.0 - r.next_f64()).ln()).sqrt() * (std::f64::consts::TAU * r.next_f64()).cos();
        let (mut a, mut h, mut n) = (vec![], vec![], vec![]);
        for i in 0..10_000 {
            let dna = [2.0, 1.0, 2.0, 4.0, 2.0, 1.0, 2.0, 4.0, 2.0, 1.0 + 3.0 * (i % 101) as f64 / 101.0][i % 10];
            let v = 44_000.0 * dna * (1.0 + 0.05 * z());
            a.push(v);
            // the ridge does not start at zero, so 4N cells stand only 1.69 times as high as 2N cells
            h.push((14_000.0 + 0.72 * v) * (1.0 + 0.02 * z()));
            n.push(dna);
        }
        let g = find(&a, &h, 3.0).unwrap();
        assert_eq!(g.debris_below, None);
        let of = |d: f64| (0..a.len()).filter(|&i| n[i] == d).map(|i| (g.kind(a[i], h[i]) == Kind::Singlet) as usize as f64).collect::<Vec<_>>();
        assert!([1.0, 2.0, 4.0].iter().all(|&d| crate::stats::mean(&of(d)) > 0.95), "{g:?}");
    }

    /// A tube where two in five cells are doublets or clumps (seen on a real BrdU culture): the band stays on the
    /// single cells and the doublets of G0/G1 cells do not pass for G2/M.
    #[test]
    fn many_multiplets_do_not_widen_or_tilt_the_band() {
        let mut r = Rng::new(21);
        let mut z = move || (-2.0 * (1.0 - r.next_f64()).ln()).sqrt() * (std::f64::consts::TAU * r.next_f64()).cos();
        let (mut a, mut h, mut one) = (vec![], vec![], vec![]);
        for i in 0..9_000 {
            let dna = if i % 10 < 5 { 1.0 } else if i % 10 < 7 { 1.0 + (i % 89) as f64 / 89.0 } else { 2.0 };
            let v = 33_000.0 * dna * (1.0 + 0.045 * z());
            let n = [1.0, 1.0, 1.0, 2.0, 1.0 + 0.7 * (i % 53) as f64 / 9.0][i / 10 % 5];
            a.push(n * v);
            // the height bends over a little, as a detector's does
            h.push(30_000.0 * (v / 33_000.0).powf(0.92) * n.powf(0.25) * (1.0 + 0.02 * z()));
            one.push(n == 1.0);
        }
        let g = find(&a, &h, 3.0).unwrap();
        let part = |single: bool| {
            let of: Vec<usize> = (0..a.len()).filter(|&i| one[i] == single).collect();
            of.iter().filter(|&&i| g.kind(a[i], h[i]) == Kind::Singlet).count() as f64 / of.len() as f64
        };
        assert!(g.apart && g.spread < 0.05 && part(true) > 0.95 && part(false) < 0.1, "{g:?} {} {}", part(true), part(false));
    }

    /// Single cells whose height falls off smoothly to one side (seen on sorted B cells): nothing stands apart.
    #[test]
    fn a_smooth_shoulder_is_not_called_a_group_of_multiplets() {
        let mut r = Rng::new(33);
        let mut z = move || (-2.0 * (1.0 - r.next_f64()).ln()).sqrt() * (std::f64::consts::TAU * r.next_f64()).cos();
        let (a, h): (Vec<f64>, Vec<f64>) = (0..8_000).map(|_| { let a = 100_000.0 * (0.15 * z()).exp(); (a, 0.8 * a * (1.0 + 0.02 * z() - 0.05 * z().abs())) }).unzip();
        assert!(!find(&a, &h, 3.0).unwrap().apart);
    }

    #[test]
    fn known_doublets_and_debris_are_told_from_single_cells() {
        let mut r = Rng::new(4);
        let mut z = move || (-2.0 * (1.0 - r.next_f64()).ln()).sqrt() * (std::f64::consts::TAU * r.next_f64()).cos();
        let mut ev: Vec<(f64, f64, Kind)> = Vec::new();
        for i in 0..12_000 {
            let a = 100_000.0 * (0.2 * z()).exp();
            ev.push(match i % 12 {
                // a doublet: twice the area, the height of one cell
                0 => (2.0 * a, 0.8 * a * (1.0 + 0.04 * z()), Kind::Multiplet),
                1 | 2 => {
                    let d = 12_000.0 * (0.25 * z()).exp();
                    (d, 0.8 * d * (1.0 + 0.05 * z()), Kind::Debris)
                }
                _ => (a, 0.8 * a * (1.0 + 0.04 * z()), Kind::Singlet),
            });
        }
        let (a, h): (Vec<f64>, Vec<f64>) = ev.iter().map(|e| (e.0, e.1)).unzip();
        let g = find(&a, &h, 3.0).unwrap();
        assert!((g.slope / 0.8 - 1.0).abs() < 0.05 && (g.spread / 0.04 - 1.0).abs() < 0.2, "{g:?}");
        for k in [Kind::Singlet, Kind::Multiplet, Kind::Debris] {
            let (all, right) = (ev.iter().filter(|e| e.2 == k).count(), ev.iter().filter(|e| e.2 == k && g.kind(e.0, e.1) == k).count());
            assert!(right as f64 > 0.96 * all as f64, "{k:?}: {right} of {all}");
        }
        assert!(find(&a[..50], &h[..50], 3.0).is_err());
        let falling: Vec<f64> = a.iter().map(|x| 1.0e9 / x).collect();
        assert!(find(&a, &falling, 3.0).is_err());
    }
}
