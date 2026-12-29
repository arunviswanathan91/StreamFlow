//! flowMeans (Aghaeepour, Nikolic, Hoos and Brinkman, Cytometry A 2011;79A:6-13), with the mathematics of the authors'
//! own program (Bioconductor flowMeans 1.75.0), written anew here:
//!
//! 1. uniform noise of +-0.05 is added to every value, so that no covariance is singular, and every marker is brought to
//!    the range 0 to 1;
//! 2. the modes of every marker are counted ([`modes`]) and their sum, at least 3, is the upper limit for the number of
//!    populations;
//! 3. k-means with that many centres, the best of 10 starts;
//! 4. the two closest clusters are merged again and again. The distance of X from Y is the mean squared Mahalanobis
//!    distance of X's events from Y's centre under X's own covariance, (mx - my)' S^-1 (mx - my) + d (n - 1) / n, and
//!    the smaller of the two directions counts;
//! 5. two straight lines are fitted to the distances of the merges ([`turn`]); merging stops at the best break.
//!
//! Its settings are the program's defaults but one: `OrthagonalResiduals` is off, as it is in the program's own
//! `changepointDetection`. On, it divides a line's error by the size of its intercept, and on 41 mixtures of sorted blood
//! cells of 2 to 4 types the program then counted 1 right; off, 37 (2026-12-29).
//!
//! Where the program and the paper differ (absolute residuals where the paper has squares, curvature where it has the
//! gradient, markers where it has eigenvectors), the program is followed, because its numbers can be checked:
//! `tests/flowmeans_reference.rs`. What cannot be the same: the random numbers, and k-means itself (Lloyd here, Hartigan
//! and Wong in R), so the starting clusters are not R's; from the same starting clusters the merges are.

use crate::{distrib, kmeans, linalg, rng::Rng, stats};

#[derive(Debug, Clone, PartialEq)]
pub struct FlowMeans {
    pub labels: Vec<usize>,
    pub k: usize,
    /// Number of k-means clusters before merging.
    pub start: usize,
    /// Distance of each merge, first merge first.
    pub merged_at: Vec<f64>,
}

/// The modes of one marker by feature significance (Duong, Cowling, Koch and Wand, Comput Stat Data Anal 2008;52:4225):
/// the stretches of a Gaussian kernel density, on 401 points, whose second derivative is negative and differs from zero
/// at 5 % after Holm's correction. Bandwidth: Scott's rule, 1.06 min(SD, IQR / 1.34) n^(-1/5). The variance of the second derivative is
/// 3 f / (8 sqrt(pi) n h^5).
pub fn modes(v: &[f64]) -> usize {
    const GRID: usize = 401;
    let n = v.len();
    if n < 2 {
        return 0;
    }
    let mut s = v.to_vec();
    s.sort_by(f64::total_cmp);
    let mean = v.iter().sum::<f64>() / n as f64;
    let sd = (v.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (n - 1) as f64).sqrt();
    let iqr = stats::percentile_sorted(&s, 75.0) - stats::percentile_sorted(&s, 25.0);
    let h = 1.06 * sd.min(iqr / 1.34) * (n as f64).powf(-0.2);
    if !(h > 0.0 && h.is_finite()) {
        return 0;
    }
    let (lo, hi) = (s[0] - 3.7 * h, s[n - 1] + 3.7 * h);
    let step = (hi - lo) / (GRID - 1) as f64;
    // each event is shared between the two grid points around it
    let mut count = vec![0.0; GRID];
    for x in v {
        let at = (x - lo) / step;
        let i = (at as usize).min(GRID - 2);
        count[i] += 1.0 - (at - i as f64);
        count[i + 1] += at - i as f64;
    }
    let kernel = |reach: f64, f: &dyn Fn(f64) -> f64| -> Vec<f64> { (0..=((reach * h / step) as usize).min(GRID)).map(|l| f(l as f64 * step / h)).collect() };
    let phi = |u: f64| (-0.5 * u * u).exp() / (std::f64::consts::TAU).sqrt();
    let sum = |k: &[f64], i: usize| (i.saturating_sub(k.len() - 1)..(i + k.len()).min(GRID)).map(|j| count[j] * k[i.abs_diff(j)]).sum::<f64>();
    let (k0, k2) = (kernel(4.0, &phi), kernel(6.0, &|u| (u * u - 1.0) * phi(u)));
    let n = n as f64;
    // (p, falls away on both sides) at every point that has a density
    let p: Vec<Option<(f64, bool)>> = (0..GRID)
        .map(|i| {
            let f = sum(&k0, i) / (n * h);
            let f2 = sum(&k2, i) / (n * h.powi(3));
            let var = 3.0 * f / (8.0 * std::f64::consts::PI.sqrt() * n * h.powi(5));
            (var > 0.0).then(|| (distrib::chi2_sf(f2 * f2 / var, 1.0), f2 < 0.0))
        })
        .collect();
    let mut order: Vec<usize> = (0..GRID).filter(|&i| p[i].is_some()).collect();
    order.sort_by(|&a, &b| p[a].unwrap().0.total_cmp(&p[b].unwrap().0));
    let mut on = [false; GRID];
    for (r, &i) in order.iter().enumerate() {
        let (p, falls) = p[i].unwrap();
        on[i] = falls && p <= 0.05 / (order.len() - r) as f64;
    }
    (1..GRID).filter(|&i| on[i] && !on[i - 1]).count()
}

struct Group {
    n: f64,
    mean: Vec<f64>,
    /// Sum of outer products about the mean.
    cross: Vec<f64>,
}

impl Group {
    fn join(&self, o: &Group) -> Group {
        let (d, n) = (self.mean.len(), self.n + o.n);
        let mean: Vec<f64> = (0..d).map(|j| (self.n * self.mean[j] + o.n * o.mean[j]) / n).collect();
        let mut cross = vec![0.0; d * d];
        for a in 0..d {
            for b in 0..d {
                cross[a * d + b] = self.cross[a * d + b] + o.cross[a * d + b] + self.n * o.n / n * (self.mean[a] - o.mean[a]) * (self.mean[b] - o.mean[b]);
            }
        }
        Group { n, mean, cross }
    }

    fn inverse(&self) -> Option<Vec<f64>> {
        if self.n < 2.0 {
            return None;
        }
        let c: Vec<f64> = self.cross.iter().map(|v| v / (self.n - 1.0)).collect();
        linalg::invert(&c, self.mean.len()).ok()
    }

    /// How far this cluster is from `o`, on its own covariance (`inv`).
    fn from(&self, inv: &Option<Vec<f64>>, o: &Group) -> f64 {
        let d = self.mean.len();
        if self.n == 1.0 && d > 1 {
            // one event has no covariance: the program's own stand-in
            let mean = |v: &[f64]| v.iter().sum::<f64>() / d as f64;
            let (m, to) = (mean(&self.mean), mean(&o.mean));
            let sd = (self.mean.iter().map(|v| (v - m).powi(2)).sum::<f64>() / (d - 1) as f64).sqrt();
            return (d as f64 * (m - to)).powi(2) / sd;
        }
        let Some(inv) = inv else { return f64::INFINITY };
        let way: Vec<f64> = self.mean.iter().zip(&o.mean).map(|(u, v)| u - v).collect();
        (0..d).map(|i| way[i] * (0..d).map(|j| inv[i * d + j] * way[j]).sum::<f64>()).sum::<f64>() + d as f64 * (self.n - 1.0) / self.n
    }
}

/// How many merges to make, from the distance of every merge: a straight line is fitted to the first i distances and one
/// to the rest, and the i with the smallest sum of absolute residuals is taken. The last distance counts twice, because
/// the program notes it once more when a single cluster is left. i runs from 2 to two before the end.
pub fn turn(merged_at: &[f64]) -> usize {
    let mut d = merged_at.to_vec();
    d.extend(merged_at.last());
    let n = d.len();
    let error = |from: usize, to: usize| {
        let m = (to - from) as f64;
        let (mx, my) = ((from + 1 + to) as f64 / 2.0, d[from..to].iter().sum::<f64>() / m);
        let at = |i: usize| (i + 1) as f64 - mx;
        let xx: f64 = (from..to).map(|i| at(i).powi(2)).sum();
        let slope = if xx > 0.0 { (from..to).map(|i| at(i) * (d[i] - my)).sum::<f64>() / xx } else { 0.0 };
        (from..to).map(|i| (d[i] - my - slope * at(i)).abs()).sum::<f64>()
    };
    if n < 4 {
        return n.saturating_sub(1).min(2);
    }
    let mut best = (f64::INFINITY, 1);
    for i in 2..=n - 2 {
        let e = error(0, i) + error(i, n);
        if e < best.0 {
            best = (e, i);
        }
    }
    best.1
}

/// Steps 4 and 5: merge the `start` clusters of `labels` (0 ..= start - 1), down to `k` or to where [`turn`] says.
pub fn merge(x: &[f64], n: usize, d: usize, labels: &[usize], start: usize, k: Option<usize>) -> Result<FlowMeans, String> {
    if x.len() != n * d || labels.len() != n || labels.iter().any(|&l| l >= start) {
        return Err(format!("flowMeans: {} values and {} labels do not fit {n} events of {d} markers in {start} clusters", x.len(), labels.len()));
    }
    let mut groups: Vec<Option<Group>> = (0..start).map(|_| Some(Group { n: 0.0, mean: vec![0.0; d], cross: vec![0.0; d * d] })).collect();
    for (i, &l) in labels.iter().enumerate() {
        let g = groups[l].as_mut().expect("every group is there");
        g.n += 1.0;
        for j in 0..d {
            g.mean[j] += x[i * d + j];
        }
    }
    for g in groups.iter_mut().flatten() {
        g.mean.iter_mut().for_each(|m| *m /= g.n.max(1.0));
    }
    for (i, &l) in labels.iter().enumerate() {
        let g = groups[l].as_mut().expect("every group is there");
        for a in 0..d {
            for b in 0..d {
                g.cross[a * d + b] += (x[i * d + a] - g.mean[a]) * (x[i * d + b] - g.mean[b]);
            }
        }
    }
    groups.iter_mut().for_each(|g| {
        if g.as_ref().is_some_and(|g| g.n == 0.0) {
            *g = None
        }
    });
    let mut inv: Vec<Option<Vec<f64>>> = groups.iter().map(|g| g.as_ref().and_then(Group::inverse)).collect();
    let between = |groups: &[Option<Group>], inv: &[Option<Vec<f64>>], a: usize, b: usize| {
        let (ga, gb) = (groups[a].as_ref().expect("live"), groups[b].as_ref().expect("live"));
        ga.from(&inv[a], gb).min(gb.from(&inv[b], ga))
    };
    let mut live: Vec<usize> = (0..start).filter(|&i| groups[i].is_some()).collect();
    let mut dist = vec![f64::INFINITY; start * start];
    for (p, &a) in live.iter().enumerate() {
        for &b in &live[p + 1..] {
            dist[a * start + b] = between(&groups, &inv, a, b);
        }
    }
    let (mut merged_at, mut merges) = (Vec::new(), Vec::new());
    while live.len() > 1 {
        crate::cancel::here();
        let mut best = (f64::INFINITY, live[0], live[1]);
        for (p, &a) in live.iter().enumerate() {
            for &b in &live[p + 1..] {
                if dist[a * start + b] < best.0 {
                    best = (dist[a * start + b], a, b);
                }
            }
        }
        let (at, a, b) = best;
        let j = groups[a].as_ref().expect("live").join(groups[b].as_ref().expect("live"));
        inv[a] = j.inverse();
        groups[a] = Some(j);
        groups[b] = None;
        live.retain(|&l| l != b);
        for &o in live.iter().filter(|&&o| o != a) {
            dist[a.min(o) * start + a.max(o)] = between(&groups, &inv, a, o);
        }
        merged_at.push(at);
        merges.push((a, b));
    }
    let apply = match k {
        Some(k) => (merges.len() + 1).saturating_sub(k.max(1)),
        None => turn(&merged_at),
    };
    let mut to: Vec<usize> = (0..start).collect();
    for &(a, b) in merges.iter().take(apply) {
        to.iter_mut().filter(|t| **t == b).for_each(|t| *t = a);
    }
    // numbered by size, largest first
    let mut size = vec![0usize; start];
    labels.iter().for_each(|&l| size[to[l]] += 1);
    let mut order: Vec<usize> = (0..start).filter(|&i| size[i] > 0).collect();
    order.sort_by(|&a, &b| size[b].cmp(&size[a]).then(a.cmp(&b)));
    let mut name = vec![0usize; start];
    order.iter().enumerate().for_each(|(i, &g)| name[g] = i);
    Ok(FlowMeans { labels: labels.iter().map(|&l| name[to[l]]).collect(), k: order.len(), start, merged_at })
}

/// Cluster the `n x d` row-major `x`. `start`: k-means centres (`None` = the modes counted); `k`: stop at this many
/// populations (`None` = found from the merge distances).
pub fn flowmeans(x: &[f64], n: usize, d: usize, start: Option<usize>, k: Option<usize>, seed: u64) -> Result<FlowMeans, String> {
    if d == 0 || n == 0 || x.len() != n * d {
        return Err(format!("flowMeans: {} values are not {n} events of {d} markers", x.len()));
    }
    let mut r = Rng::new(seed);
    let mut x: Vec<f64> = x.iter().map(|v| v + 0.1 * r.next_f64() - 0.05).collect();
    for j in 0..d {
        let (lo, hi) = (0..n).map(|i| x[i * d + j]).fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), v| (a.min(v), b.max(v)));
        for i in 0..n {
            x[i * d + j] = if hi > lo { (x[i * d + j] - lo) / (hi - lo) } else { 0.0 };
        }
    }
    let mut start = start.unwrap_or_else(|| (0..d).map(|j| modes(&(0..n).map(|i| x[i * d + j]).collect::<Vec<_>>())).sum::<usize>().max(3));
    if let Some(k) = k.filter(|&k| start < k) {
        start = k + 10;
    }
    let start = start.min(n);
    let km = kmeans::kmeans(&x, n, d, start, 10, 50, seed)?;
    merge(&x, n, d, &km.labels, start, k)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_populations_stay_whole_and_their_number_is_found() {
        let mut r = Rng::new(3);
        let mut z = move || (-2.0 * (1.0 - r.next_f64()).ln()).sqrt() * (std::f64::consts::TAU * r.next_f64()).cos();
        // three groups, one of them long and tilted: k-means with k = 3 cuts it
        let (mut x, mut truth) = (Vec::new(), Vec::new());
        for i in 0..6000 {
            let g = i % 3;
            let (a, b) = (z(), z());
            x.extend(match g {
                0 => [6.0 * a, 6.0 * a + 0.5 * b],
                1 => [12.0 + 0.6 * a, -9.0 + 0.6 * b],
                _ => [-12.0 + 0.6 * a, 9.0 + 0.6 * b],
            });
            truth.push(g);
        }
        let f = flowmeans(&x, 6000, 2, Some(12), None, 1).unwrap();
        assert_eq!(f.k, 3, "{:?}", f.merged_at);
        let right = (0..3).map(|g| (0..3).map(|l| (0..6000).filter(|&i| truth[i] == g && f.labels[i] == l).count()).max().unwrap()).sum::<usize>();
        assert!(right > 5900, "{right}");
        assert_eq!(flowmeans(&x, 6000, 2, Some(12), Some(5), 1).unwrap().k, 5);
        assert_eq!(f, flowmeans(&x, 6000, 2, Some(12), None, 1).unwrap());
        assert!(flowmeans(&x, 6000, 2, None, None, 1).unwrap().start >= 3);
    }

    #[test]
    fn two_to_five_populations_are_counted() {
        assert_eq!(turn(&[1.0, 1.0, 1.0, 1.01, 100.0]), 4);
        // merge distances of two sorted cell types, B and CD4 T
        assert_eq!(turn(&[2.5, 3.3, 4.3, 5.1, 17.1]), 4);
        let mut r = Rng::new(5);
        let mut z = move || (-2.0 * (1.0 - r.next_f64()).ln()).sqrt() * (std::f64::consts::TAU * r.next_f64()).cos();
        for groups in 2..=5usize {
            let x: Vec<f64> = (0..4000).flat_map(|i| {
                let turn = std::f64::consts::TAU * (i % groups) as f64 / groups as f64;
                [12.0 * turn.cos() + z(), 12.0 * turn.sin() + z()]
            }).collect();
            for start in [8, 12] {
                let f = flowmeans(&x, 4000, 2, Some(start), None, 1).unwrap();
                assert_eq!(f.k, groups, "{groups} groups from {start} centres: {:?}", f.merged_at);
            }
        }
    }
}
