//! Fitting a curly quad's curliness from the data.
//!
//! FlowJo's curly quad bends its upper and right arms as `p2 = a * sqrt(p1) + b` because photon-counting error makes
//! the negative population spread in proportion to the square root of the other detector's signal (FlowJo
//! documentation, "Curly Quad"; the Poisson-spread model is the one of Roederer, Cytometry 2001;45:194). FlowJo sets
//! the bend by hand; here a starting value is fitted from the events, and can be changed afterwards.
//!
//! For the upper arm: the events above the centre are cut into slices of y. In each slice the x-negative events
//! (left of the current arm) give a median `m` and a lower-side spread `s = m - P16` (the lower side is never
//! touched by the positive population). At the centre's own level (the events below and left of the centre) the
//! user's split sits `z = (cx - m0) / s0` spreads above the negatives; the arm keeps that distance as the spread
//! grows: `split(y) = m(y) + z s(y)`. The curliness `kx` is the least-squares slope of `split(y) - cx` on
//! `sqrt(y) - sqrt(cy)` through the origin, at least 0, refined three times (the negatives depend on the arm). The
//! right arm is the same with the axes swapped. Too few events for a slice (30) leave it out; too few slices leave
//! the arm straight (0), which is said.

use crate::gate::curly_sides;

#[derive(Debug, Clone, PartialEq)]
pub struct CurlyFit {
    /// Curliness of the upper arm and of the right arm (raw data units per unit of sqrt(signal)).
    pub kx: f64,
    pub ky: f64,
    /// Slices each fit used.
    pub slices_x: usize,
    pub slices_y: usize,
}

const SLICES: usize = 6;
const MIN_PER_SLICE: usize = 30;

/// `x`, `y`: raw values of the parent's events. `(cx, cy)`: the centre in raw units.
pub fn fit_curliness(x: &[f64], y: &[f64], cx: f64, cy: f64) -> CurlyFit {
    let (kx, slices_x) = fit_arm(x, y, cx, cy, true);
    let (ky, slices_y) = fit_arm(y, x, cy, cx, false);
    CurlyFit { kx, ky, slices_x, slices_y }
}

fn pct(sorted: &[f64], p: f64) -> f64 {
    let h = (sorted.len() - 1) as f64 * p;
    let (lo, f) = (h.floor() as usize, h - h.floor());
    if lo + 1 < sorted.len() {
        sorted[lo] + f * (sorted[lo + 1] - sorted[lo])
    } else {
        sorted[lo]
    }
}

/// Fit the arm that splits `a` (the axis the arm divides) as `b` (the other axis) grows above `cb`.
/// `upper`: the arm is the upper one (a = x, b = y); otherwise the right one (a = y, b = x).
fn fit_arm(a: &[f64], b: &[f64], ca: f64, cb: f64, upper: bool) -> (f64, usize) {
    let finite: Vec<(f64, f64)> = a.iter().zip(b).map(|(&a, &b)| (a, b)).filter(|(a, b)| a.is_finite() && b.is_finite()).collect();
    // the reference: negatives at the centre's own level
    let mut base: Vec<f64> = finite.iter().filter(|(a, b)| *b <= cb && *a < ca).map(|p| p.0).collect();
    if base.len() < MIN_PER_SLICE {
        return (0.0, 0);
    }
    base.sort_by(|p, q| p.partial_cmp(q).unwrap());
    let (m0, s0) = (pct(&base, 0.5), pct(&base, 0.5) - pct(&base, 0.16));
    if !(s0 > 0.0) {
        return (0.0, 0);
    }
    let z = (ca - m0) / s0;
    let mut above: Vec<(f64, f64)> = finite.into_iter().filter(|p| p.1 > cb).collect();
    if above.len() < MIN_PER_SLICE {
        return (0.0, 0);
    }
    above.sort_by(|p, q| p.1.partial_cmp(&q.1).unwrap());
    let sq = |v: f64| v.max(0.0).sqrt();
    let mut k = 0.0;
    let mut used = 0;
    for _ in 0..3 {
        let (mut num, mut den, mut n) = (0.0, 0.0, 0);
        for s in 0..SLICES {
            let slice = &above[s * above.len() / SLICES..(s + 1) * above.len() / SLICES];
            // negatives: left of (below) the current arm
            let mut neg: Vec<f64> = slice
                .iter()
                .filter(|&&(a, b)| {
                    let (x, y) = if upper { (a, b) } else { (b, a) };
                    let (xp, yp) = if upper { curly_sides(x, y, ca, cb, k, 0.0) } else { curly_sides(x, y, cb, ca, 0.0, k) };
                    if upper {
                        !xp
                    } else {
                        !yp
                    }
                })
                .map(|p| p.0)
                .collect();
            if neg.len() < MIN_PER_SLICE {
                continue;
            }
            neg.sort_by(|p, q| p.partial_cmp(q).unwrap());
            let (m, sp) = (pct(&neg, 0.5), pct(&neg, 0.5) - pct(&neg, 0.16));
            let bmid = slice[slice.len() / 2].1;
            let u = sq(bmid) - sq(cb);
            if !(u > 0.0) {
                continue;
            }
            let d = m + z * sp - ca;
            num += d * u;
            den += u * u;
            n += 1;
        }
        if n < 2 || den <= 0.0 {
            return (0.0, n);
        }
        k = (num / den).max(0.0);
        used = n;
    }
    (k, used)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gate::{Gate, Quad};
    use sf_core::rng::Rng;
    use sf_core::scale::ScaleSpec;

    fn normal(rng: &mut Rng) -> f64 {
        let (u, v) = (rng.next_f64().max(1e-300), rng.next_f64());
        (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
    }

    /// x-negative cells whose x spreads with sqrt(y) (photon counting of the y dye spilling into x), and y-negative
    /// cells whose y spreads with sqrt(x): the straight quadrant calls many of the bright negatives double positive.
    fn spread_data(seed: u64) -> (Vec<f64>, Vec<f64>, Vec<u8>) {
        let mut rng = Rng::new(seed);
        let (mut x, mut y, mut truth) = (vec![], vec![], vec![]);
        for i in 0..60_000 {
            let k = i % 3;
            let (tx, ty) = match k {
                0 => (0.0, 0.0),
                1 => (0.0, 10f64.powf(2.5 + 2.2 * rng.next_f64())), // x- y+ (Q2), y from 300 to 50k
                _ => (10f64.powf(2.5 + 2.2 * rng.next_f64()), 0.0), // x+ y- (Q4)
            };
            // detector noise: 80 at baseline, variance growing with the other channel's signal
            let sx = (80.0f64.powi(2) + 6.0 * ty + 0.0004 * tx * tx).sqrt();
            let sy = (80.0f64.powi(2) + 6.0 * tx + 0.0004 * ty * ty).sqrt();
            x.push(tx + sx * normal(&mut rng));
            y.push(ty + sy * normal(&mut rng));
            truth.push(k as u8);
        }
        (x, y, truth)
    }

    #[test]
    fn a_fitted_curly_quad_keeps_the_spread_negatives_out_of_the_double_positives() {
        let (x, y, truth) = spread_data(11);
        let (cx, cy) = (250.0, 250.0); // ~3 baseline SDs above the negatives
        let fit = fit_curliness(&x, &y, cx, cy);
        assert!(fit.slices_x >= 4 && fit.slices_y >= 4, "{fit:?}");
        // the noise model is symmetric, so both arms bend about equally
        assert!(fit.kx > 3.0 && fit.ky > 3.0, "{fit:?}");
        assert!((fit.kx / fit.ky - 1.0).abs() < 0.35, "{fit:?}");
        let q1 = |kx: f64, ky: f64| -> (usize, usize) {
            let g = Gate::curly_quad("X", "Y", Quad::Q1, cx, cy, kx, ky, ScaleSpec::Identity, ScaleSpec::Identity).unwrap();
            let wrong = (0..x.len()).filter(|&i| truth[i] != 0 && g.contains(x[i], y[i])).count();
            (wrong, (0..x.len()).filter(|&i| truth[i] != 0).count())
        };
        let (straight, total) = q1(0.0, 0.0);
        let (curly, _) = q1(fit.kx, fit.ky);
        // no event is double positive in truth: the straight quad calls some of them so, the curly one far fewer
        assert!(straight as f64 > 0.04 * total as f64, "straight: {straight} of {total}");
        assert!((curly as f64) < 0.25 * straight as f64, "curly {curly} vs straight {straight} of {total}");
    }

    #[test]
    fn sides_partition_the_plane_and_straight_arms_below_and_left() {
        for &(x, y) in &[(0.0, 0.0), (300.0, 300.0), (260.0, 10_000.0), (10_000.0, 260.0), (-50.0, 1e5), (1e5, -50.0), (250.0, 250.0)] {
            let n = [Quad::Q1, Quad::Q2, Quad::Q3, Quad::Q4]
                .iter()
                .filter(|&&q| Gate::curly_quad("X", "Y", q, 250.0, 250.0, 5.0, 5.0, ScaleSpec::Identity, ScaleSpec::Identity).unwrap().contains(x, y))
                .count();
            assert_eq!(n, 1, "({x},{y}) in exactly one quadrant");
        }
        // below the centre the x split is straight at cx; above it it moves right with sqrt(y)
        assert_eq!(curly_sides(251.0, 100.0, 250.0, 250.0, 5.0, 0.0), (true, false));
        // at y = 10000: split = 250 + 5 (100 - 15.81) = 670.9
        assert_eq!(curly_sides(600.0, 10_000.0, 250.0, 250.0, 5.0, 0.0).0, false);
        assert_eq!(curly_sides(700.0, 10_000.0, 250.0, 250.0, 5.0, 0.0).0, true);
        // curliness 0 is the straight quadrant
        assert_eq!(curly_sides(250.0, 250.0, 250.0, 250.0, 0.0, 0.0), (true, true));
        assert!(Gate::curly_quad("X", "Y", Quad::Q1, 1.0, 1.0, -1.0, 0.0, ScaleSpec::Identity, ScaleSpec::Identity).is_err());
    }

    #[test]
    fn mask_on_logicle_axes_agrees_with_raw_membership() {
        let (x, y, _) = spread_data(5);
        let lg = ScaleSpec::Logicle { t: 262_144.0, w: 0.5, m: 4.5, a: 0.0 };
        let t = lg.build().unwrap();
        let g = Gate::curly_quad("X", "Y", Quad::Q2, t.forward(250.0), t.forward(250.0), 4.0, 6.0, lg.clone(), lg).unwrap();
        let data: Vec<f32> = x.iter().zip(&y).flat_map(|(a, b)| [*a as f32, *b as f32]).collect();
        let ch = vec!["X".to_string(), "Y".to_string()];
        let view = crate::EventView::new(&data, 2, &ch).unwrap();
        let m = g.mask(&view).unwrap();
        let (rcx, rcy) = (t.inverse(t.forward(250.0)), t.inverse(t.forward(250.0)));
        let mut differ = 0;
        for i in 0..x.len() {
            let want = matches!(curly_sides(data[2 * i] as f64, data[2 * i + 1] as f64, rcx, rcy, 4.0, 6.0), (false, true));
            if m.get(i) != want {
                differ += 1;
            }
        }
        assert_eq!(differ, 0);
        // drawing: the upper arm starts at the centre and moves right as it rises
        let (up, right) = g.curly_arms(1.0, 1.0, 20).unwrap();
        assert!((up[0].0 - t.forward(250.0)).abs() < 1e-9 && (right[0].1 - t.forward(250.0)).abs() < 1e-9);
        assert!(up[19].0 > up[0].0 && right[19].1 > right[0].1);
    }
}
