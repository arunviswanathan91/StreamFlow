//! CyCadas (Bioinformatics 2024, doi:10.1093/bioinformatics/btae595): per-marker thresholds on cluster medians, a
//! phenotype tree of clusters, and differential abundance between conditions.
//!
//! The threshold, tree and differential-abundance logic is ported from CyCadas' own R code (R/fct_thresholds.R,
//! R/fct_tree.R, R/fct_da.R, R/fct_expression.R, R/fct_composition.R), which is MIT licensed:
//!
//! > MIT License
//! >
//! > Copyright (c) 2023 Luxembourg Institute of Health
//! >
//! > Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated
//! > documentation files (the "Software"), to deal in the Software without restriction, including without
//! > limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the
//! > Software, and to permit persons to whom the Software is furnished to do so, subject to the following
//! > conditions:
//! >
//! > The above copyright notice and this permission notice shall be included in all copies or substantial portions
//! > of the Software.
//! >
//! > THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED
//! > TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL
//! > THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF
//! > CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER
//! > DEALINGS IN THE SOFTWARE.
//!
//! The libraries CyCadas calls are NOT ported (they are LGPL/GPL); each is re-derived from its paper:
//! * Ckmeans.1d.dp (LGPL-3) -> [`kmeans_1d`]: optimal 1-D k-means by dynamic programming (Wang and Song, R Journal
//!   2011): `D[m][i] = min_j D[m-1][j-1] + ssq(x_j..x_i)` over the sorted values, with prefix sums for `ssq`.
//! * mclust (GPL) `Mclust(x, G = 2)` -> [`gmm_1d`]: a two-component univariate Gaussian mixture by EM (Dempster et
//!   al. 1977), the equal- and unequal-variance models both fitted and the one with the higher BIC kept, as
//!   Fraley and Raftery's model-based clustering does; seeded from the 1-D 2-means split.
//! * mousetrap (GPL) `bimodality_coefficient` -> [`bimodality_coefficient`]: Pfister et al. (Front. Psychol. 2013),
//!   `BC = (g1^2 + 1) / (g2 + 3 (n-1)^2 / ((n-2)(n-3)))` with the sample skewness g1 and excess kurtosis g2 corrected
//!   for sample size; the 0.555 cut-off for bimodality is theirs.
//! * cluster (GPL) `silhouette` -> [`silhouette_1d`]: Rousseeuw (1987).
//! * R's `pairwise.wilcox.test` -> `htest::mann_whitney_u` for every pair of conditions, Holm-adjusted within each
//!   phenotype as CyCadas does (`ptest::p_adjust`).

use crate::htest::mann_whitney_u;
use crate::ptest::{p_adjust, Adjust};

/// Bimodality cut-off (Pfister et al. 2013).
pub const BIMODALITY_CUTOFF: f64 = 0.555;

/// Scale each column of the `k x d` cluster medians to 0-1 between its 1st and 99th percentile, clipped
/// (CyCadas `normalize01`, R's type-7 quantiles).
pub fn normalize01(med: &[f64], k: usize, d: usize) -> Vec<f64> {
    let mut out = vec![0.0; k * d];
    let range = scale_range(med, k, d);
    for (j, &(lo, hi)) in range.iter().enumerate() {
        for c in 0..k {
            let v = if hi > lo { (med[c * d + j] - lo) / (hi - lo) } else { 0.0 };
            out[c * d + j] = v.clamp(0.0, 1.0);
        }
    }
    out
}

/// The 1st and 99th percentile of each column of the `k x d` medians: the values [`normalize01`] maps to 0 and 1.
pub fn scale_range(med: &[f64], k: usize, d: usize) -> Vec<(f64, f64)> {
    (0..d)
        .map(|j| {
            let mut col: Vec<f64> = (0..k).map(|c| med[c * d + j]).collect();
            col.sort_by(f64::total_cmp);
            (crate::stats::percentile(&col, 1.0), crate::stats::percentile(&col, 99.0))
        })
        .collect()
}

/// Optimal 1-D k-means (Wang and Song 2011): the cluster of every value and the k centres (ascending).
pub fn kmeans_1d(x: &[f64], k: usize) -> Result<(Vec<usize>, Vec<f64>), String> {
    let n = x.len();
    if k == 0 || n == 0 {
        return Err("1-D k-means needs values and k >= 1".into());
    }
    if x.iter().any(|v| !v.is_finite()) {
        return Err("1-D k-means: a value is not finite".into());
    }
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| x[a].total_cmp(&x[b]));
    let s: Vec<f64> = order.iter().map(|&i| x[i]).collect();
    let k = k.min(n);
    // prefix sums for the within-cluster sum of squares of s[j..=i]
    let mut p1 = vec![0.0; n + 1];
    let mut p2 = vec![0.0; n + 1];
    for i in 0..n {
        p1[i + 1] = p1[i] + s[i];
        p2[i + 1] = p2[i] + s[i] * s[i];
    }
    let ssq = |j: usize, i: usize| -> f64 {
        let m = (i - j + 1) as f64;
        let sum = p1[i + 1] - p1[j];
        ((p2[i + 1] - p2[j]) - sum * sum / m).max(0.0)
    };
    // d[m][i]: best cost of the first i+1 values in m+1 clusters; b[m][i]: where the last cluster starts
    let mut dp = vec![vec![f64::INFINITY; n]; k];
    let mut back = vec![vec![0usize; n]; k];
    for i in 0..n {
        dp[0][i] = ssq(0, i);
    }
    for m in 1..k {
        for i in m..n {
            for j in m..=i {
                let c = dp[m - 1][j - 1] + ssq(j, i);
                if c < dp[m][i] {
                    dp[m][i] = c;
                    back[m][i] = j;
                }
            }
        }
    }
    let mut cl_sorted = vec![0usize; n];
    let mut centres = vec![0.0; k];
    let mut end = n - 1;
    for m in (0..k).rev() {
        let start = if m == 0 { 0 } else { back[m][end] };
        for t in start..=end {
            cl_sorted[t] = m;
        }
        centres[m] = (p1[end + 1] - p1[start]) / (end - start + 1) as f64;
        if m > 0 {
            end = start - 1;
        }
    }
    let mut labels = vec![0usize; n];
    for (pos, &i) in order.iter().enumerate() {
        labels[i] = cl_sorted[pos];
    }
    Ok((labels, centres))
}

/// Mean silhouette width of a 1-D clustering (Rousseeuw 1987); a single cluster scores 0.
pub fn silhouette_1d(x: &[f64], labels: &[usize]) -> f64 {
    let n = x.len();
    let k = labels.iter().copied().max().map_or(0, |m| m + 1);
    if k < 2 {
        return 0.0;
    }
    let mut total = 0.0;
    for i in 0..n {
        let (mut sum, mut cnt) = (vec![0.0; k], vec![0usize; k]);
        for j in 0..n {
            if j != i {
                sum[labels[j]] += (x[i] - x[j]).abs();
                cnt[labels[j]] += 1;
            }
        }
        let own = labels[i];
        if cnt[own] == 0 {
            continue; // a singleton scores 0, as in Rousseeuw's definition
        }
        let a = sum[own] / cnt[own] as f64;
        let b = (0..k).filter(|&c| c != own && cnt[c] > 0).map(|c| sum[c] / cnt[c] as f64).fold(f64::INFINITY, f64::min);
        if b.is_finite() && a.max(b) > 0.0 {
            total += (b - a) / a.max(b);
        }
    }
    total / n as f64
}

/// A two-component univariate Gaussian mixture: means (ascending), SDs, weights, labels and BIC.
#[derive(Debug, Clone)]
pub struct Gmm1d {
    pub means: [f64; 2],
    pub sds: [f64; 2],
    pub weights: [f64; 2],
    pub labels: Vec<usize>,
    pub bic: f64,
    pub equal_variance: bool,
}

fn gmm_fit(x: &[f64], init: &[usize], equal: bool) -> Option<Gmm1d> {
    let n = x.len();
    let nf = n as f64;
    let mut tau: Vec<[f64; 2]> = init.iter().map(|&l| if l == 0 { [1.0, 0.0] } else { [0.0, 1.0] }).collect();
    let (mut mu, mut var, mut w) = ([0.0; 2], [1.0; 2], [0.5; 2]);
    let mut ll_last = f64::NEG_INFINITY;
    let mut ll = f64::NEG_INFINITY;
    for _ in 0..500 {
        for c in 0..2 {
            let s: f64 = tau.iter().map(|t| t[c]).sum();
            if s <= 1e-9 {
                return None;
            }
            w[c] = s / nf;
            mu[c] = tau.iter().zip(x).map(|(t, v)| t[c] * v).sum::<f64>() / s;
            var[c] = tau.iter().zip(x).map(|(t, v)| t[c] * (v - mu[c]).powi(2)).sum::<f64>() / s;
        }
        if equal {
            let pooled = w[0] * var[0] + w[1] * var[1];
            var = [pooled, pooled];
        }
        if var.iter().any(|v| !(*v > 1e-12)) {
            return None;
        }
        ll = 0.0;
        for (i, v) in x.iter().enumerate() {
            let lp: Vec<f64> = (0..2).map(|c| w[c].ln() - 0.5 * (2.0 * std::f64::consts::PI * var[c]).ln() - (v - mu[c]).powi(2) / (2.0 * var[c])).collect();
            let m = lp[0].max(lp[1]);
            let lse = m + ((lp[0] - m).exp() + (lp[1] - m).exp()).ln();
            ll += lse;
            tau[i] = [(lp[0] - lse).exp(), (lp[1] - lse).exp()];
        }
        if (ll - ll_last).abs() <= 1e-9 * ll.abs().max(1.0) {
            break;
        }
        ll_last = ll;
    }
    let params = if equal { 4.0 } else { 5.0 };
    let (lo, hi) = if mu[0] <= mu[1] { (0, 1) } else { (1, 0) };
    let labels = tau.iter().map(|t| if t[hi] > t[lo] { 1 } else { 0 }).collect();
    Some(Gmm1d { means: [mu[lo], mu[hi]], sds: [var[lo].sqrt(), var[hi].sqrt()], weights: [w[lo], w[hi]], labels, bic: 2.0 * ll - params * nf.ln(), equal_variance: equal })
}

/// Two-component 1-D Gaussian mixture, equal and unequal variances both fitted, the higher BIC kept.
pub fn gmm_1d(x: &[f64]) -> Option<Gmm1d> {
    if x.len() < 3 {
        return None;
    }
    let (init, _) = kmeans_1d(x, 2).ok()?;
    let e = gmm_fit(x, &init, true);
    let v = gmm_fit(x, &init, false);
    match (e, v) {
        (Some(a), Some(b)) => Some(if b.bic > a.bic { b } else { a }),
        (a, b) => a.or(b),
    }
}

/// Bimodality coefficient (Pfister et al. 2013) with the sample-size corrected skewness and excess kurtosis.
/// NaN with fewer than 4 values or no spread.
pub fn bimodality_coefficient(x: &[f64]) -> f64 {
    let n = x.len() as f64;
    if x.len() < 4 {
        return f64::NAN;
    }
    let m = x.iter().sum::<f64>() / n;
    let m2 = x.iter().map(|v| (v - m).powi(2)).sum::<f64>() / n;
    let m3 = x.iter().map(|v| (v - m).powi(3)).sum::<f64>() / n;
    let m4 = x.iter().map(|v| (v - m).powi(4)).sum::<f64>() / n;
    if !(m2 > 0.0) {
        return f64::NAN;
    }
    let g1 = m3 / m2.powf(1.5) * (n * (n - 1.0)).sqrt() / (n - 2.0);
    let g2 = ((n + 1.0) * (m4 / (m2 * m2) - 3.0) + 6.0) * (n - 1.0) / ((n - 2.0) * (n - 3.0));
    (g1 * g1 + 1.0) / (g2 + 3.0 * (n - 1.0).powi(2) / ((n - 2.0) * (n - 3.0)))
}

/// One marker's threshold on the 0-1 scale.
#[derive(Debug, Clone)]
pub struct MarkerThreshold {
    pub threshold: f64,
    pub bimodality: f64,
    /// BC >= 0.555.
    pub bimodal: bool,
    /// "kmeans", "gmm" or "constant".
    pub method: &'static str,
}

/// CyCadas `estimate_threshold` on one marker's 0-1 cluster medians: the midpoint of the 1-D 2-means centres or of
/// the 2-component mixture's means, whichever has the higher mean silhouette (k-means on ties); 0.5 for a marker
/// with fewer than two distinct values.
pub fn estimate_threshold(x: &[f64]) -> MarkerThreshold {
    let bc = bimodality_coefficient(x);
    let bc = if bc.is_finite() { bc } else { 0.0 };
    let bimodal = bc >= BIMODALITY_CUTOFF;
    let mut distinct = x.to_vec();
    distinct.sort_by(f64::total_cmp);
    distinct.dedup();
    if distinct.len() < 2 {
        return MarkerThreshold { threshold: 0.5, bimodality: bc, bimodal, method: "constant" };
    }
    let (km_labels, centres) = kmeans_1d(x, 2).expect("two distinct finite values");
    let km_mid = 0.5 * (centres[0] + centres[1]);
    let km_sil = silhouette_1d(x, &km_labels);
    if let Some(g) = gmm_1d(x) {
        let two = g.labels.iter().any(|&l| l == 0) && g.labels.iter().any(|&l| l == 1);
        let mid = 0.5 * (g.means[0] + g.means[1]);
        if two && mid.is_finite() && silhouette_1d(x, &g.labels) > km_sil {
            return MarkerThreshold { threshold: mid, bimodality: bc, bimodal, method: "gmm" };
        }
    }
    MarkerThreshold { threshold: km_mid, bimodality: bc, bimodal, method: "kmeans" }
}

/// A node of the phenotype tree: the clusters of its parent that are positive (>= threshold) for every marker in
/// `positive` and negative (< threshold) for every marker in `negative`. Node 0 is the root "Unassigned".
#[derive(Debug, Clone)]
pub struct Node {
    pub name: String,
    pub parent: usize,
    pub positive: Vec<usize>,
    pub negative: Vec<usize>,
}

/// CyCadas `rebuiltTree`: every cluster starts in the root; nodes, in the order given (a parent always before its
/// children), take the clusters of their parent that pass their markers. Returns each cluster's node.
/// `scaled` is the `k x d` 0-1 medians, `thresholds` one per marker.
pub fn assign_tree(nodes: &[Node], scaled: &[f64], k: usize, d: usize, thresholds: &[f64]) -> Result<Vec<usize>, String> {
    for (i, nd) in nodes.iter().enumerate().skip(1) {
        if nd.parent >= i {
            return Err(format!("node '{}' must come after its parent", nd.name));
        }
        if nd.positive.iter().chain(&nd.negative).any(|&m| m >= d) {
            return Err(format!("node '{}' names a marker that is not clustered", nd.name));
        }
    }
    let mut cell = vec![0usize; k];
    for (i, nd) in nodes.iter().enumerate().skip(1) {
        for c in 0..k {
            if cell[c] != nd.parent {
                continue;
            }
            let pos = nd.positive.iter().all(|&m| scaled[c * d + m] >= thresholds[m]);
            let neg = nd.negative.iter().all(|&m| scaled[c * d + m] < thresholds[m]);
            if pos && neg {
                cell[c] = i;
            }
        }
    }
    Ok(cell)
}

/// Every node with all its descendants (itself included).
pub fn subtree(nodes: &[Node], id: usize) -> Vec<usize> {
    let mut out = vec![id];
    let mut i = 0;
    while i < out.len() {
        let p = out[i];
        for (c, nd) in nodes.iter().enumerate().skip(1) {
            if nd.parent == p && c != p {
                out.push(c);
            }
        }
        i += 1;
    }
    out
}

/// One phenotype's share in one sample.
#[derive(Debug, Clone)]
pub struct Composition {
    /// % of all events in the node and its descendants.
    pub total: f64,
    /// % of all events assigned to the node itself ("remaining").
    pub remaining: f64,
    /// `total` as % of the parent's `total` (`None` for the root).
    pub of_parent: Option<f64>,
}

/// CyCadas `phenotype_composition` from per-cluster event counts.
pub fn composition(nodes: &[Node], cell: &[usize], counts: &[f64]) -> Vec<Composition> {
    let all: f64 = counts.iter().sum::<f64>().max(1e-300);
    let own: Vec<f64> = (0..nodes.len()).map(|nd| cell.iter().zip(counts).filter(|(c, _)| **c == nd).map(|(_, v)| v).sum::<f64>()).collect();
    let total: Vec<f64> = (0..nodes.len()).map(|nd| if nd == 0 { all } else { subtree(nodes, nd).iter().map(|&s| own[s]).sum() }).collect();
    (0..nodes.len())
        .map(|nd| Composition {
            total: 100.0 * total[nd] / all,
            remaining: 100.0 * own[nd] / all,
            of_parent: if nd == 0 || total[nodes[nd].parent] <= 0.0 { None } else { Some(100.0 * total[nd] / total[nodes[nd].parent]) },
        })
        .collect()
}

/// A pairwise test of one phenotype between two conditions.
#[derive(Debug, Clone)]
pub struct DaRow {
    pub node: usize,
    pub a: usize,
    pub b: usize,
    pub p: f64,
    /// Holm-adjusted over the pairs of conditions of this phenotype (CyCadas' default correction).
    pub p_adjusted: f64,
}

/// CyCadas `run_da`: per phenotype (cluster counts summed per assigned node, the "remaining" share of nodes with
/// children), each sample's percentage of its events; every pair of conditions compared by Mann-Whitney, the p
/// values of one phenotype Holm-adjusted. `counts[s][c]` = events of cluster c in sample s; `condition[s]` the
/// sample's condition (None = not tested). Phenotypes constant across the tested samples are skipped.
pub fn differential_abundance(nodes: &[Node], cell: &[usize], counts: &[Vec<f64>], condition: &[Option<usize>], n_conditions: usize) -> Result<(Vec<Vec<f64>>, Vec<DaRow>), String> {
    if counts.len() != condition.len() {
        return Err("one condition per sample".into());
    }
    // percent of each sample's events per node ("remaining": the node's own clusters)
    let props: Vec<Vec<f64>> = counts
        .iter()
        .map(|row| {
            let tot: f64 = row.iter().sum();
            (0..nodes.len()).map(|nd| if tot > 0.0 { 100.0 * cell.iter().zip(row).filter(|(c, _)| **c == nd).map(|(_, v)| v).sum::<f64>() / tot } else { f64::NAN }).collect()
        })
        .collect();
    let mut rows = Vec::new();
    for nd in 0..nodes.len() {
        let vals: Vec<(usize, f64)> = condition.iter().zip(&props).filter_map(|(c, p)| c.map(|c| (c, p[nd]))).filter(|(_, v)| v.is_finite()).collect();
        let mut distinct: Vec<f64> = vals.iter().map(|v| v.1).collect();
        distinct.sort_by(f64::total_cmp);
        distinct.dedup();
        if distinct.len() < 2 {
            continue;
        }
        let mut pairs = Vec::new();
        for a in 0..n_conditions {
            for b in a + 1..n_conditions {
                let xa: Vec<f64> = vals.iter().filter(|v| v.0 == a).map(|v| v.1).collect();
                let xb: Vec<f64> = vals.iter().filter(|v| v.0 == b).map(|v| v.1).collect();
                if xa.is_empty() || xb.is_empty() {
                    continue;
                }
                let t = mann_whitney_u(&xa, &xb)?;
                pairs.push((a, b, t.p));
            }
        }
        let adj = p_adjust(&pairs.iter().map(|p| p.2).collect::<Vec<_>>(), Adjust::Holm);
        for ((a, b, p), q) in pairs.into_iter().zip(adj) {
            rows.push(DaRow { node: nd, a, b, p, p_adjusted: q });
        }
    }
    Ok((props, rows))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The k = 3 centres are the ones Ckmeans.1d.dp 4.3.6 (R) gives on these values.
    #[test]
    fn one_d_kmeans_is_optimal() {
        let x = [0.1, 0.12, 0.15, 0.2, 0.55, 0.6, 0.62, 0.9, 0.95, 0.97];
        let (l2, c2) = kmeans_1d(&x, 2).unwrap();
        // brute force: every split of the sorted values
        let mut best = f64::INFINITY;
        for s in 1..x.len() {
            let ss = |v: &[f64]| {
                let m = v.iter().sum::<f64>() / v.len() as f64;
                v.iter().map(|a| (a - m).powi(2)).sum::<f64>()
            };
            best = best.min(ss(&x[..s]) + ss(&x[s..]));
        }
        let got: f64 = x.iter().zip(&l2).map(|(v, &l)| (v - c2[l]).powi(2)).sum();
        assert!((got - best).abs() < 1e-12);
        let (_, c3) = kmeans_1d(&x, 3).unwrap();
        assert!((c3[0] - 0.1425).abs() < 1e-12 && (c3[1] - 0.59).abs() < 1e-12 && (c3[2] - 0.94).abs() < 1e-12, "{c3:?}");
        assert!(kmeans_1d(&[], 2).is_err());
    }

    /// Reference numbers from R (outside the repo): Ckmeans.1d.dp 4.3.6 centres, Mclust(x, G = 2) midpoints (model V
    /// chosen each time; see y3 below), cluster::silhouette, and CyCadas' own estimate_threshold run on the same vectors.
    #[test]
    fn agrees_with_the_r_packages_and_cycadas_on_reference_vectors() {
        let x = [0.1, 0.12, 0.15, 0.2, 0.55, 0.6, 0.62, 0.9, 0.95, 0.97];
        let (_, c2) = kmeans_1d(&x, 2).unwrap();
        assert!((c2[0] - 0.1425).abs() < 1e-10 && (c2[1] - 0.765).abs() < 1e-10, "{c2:?}");
        let y1 = [0.02, 0.05, 0.08, 0.1, 0.12, 0.7, 0.75, 0.8, 0.9];
        let y2 = [0.0, 0.03, 0.05, 0.06, 0.1, 0.12, 0.15, 0.2, 0.22, 0.3, 0.33, 0.45, 0.5, 0.52, 0.6, 0.8, 1.0];
        let y3 = [0.05, 0.1, 0.11, 0.13, 0.4, 0.42, 0.45, 0.47, 0.5, 0.52, 0.55, 0.9, 0.95];
        let (l2, _) = kmeans_1d(&y2, 2).unwrap();
        assert!((silhouette_1d(&y2, &l2) - 0.6340196563).abs() < 1e-9);
        // On y3, mclust's hierarchical start ends in a local optimum (midpoint 0.6312, log-likelihood 1.884); the
        // fit from the 2-means split reaches the higher one (midpoint 0.3313, log-likelihood 2.546; every contiguous
        // split of the sorted values as a start, checked in NumPy, gives no higher). The better optimum is kept, so
        // y3 is held to it, with a BIC above the one mclust's answer has (2 x 1.884 - 5 ln 13 = -9.057).
        for (y, th, gmm_mid) in [(&y1[..], 0.43075, 0.43075), (&y2[..], 0.3934090909, 0.2929898035), (&y3[..], 0.3354166667, 0.331303)] {
            let t = estimate_threshold(y);
            assert!((t.threshold - th).abs() < 1e-8, "threshold {} against CyCadas' {th}", t.threshold);
            let g = gmm_1d(y).unwrap();
            assert!(((g.means[0] + g.means[1]) / 2.0 - gmm_mid).abs() < 1e-3, "mixture midpoint {:?} against {gmm_mid}", g.means);
        }
        assert!(gmm_1d(&y3).unwrap().bic > -9.057);
    }

    #[test]
    fn bimodality_coefficient_tells_two_modes_from_one() {
        let two: Vec<f64> = (0..40).map(|i| if i < 20 { 0.1 + 0.002 * i as f64 } else { 0.8 + 0.002 * i as f64 }).collect();
        let one: Vec<f64> = (0..41).map(|i| {
            let t = (i as f64 - 20.0) / 10.0;
            0.5 + 0.1 * t.signum() * t.abs().powi(2)
        }).collect();
        assert!(bimodality_coefficient(&two) > BIMODALITY_CUTOFF);
        assert!(bimodality_coefficient(&one) < BIMODALITY_CUTOFF, "{}", bimodality_coefficient(&one));
        assert!(bimodality_coefficient(&[1.0, 1.0, 1.0, 1.0]).is_nan());
    }

    #[test]
    fn threshold_sits_between_negative_and_positive_clusters() {
        let x = [0.02, 0.05, 0.08, 0.1, 0.12, 0.7, 0.75, 0.8, 0.9];
        let t = estimate_threshold(&x);
        assert!(t.threshold > 0.12 && t.threshold < 0.7, "{t:?}");
        assert_eq!(estimate_threshold(&[0.3, 0.3, 0.3]).threshold, 0.5);
    }

    #[test]
    fn the_tree_takes_a_parent_s_clusters_by_their_markers() {
        // markers: CD3, CD4, CD8; clusters: CD4 T, CD8 T, B (CD3-), DN T
        let scaled = [0.9, 0.9, 0.1, 0.9, 0.1, 0.9, 0.1, 0.1, 0.1, 0.9, 0.1, 0.1];
        let th = [0.5, 0.5, 0.5];
        let nodes = vec![
            Node { name: "Unassigned".into(), parent: 0, positive: vec![], negative: vec![] },
            Node { name: "T".into(), parent: 0, positive: vec![0], negative: vec![] },
            Node { name: "CD4 T".into(), parent: 1, positive: vec![1], negative: vec![2] },
            Node { name: "CD8 T".into(), parent: 1, positive: vec![2], negative: vec![1] },
        ];
        let cell = assign_tree(&nodes, &scaled, 4, 3, &th).unwrap();
        assert_eq!(cell, vec![2, 3, 0, 1]);
        let comp = composition(&nodes, &cell, &[40.0, 20.0, 30.0, 10.0]);
        assert!((comp[1].total - 70.0).abs() < 1e-12 && (comp[1].remaining - 10.0).abs() < 1e-12);
        assert!((comp[2].of_parent.unwrap() - 100.0 * 40.0 / 70.0).abs() < 1e-12);
        // a child before its parent is refused
        let bad = vec![nodes[0].clone(), Node { name: "x".into(), parent: 2, positive: vec![], negative: vec![] }];
        assert!(assign_tree(&bad, &scaled, 4, 3, &th).is_err());
    }

    #[test]
    fn differential_abundance_finds_the_phenotype_that_changes() {
        let nodes = vec![Node { name: "Unassigned".into(), parent: 0, positive: vec![], negative: vec![] }, Node { name: "A".into(), parent: 0, positive: vec![0], negative: vec![] }];
        let cell = vec![1, 0];
        // condition 0: A at 10%; condition 1: A at 40%
        let counts: Vec<Vec<f64>> = (0..12).map(|s| if s < 6 { vec![10.0 + s as f64 * 0.1, 90.0] } else { vec![40.0 + s as f64 * 0.1, 60.0] }).collect();
        let cond: Vec<Option<usize>> = (0..12).map(|s| Some(usize::from(s >= 6))).collect();
        let (props, rows) = differential_abundance(&nodes, &cell, &counts, &cond, 2).unwrap();
        assert!((props[0][1] - 100.0 * 10.0 / 100.0).abs() < 1e-9);
        let a = rows.iter().find(|r| r.node == 1).unwrap();
        assert!(a.p < 0.01, "{}", a.p);
    }
}
