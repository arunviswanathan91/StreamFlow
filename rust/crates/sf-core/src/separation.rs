//! How far apart groups of cells are, and whether a group is really more than one.
//!
//! * [`apart`]: the distance between two groups' centres divided by the sum of their spreads along the line that
//!   joins them. It is the stain index idea in any number of markers, using the width of both groups: 1 means the
//!   groups' spreads just touch.
//! * [`dip`]: Hartigan's dip (Hartigan and Hartigan, Annals of Statistics 1985): the largest distance between the
//!   values' distribution and the nearest distribution with a single peak. Its p-value is found by drawing as many
//!   values from a uniform distribution, the hardest single-peaked case, as the paper recommends.

use crate::rng::Rng;
use crate::stats;

/// A group: `rows` index the `n x d` row-major values.
pub struct Apart {
    /// `k x k`, row-major; the diagonal is NaN.
    pub index: Vec<f64>,
    /// Each group's nearest neighbour (the lowest index in its row).
    pub nearest: Vec<Option<usize>>,
}

/// Pairwise separation of the groups `labels` (`None` = in no group), on the columns of `x` (`n x d`).
pub fn apart(x: &[f64], d: usize, labels: &[Option<usize>], k: usize) -> Result<Apart, String> {
    if d == 0 || x.len() != labels.len() * d {
        return Err(format!("{} values are not {} events x {d} markers", x.len(), labels.len()));
    }
    let mut rows: Vec<Vec<usize>> = vec![Vec::new(); k];
    for (i, l) in labels.iter().enumerate() {
        if let Some(l) = l {
            rows.get_mut(*l).ok_or("a label is above the number of groups")?.push(i);
        }
    }
    let centre: Vec<Vec<f64>> = rows.iter().map(|r| (0..d).map(|j| stats::median(&r.iter().map(|&i| x[i * d + j]).collect::<Vec<_>>())).collect()).collect();
    let mut index = vec![f64::NAN; k * k];
    for a in 0..k {
        for b in a + 1..k {
            if rows[a].len() < 2 || rows[b].len() < 2 {
                continue;
            }
            let way: Vec<f64> = (0..d).map(|j| centre[b][j] - centre[a][j]).collect();
            let far = way.iter().map(|w| w * w).sum::<f64>().sqrt();
            let spread = |g: usize| {
                let along: Vec<f64> = rows[g].iter().map(|&i| (0..d).map(|j| (x[i * d + j] - centre[g][j]) * way[j]).sum::<f64>() / far).collect();
                stats::rsd(&along)
            };
            let v = if far > 0.0 { far / (spread(a) + spread(b)) } else { 0.0 };
            (index[a * k + b], index[b * k + a]) = (v, v);
        }
    }
    let nearest = (0..k).map(|a| (0..k).filter(|&b| index[a * k + b].is_finite()).min_by(|&b, &c| index[a * k + b].total_cmp(&index[a * k + c]))).collect();
    Ok(Apart { index, nearest })
}

/// Hartigan's dip of sorted values, in 0 ..= 0.25.
///
/// The distribution function is held between the greatest convex curve below it (left of the mode) and the least
/// concave curve above it (right of the mode); the interval that may hold the mode shrinks until the two curves are
/// nowhere further apart inside it than the worst misfit outside.
fn dip_sorted(x: &[f64]) -> f64 {
    let n = x.len();
    if n < 4 || x[0] == x[n - 1] {
        return (1.0 / (2.0 * n.max(1) as f64)).min(0.25);
    }
    // in units of one event throughout; divided by 2n at the end
    let (mut lo, mut hi) = (0usize, n - 1);
    let mut dip = 1.0f64;
    // corner indices of the convex minorant over lo..=hi (with points at height i), and the concave majorant
    let hull = |lo: usize, hi: usize, convex: bool| {
        let mut h: Vec<usize> = Vec::new();
        for i in lo..=hi {
            while h.len() >= 2 {
                let (a, b) = (h[h.len() - 2], h[h.len() - 1]);
                // height gained per unit of x, compared without dividing
                let (l, r) = ((b - a) as f64 * (x[i] - x[b]), (i - b) as f64 * (x[b] - x[a]));
                if (convex && l >= r) || (!convex && l <= r) {
                    h.pop();
                } else {
                    break;
                }
            }
            h.push(i);
        }
        h
    };
    let line = |a: usize, b: usize, at: f64| if x[b] > x[a] { a as f64 + (b - a) as f64 * (at - x[a]) / (x[b] - x[a]) } else { b as f64 };
    loop {
        let (g, l) = (hull(lo, hi, true), hull(lo, hi, false));
        // the largest gap between the two curves, and the corners beside it
        let (mut far, mut new) = (0.0f64, (lo, hi));
        for w in g.windows(2) {
            for &c in l.iter().filter(|&&c| c >= w[0] && c <= w[1]) {
                let gap = c as f64 - line(w[0], w[1], x[c]) + 1.0;
                if gap > far {
                    far = gap;
                    new = (w[0], c);
                }
            }
        }
        for w in l.windows(2) {
            for &c in g.iter().filter(|&&c| c >= w[0] && c <= w[1]) {
                let gap = line(w[0], w[1], x[c]) - c as f64 + 1.0;
                if gap > far {
                    far = gap;
                    new = (c, w[1]);
                }
            }
        }
        if far <= dip || new.0 > new.1 {
            break;
        }
        // misfit of the parts outside the new interval
        for w in g.windows(2).filter(|w| w[1] <= new.0) {
            for i in w[0]..=w[1] {
                dip = dip.max(i as f64 - line(w[0], w[1], x[i]) + 1.0);
            }
        }
        for w in l.windows(2).filter(|w| w[0] >= new.1) {
            for i in w[0]..=w[1] {
                dip = dip.max(line(w[0], w[1], x[i]) - i as f64 + 1.0);
            }
        }
        if new == (lo, hi) {
            dip = dip.max(far.min(dip.max(1.0)));
            break;
        }
        (lo, hi) = new;
    }
    dip / (2.0 * n as f64)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Dip {
    pub dip: f64,
    /// Chance of a dip this large when there is one peak.
    pub p: f64,
    /// Values used.
    pub n: usize,
}

/// Dips of `runs` uniform draws of `n` values, sorted: the distribution of the dip under a single peak.
pub fn dip_null(n: usize, runs: usize, seed: u64) -> Vec<f64> {
    let mut r = Rng::new(seed);
    let mut v: Vec<f64> = (0..runs)
        .map(|_| {
            let mut u: Vec<f64> = (0..n).map(|_| r.next_f64()).collect();
            u.sort_by(f64::total_cmp);
            dip_sorted(&u)
        })
        .collect();
    v.sort_by(f64::total_cmp);
    v
}

/// The dip of `v` against `null` ([`dip_null`] for the same number of values).
pub fn dip(v: &[f64], null: &[f64]) -> Dip {
    let mut s: Vec<f64> = v.iter().copied().filter(|x| x.is_finite()).collect();
    s.sort_by(f64::total_cmp);
    let d = dip_sorted(&s);
    if s.len() < 4 {
        return Dip { dip: d, p: 1.0, n: s.len() }; // too few values to show two peaks
    }
    let above = null.len() - null.partition_point(|&q| q < d);
    Dip { dip: d, p: (above + 1) as f64 / (null.len() + 1) as f64, n: s.len() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn normal(r: &mut Rng) -> f64 {
        (-2.0 * (1.0 - r.next_f64()).ln()).sqrt() * (std::f64::consts::TAU * r.next_f64()).cos()
    }

    #[test]
    fn separation_is_the_distance_in_spreads_and_finds_the_neighbour() {
        let mut r = Rng::new(2);
        let (mut x, mut l) = (Vec::new(), Vec::new());
        for (g, c) in [[0.0, 0.0], [6.0, 8.0], [3.0, 0.0]].iter().enumerate() {
            for _ in 0..4000 {
                x.extend([c[0] + normal(&mut r), c[1] + normal(&mut r)]);
                l.push(Some(g));
            }
        }
        let a = apart(&x, 2, &l, 3).unwrap();
        assert!((a.index[1] - 5.0).abs() < 0.2, "{}", a.index[1]); // 10 apart, spreads 1 + 1
        assert!((a.index[2] - 1.5).abs() < 0.1, "{}", a.index[2]);
        assert_eq!(a.nearest[0], Some(2));
        assert!(apart(&x, 3, &l, 3).is_err());
    }

    #[test]
    fn the_dip_matches_cases_that_can_be_worked_out() {
        // evenly spaced values lie on a line: the smallest dip there is, 1/(2n)
        let even: Vec<f64> = (0..100).map(|i| i as f64).collect();
        assert!((dip_sorted(&even) - 0.005).abs() < 1e-9, "{}", dip_sorted(&even));
        // two points of equal weight, far apart: the dip tends to 1/4
        let mut two: Vec<f64> = (0..500).map(|i| i as f64 * 1e-6).chain((0..500).map(|i| 1000.0 + i as f64 * 1e-6)).collect();
        two.sort_by(f64::total_cmp);
        assert!((dip_sorted(&two) - 0.25).abs() < 0.005, "{}", dip_sorted(&two));
        // the quality ratings of 63 statistics departments analysed by Hartigan and Hartigan: dip 0.059524, p about 0.087
        let faculty: Vec<f64> = [
            30, 33, 35, 36, 37, 37, 39, 39, 39, 39, 39, 40, 40, 40, 40, 41, 42, 43, 43, 43, 44, 44, 45, 45, 46, 46, 47, 47, 48, 48, 48, 49, 50, 50, 51, 52, 52, 53, 53, 53, 53, 53, 54, 54, 57, 57, 59, 60, 60, 60, 61, 61, 61, 61, 62, 62, 62,
            62, 63, 66, 70, 72, 72,
        ]
        .map(f64::from)
        .to_vec();
        let d = dip(&faculty, &dip_null(63, 4000, 3));
        assert!((d.dip - 0.059524).abs() < 1e-6 && (d.p - 0.087).abs() < 0.02, "{d:?}");
    }

    #[test]
    fn two_peaks_are_called_and_one_is_not() {
        let mut r = Rng::new(8);
        let null = dip_null(500, 500, 1);
        let one: Vec<f64> = (0..500).map(|_| normal(&mut r)).collect();
        let two: Vec<f64> = (0..500).map(|i| normal(&mut r) + if i % 2 == 0 { 4.0 } else { 0.0 }).collect();
        assert!(dip(&one, &null).p > 0.2, "{:?}", dip(&one, &null));
        assert!(dip(&two, &null).p < 0.01, "{:?}", dip(&two, &null));
    }

    #[test]
    fn no_values_show_no_second_peak() {
        let null = dip_null(63, 500, 3);
        for v in [vec![], vec![f64::NAN; 9], vec![1.0], vec![1.0, 2.0]] {
            let d = dip(&v, &null);
            assert!(d.dip <= 0.25 && d.p == 1.0, "{v:?} {d:?}");
        }
    }
}
