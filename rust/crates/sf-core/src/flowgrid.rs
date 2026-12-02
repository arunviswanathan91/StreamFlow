//! FlowGrid: density-based clustering on a grid (Fang et al., "FlowGrid: a fast and scalable density-based
//! clustering algorithm for single-cell flow cytometry data"). Ported from the authors' `_FlowGrid.py`:
//!
//!   MIT License, Copyright (c) 2019 Xiunan Fang. Permission is hereby granted, free of charge, to any person
//!   obtaining a copy of this software ... to deal in the Software without restriction ... subject to the
//!   following conditions: The above copyright notice and this permission notice shall be included in all copies
//!   or substantial portions of the Software. THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND.
//!
//! Steps (as in the original):
//! 1. Each dimension is min-max scaled to `0 .. bin_n` and truncated: every event falls in one grid bin.
//! 2. A bin holding more than `min_den_b` events is examined: its neighbours are all bins within `eps` (Euclidean,
//!    in bin units, the bin itself included). If its count is at least the 85th percentile of its neighbours'
//!    counts, its collective density is the sum of their counts; it is a CORE bin when that is at least `min_den_c`.
//! 3. Breadth-first search from each core bin: every bin reached gets the cluster; only core bins spread further.
//! 4. An event takes its bin's cluster; events in bins no cluster reached are noise (`None`).
//!
//! The original takes bins off a Python `set`, so a non-core bin between two clusters can go either way there; here
//! the order is fixed (core bins in grid order), so the result repeats exactly. Grid methods need few dimensions: the
//! old engine clustered on the first 5 principal components ([`pca_project`]).
//!
//! `eps` is in bin units, so it must be at least 1 for two bins to connect. The old engine passed 0.5: no bin then has
//! a neighbour, every event was noise and the engine returned it all as one cluster. The original's default 1.5
//! joins bins that share a face or an edge.

use crate::linalg::sym_eig;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FlowGridParams {
    pub bin_n: usize,
    pub eps: f64,
    pub min_den_b: usize,
    pub min_den_c: usize,
}

impl Default for FlowGridParams {
    /// The original's defaults (`MinDenB=3, bin_n=14, eps=1.5, MinDenC=40`).
    fn default() -> Self {
        FlowGridParams { bin_n: 14, eps: 1.5, min_den_b: 3, min_den_c: 40 }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FlowGridResult {
    /// Cluster of every event, numbered from 0; `None` = noise.
    pub labels: Vec<Option<usize>>,
    pub n_clusters: usize,
    /// Occupied bins, and how many of them are core bins.
    pub n_bins: usize,
    pub n_core: usize,
}

/// Cluster `n x d` row-major data.
pub fn flowgrid(x: &[f64], n: usize, d: usize, p: &FlowGridParams) -> Result<FlowGridResult, String> {
    if x.len() != n * d || n == 0 || d == 0 {
        return Err("FlowGrid needs a non-empty n x d matrix".into());
    }
    if x.iter().any(|v| !v.is_finite()) {
        return Err("FlowGrid needs finite values".into());
    }
    if p.bin_n < 2 || p.bin_n > 127 {
        return Err("bin_n must be between 2 and 127".into());
    }
    if !(p.eps > 0.0) {
        return Err("eps must be positive".into());
    }
    // 1. grid coordinates: scikit-learn's MinMaxScaler(feature_range=(0, bin_n - 1e-7)) then truncation
    let top = p.bin_n as f64 - 1e-7;
    let mut coord = vec![0u8; n * d];
    for j in 0..d {
        let (lo, hi) = (0..n).map(|i| x[i * d + j]).fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), v| (a.min(v), b.max(v)));
        let range = if hi - lo == 0.0 { 1.0 } else { hi - lo };
        let scale = top / range;
        let min_ = -lo * scale;
        for i in 0..n {
            coord[i * d + j] = (x[i * d + j] * scale + min_).trunc().clamp(0.0, (p.bin_n - 1) as f64) as u8;
        }
    }
    // occupied bins in grid (lexicographic) order, each event's bin, and the counts
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| coord[a * d..(a + 1) * d].cmp(&coord[b * d..(b + 1) * d]));
    let mut bins: Vec<Vec<u8>> = Vec::new();
    let mut counts: Vec<usize> = Vec::new();
    let mut bin_of = vec![0usize; n];
    for &i in &order {
        let c = &coord[i * d..(i + 1) * d];
        if bins.last().map_or(true, |b| b.as_slice() != c) {
            bins.push(c.to_vec());
            counts.push(0);
        }
        *counts.last_mut().unwrap() += 1;
        bin_of[i] = bins.len() - 1;
    }
    let nb = bins.len();
    // 2. core bins
    let eps2 = p.eps * p.eps;
    let dist2 = |a: &[u8], b: &[u8]| a.iter().zip(b).map(|(u, v)| (*u as f64 - *v as f64).powi(2)).sum::<f64>();
    let mut neighbours: Vec<Option<Vec<usize>>> = vec![None; nb];
    let mut core = vec![false; nb];
    for k in 0..nb {
        if counts[k] <= p.min_den_b {
            continue;
        }
        let nn: Vec<usize> = (0..nb).filter(|&m| dist2(&bins[k], &bins[m]) <= eps2).collect();
        let nn_counts: Vec<f64> = nn.iter().map(|&m| counts[m] as f64).collect();
        if counts[k] as f64 >= crate::stats::percentile(&nn_counts, 85.0) {
            let collective: usize = nn.iter().map(|&m| counts[m]).sum();
            if collective >= p.min_den_c {
                core[k] = true;
                neighbours[k] = Some(nn);
            }
        }
    }
    // 3. breadth-first search from the core bins
    let mut bin_label: Vec<Option<usize>> = vec![None; nb];
    let mut n_clusters = 0usize;
    let mut stack: Vec<usize> = Vec::new();
    for start in (0..nb).rev().filter(|&k| core[k]) {
        if bin_label[start].is_some() {
            continue;
        }
        let id = n_clusters;
        n_clusters += 1;
        stack.push(start);
        while let Some(b) = stack.pop() {
            if bin_label[b].is_some() {
                continue;
            }
            bin_label[b] = Some(id);
            if let Some(nn) = &neighbours[b] {
                stack.extend(nn.iter().copied().filter(|&m| bin_label[m].is_none()));
            }
        }
    }
    let labels = bin_of.iter().map(|&b| bin_label[b]).collect();
    Ok(FlowGridResult { labels, n_clusters, n_bins: nb, n_core: core.iter().filter(|c| **c).count() })
}

/// The first `k` principal component scores of `n x d` data (centred; components from the covariance matrix).
/// The sign of each component follows scikit-learn's convention (largest |loading| positive), though a grid method
/// does not depend on it.
pub fn pca_project(x: &[f64], n: usize, d: usize, k: usize) -> Result<Vec<f64>, String> {
    if x.len() != n * d || n < 2 || d == 0 {
        return Err("PCA needs an n x d matrix with at least two rows".into());
    }
    let k = k.min(d);
    let mean: Vec<f64> = (0..d).map(|j| (0..n).map(|i| x[i * d + j]).sum::<f64>() / n as f64).collect();
    let mut cov = vec![0.0; d * d];
    for i in 0..n {
        let r = &x[i * d..(i + 1) * d];
        for a in 0..d {
            let ca = r[a] - mean[a];
            for b in a..d {
                cov[a * d + b] += ca * (r[b] - mean[b]);
            }
        }
    }
    for a in 0..d {
        for b in a..d {
            cov[a * d + b] /= (n - 1) as f64;
            cov[b * d + a] = cov[a * d + b];
        }
    }
    let (_, vecs) = sym_eig(&cov, d).map_err(|e| e.to_string())?;
    let mut comps: Vec<Vec<f64>> = (0..k).map(|c| (0..d).map(|j| vecs[j * d + c]).collect()).collect();
    for v in &mut comps {
        let big = v.iter().cloned().fold(0.0_f64, |a, b| if b.abs() > a.abs() { b } else { a });
        if big < 0.0 {
            v.iter_mut().for_each(|z| *z = -*z);
        }
    }
    let mut out = vec![0.0; n * k];
    for i in 0..n {
        for (c, v) in comps.iter().enumerate() {
            out[i * k + c] = (0..d).map(|j| (x[i * d + j] - mean[j]) * v[j]).sum();
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_separate_blobs_on_a_grid_are_two_clusters_and_sparse_bins_are_noise() {
        // two dense squares far apart in 2-D, and a few scattered events
        let mut x = Vec::new();
        for i in 0..400 {
            let (u, v) = ((i % 20) as f64 / 20.0, (i / 20) as f64 / 20.0);
            x.extend([1.0 + u, 1.0 + v]);
            x.extend([8.0 + u, 8.0 + v]);
        }
        x.extend([0.0, 10.0, 10.0, 0.0]);
        let n = x.len() / 2;
        let r = flowgrid(&x, n, 2, &FlowGridParams { bin_n: 10, ..Default::default() }).unwrap();
        assert_eq!(r.n_clusters, 2);
        assert_eq!(r.labels[n - 1], None, "a lone corner event is noise");
        assert_ne!(r.labels[0], r.labels[1], "the two squares are different clusters");
        assert!(r.labels[..800].iter().all(|l| l.is_some()));
    }

    #[test]
    fn eps_below_one_connects_nothing_which_is_why_the_old_engine_gave_one_cluster() {
        let mut x = Vec::new();
        for i in 0..4000 {
            x.extend([(i % 63) as f64 * 0.1, (i % 59) as f64 * 0.1]);
        }
        let r = flowgrid(&x, 4000, 2, &FlowGridParams { bin_n: 20, eps: 0.5, ..Default::default() }).unwrap();
        // every bin is only its own neighbour: its collective density is just its count
        assert!(r.labels.iter().all(|l| l.is_none()) || r.n_clusters == r.n_core, "no two bins join");
    }

    #[test]
    fn pca_scores_have_the_component_variances_in_decreasing_order() {
        let n = 500;
        let x: Vec<f64> = (0..n).flat_map(|i| {
            let t = i as f64 / n as f64;
            [10.0 * t, 3.0 * (t * 7.0).sin(), 0.1 * (t * 13.0).cos()]
        }).collect();
        let s = pca_project(&x, n, 3, 2).unwrap();
        let var = |c: usize| (0..n).map(|i| s[i * 2 + c].powi(2)).sum::<f64>() / (n - 1) as f64;
        assert!(var(0) > var(1) && var(1) > 0.0);
        assert!((0..n).map(|i| s[i * 2]).sum::<f64>().abs() < 1e-9, "centred");
    }
}
