//! flowMeans (Aghaeepour, Nikolic, Hoos and Brinkman, Cytometry A 2011;79A:6-13), written from the paper:
//!
//! 1. an upper limit for the number of populations is counted from the data: the peaks of every marker's density;
//! 2. k-means with that many centres;
//! 3. the two closest clusters are merged again and again; the distance is the smaller of the two Mahalanobis
//!    distances (each cluster's own covariance), so clusters of one long or bent population come together first;
//! 4. the distance at each merge stays small while pieces of one population are joined and rises once separate
//!    populations are joined; the number of populations is where two straight lines fit that curve best.

use crate::{kmeans, linalg, shape};

#[derive(Debug, Clone, PartialEq)]
pub struct FlowMeans {
    pub labels: Vec<usize>,
    pub k: usize,
    /// Number of k-means clusters before merging.
    pub start: usize,
    /// Distance of each merge, first merge first.
    pub merged_at: Vec<f64>,
}

/// Peaks counted over all markers (at least 2 centres, at most `limit`).
pub fn upper_limit(x: &[f64], n: usize, d: usize, limit: usize) -> usize {
    let step = n.div_ceil(20_000);
    let peaks: usize = (0..d).map(|j| shape::shape(&(0..n).step_by(step).map(|i| x[i * d + j]).collect::<Vec<_>>(), 1.0, 0.005, 0.02).map_or(1, |s| s.peaks.len())).sum();
    peaks.clamp(2, limit.max(2))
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

    fn inverse(&self, floor: &[f64]) -> Option<Vec<f64>> {
        let d = self.mean.len();
        let mut c: Vec<f64> = self.cross.iter().map(|v| v / self.n.max(2.0)).collect();
        for j in 0..d {
            c[j * d + j] += floor[j];
        }
        linalg::invert(&c, d).ok()
    }
}

/// The merge after which the curve of merge distances turns upwards (0 ..= len): two straight lines, least squares.
/// One or two points always lie on a line, so near the ends several turns fit equally well; among those within
/// `SAME_FIT` of the curve's whole spread of the best, the turn is where the distance grows by the largest factor. (Set on
/// sorted cells of known type, seven donors: 36 of 42 mixtures of two to four types counted right, 17 without it.)
fn turn(d: &[f64]) -> usize {
    const SAME_FIT: f64 = 0.03;
    let n = d.len();
    if n < 4 {
        // too short for two lines: stop before the largest jump
        return (1..n).max_by(|&a, &b| (d[a] - d[a - 1]).total_cmp(&(d[b] - d[b - 1]))).unwrap_or(0);
    }
    let sse = |from: usize, to: usize| {
        let m = (to - from) as f64;
        let (mx, my) = ((from + to - 1) as f64 / 2.0, d[from..to].iter().sum::<f64>() / m);
        let (mut xx, mut xy, mut yy) = (0.0, 0.0, 0.0);
        for (i, v) in d.iter().enumerate().take(to).skip(from) {
            let (a, b) = (i as f64 - mx, v - my);
            xx += a * a;
            xy += a * b;
            yy += b * b;
        }
        if xx > 0.0 { (yy - xy * xy / xx).max(0.0) } else { 0.0 }
    };
    let fit: Vec<f64> = (1..n).map(|a| sse(0, a) + sse(a, n)).collect();
    let mean = d.iter().sum::<f64>() / n as f64;
    let limit = fit.iter().copied().fold(f64::INFINITY, f64::min) + SAME_FIT * d.iter().map(|v| (v - mean).powi(2)).sum::<f64>();
    (1..n).filter(|&a| fit[a - 1] <= limit).max_by(|&a, &b| (d[a] / d[a - 1].max(1e-12)).total_cmp(&(d[b] / d[b - 1].max(1e-12)))).unwrap_or(0)
}

/// Cluster the `n x d` row-major `x`. `start`: k-means centres (`None` = counted from the peaks); `k`: stop at this
/// many populations (`None` = found from the merge distances).
pub fn flowmeans(x: &[f64], n: usize, d: usize, start: Option<usize>, k: Option<usize>, seed: u64) -> Result<FlowMeans, String> {
    let start = start.unwrap_or_else(|| upper_limit(x, n, d, 60)).max(k.unwrap_or(1)).min(n);
    let km = kmeans::kmeans(x, n, d, start, 5, 100, seed)?;
    let mut groups: Vec<Option<Group>> = (0..start).map(|_| Some(Group { n: 0.0, mean: vec![0.0; d], cross: vec![0.0; d * d] })).collect();
    for (i, &l) in km.labels.iter().enumerate() {
        let g = groups[l].as_mut().expect("every group is there");
        g.n += 1.0;
        for j in 0..d {
            g.mean[j] += x[i * d + j];
        }
    }
    for g in groups.iter_mut().flatten() {
        g.mean.iter_mut().for_each(|m| *m /= g.n.max(1.0));
    }
    for (i, &l) in km.labels.iter().enumerate() {
        let g = groups[l].as_mut().expect("every group is there");
        for a in 0..d {
            for b in 0..d {
                g.cross[a * d + b] += (x[i * d + a] - g.mean[a]) * (x[i * d + b] - g.mean[b]);
            }
        }
    }
    // a tiny share of the overall variance keeps flat clusters invertible
    let floor: Vec<f64> = (0..d)
        .map(|j| {
            let m = (0..n).map(|i| x[i * d + j]).sum::<f64>() / n as f64;
            1e-6 * (0..n).map(|i| (x[i * d + j] - m).powi(2)).sum::<f64>() / n as f64 + 1e-12
        })
        .collect();
    groups.iter_mut().for_each(|g| {
        if g.as_ref().is_some_and(|g| g.n == 0.0) {
            *g = None
        }
    });
    let mut inv: Vec<Option<Vec<f64>>> = groups.iter().map(|g| g.as_ref().and_then(|g| g.inverse(&floor))).collect();
    let (mut merged_at, mut merges) = (Vec::new(), Vec::new());
    loop {
        crate::cancel::here();
        let live: Vec<usize> = (0..start).filter(|&i| groups[i].is_some()).collect();
        if live.len() < 2 {
            break;
        }
        let mut best = (f64::INFINITY, 0, 0);
        for (p, &a) in live.iter().enumerate() {
            for &b in &live[p + 1..] {
                let (ga, gb) = (groups[a].as_ref().expect("live"), groups[b].as_ref().expect("live"));
                let way: Vec<f64> = ga.mean.iter().zip(&gb.mean).map(|(u, v)| u - v).collect();
                let by = |m: &Option<Vec<f64>>| m.as_ref().map_or(f64::INFINITY, |m| (0..d).map(|i| way[i] * (0..d).map(|j| m[i * d + j] * way[j]).sum::<f64>()).sum::<f64>().max(0.0).sqrt());
                let dist = by(&inv[a]).min(by(&inv[b]));
                if dist < best.0 || !best.0.is_finite() && best.1 == best.2 {
                    best = (dist, a, b);
                }
            }
        }
        let (dist, a, b) = best;
        let j = groups[a].as_ref().expect("live").join(groups[b].as_ref().expect("live"));
        inv[a] = j.inverse(&floor);
        groups[a] = Some(j);
        groups[b] = None;
        merged_at.push(dist);
        merges.push((a, b));
    }
    let total = merges.len();
    let apply = match k {
        Some(k) => (total + 1).saturating_sub(k.max(1)),
        None => turn(&merged_at),
    };
    let mut to: Vec<usize> = (0..start).collect();
    for &(a, b) in merges.iter().take(apply) {
        to.iter_mut().filter(|t| **t == b).for_each(|t| *t = a);
    }
    // numbered by size, largest first
    let mut size = vec![0usize; start];
    km.labels.iter().for_each(|&l| size[to[l]] += 1);
    let mut order: Vec<usize> = (0..start).filter(|&i| size[i] > 0).collect();
    order.sort_by(|&a, &b| size[b].cmp(&size[a]).then(a.cmp(&b)));
    let mut name = vec![0usize; start];
    order.iter().enumerate().for_each(|(i, &g)| name[g] = i);
    Ok(FlowMeans { labels: km.labels.iter().map(|&l| name[to[l]]).collect(), k: order.len(), start, merged_at })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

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
        assert!(flowmeans(&x, 6000, 2, None, None, 1).unwrap().start >= 2);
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
