//! Cross entropy test for comparing groups on a t-SNE or UMAP map.
//!
//! Method: Roca, Burton, Neumann et al., "A cross entropy test allows quantitative statistical comparison
//! of t-SNE and UMAP representations", Cell Reports Methods 3, 100390 (2023), written from the paper's
//! equations (STAR Methods, eq. 1-17).
//!
//! t-SNE fixes every point's entropy through the perplexity, so what distinguishes two data sets on a
//! shared map is the distribution of the *point cross entropy*
//!
//! `H_i(P, Q) = - sum_{j != i} p*_ij ln q*_ij`,  `p*_ij = n p_ij`,  `q*_ij = n q_ij`      (eq. 11-13)
//!
//! with `P` the symmetrised input affinities (summing to 1) and `Q` the map's Student-t affinities
//! (summing to 1). Groups are compared by the two-sample Kolmogorov-Smirnov test on their point cross
//! entropies; the KS statistic `D` (the L-infinity distance between the empirical distribution functions)
//! is a distance between groups and feeds a dendrogram.
//!
//! For UMAP the same idea uses the fuzzy cross entropy of each point's edges,
//! `H_i = - sum_j [ p_ij ln q_ij + (1 - p_ij) ln(1 - q_ij) ]`, `q_ij = 1 / (1 + a d_ij^(2b))`.
//!
//! Statistical caution, which the UI must repeat: the KS test treats *cells* as the replicates. With
//! thousands of cells almost any difference is "significant", so `D` (0..1) is the quantity to read, and a
//! claim about groups of *samples* needs the sample-level test here ([`permanova`]) on the between-sample
//! `D` matrix, where the replicates are the samples.

use crate::rng::Rng;
use crate::tsne::Affinities;
use crate::umap::FuzzyGraph;

/// Above this many points the normaliser `Z` is estimated from random pairs instead of all pairs.
pub const EXACT_Z_LIMIT: usize = 60_000;
const Z_SAMPLE_PAIRS: usize = 20_000_000;

fn threads() -> usize {
    std::thread::available_parallelism().map_or(1, |t| t.get())
}

/// `Z = sum_{k != l} 1 / (1 + |y_k - y_l|^2)` over a 2-D map `y` (`n x 2`, row-major).
///
/// Exact (all pairs, multithreaded) up to [`EXACT_Z_LIMIT`] points; beyond that the mean over 20 million
/// seeded random distinct pairs times `n (n - 1)`. Returns `(Z, exact)`.
pub fn tsne_normaliser(y: &[f64], n: usize, seed: u64) -> Result<(f64, bool), String> {
    if y.len() != n * 2 {
        return Err(format!("the map must be n x 2 ({} values for {n} points)", y.len()));
    }
    if n < 2 {
        return Err("a map needs at least two points".into());
    }
    let w = |i: usize, j: usize| {
        let (dx, dy) = (y[2 * i] - y[2 * j], y[2 * i + 1] - y[2 * j + 1]);
        1.0 / (1.0 + dx * dx + dy * dy)
    };
    if n > EXACT_Z_LIMIT {
        let mut rng = Rng::new(seed);
        let mut sum = 0.0;
        for _ in 0..Z_SAMPLE_PAIRS {
            let i = rng.below(n);
            let mut j = rng.below(n - 1);
            if j >= i {
                j += 1;
            }
            sum += w(i, j);
        }
        return Ok((sum / Z_SAMPLE_PAIRS as f64 * n as f64 * (n - 1) as f64, false));
    }
    let t = threads().min(n);
    let chunk = n.div_ceil(t);
    let half: f64 = std::thread::scope(|s| {
        let handles: Vec<_> = (0..t)
            .map(|c| {
                let w = &w;
                s.spawn(move || {
                    let mut sum = 0.0;
                    for i in (c * chunk)..((c + 1) * chunk).min(n) {
                        let mut row = 0.0; // row-wise partial sums keep rounding error down
                        for j in (i + 1)..n {
                            row += w(i, j);
                        }
                        sum += row;
                    }
                    sum
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap_or(f64::NAN)).sum()
    });
    Ok((2.0 * half, true))
}

/// Point cross entropies `H_i(P, Q)` of a t-SNE map (eq. 11), one per point.
///
/// `p` are the input affinities the map was (or could have been) fitted to: symmetric, summing to 1, as
/// [`crate::tsne::affinities`] returns them. `z` comes from [`tsne_normaliser`].
pub fn tsne_point_cross_entropy(p: &Affinities, y: &[f64], z: f64) -> Result<Vec<f64>, String> {
    let n = p.n;
    if y.len() != n * 2 {
        return Err(format!("the map has {} values but the affinities cover {n} points", y.len()));
    }
    if !(z > 0.0) || !z.is_finite() {
        return Err(format!("the normaliser must be positive and finite (got {z})"));
    }
    let nf = n as f64;
    Ok((0..n)
        .map(|i| {
            let mut h = 0.0;
            for e in p.row_ptr[i]..p.row_ptr[i + 1] {
                let j = p.col[e] as usize;
                let (dx, dy) = (y[2 * i] - y[2 * j], y[2 * i + 1] - y[2 * j + 1]);
                // ln q*_ij = ln n - ln Z - ln(1 + d^2)
                h -= nf * p.val[e] * (nf.ln() - z.ln() - (dx * dx + dy * dy).ln_1p());
            }
            h
        })
        .collect())
}

/// Point entropies `H_i(P) = - sum_j p*_ij ln p*_ij` (eq. 10). `H_i(P, Q) - H_i(P)` is the point's
/// Kullback-Leibler divergence (eq. 16), and its mean over points is the map's KL cost (eq. 17).
pub fn tsne_point_entropy(p: &Affinities) -> Vec<f64> {
    let nf = p.n as f64;
    (0..p.n)
        .map(|i| -(p.row_ptr[i]..p.row_ptr[i + 1]).map(|e| nf * p.val[e]).filter(|v| *v > 0.0).map(|v| v * v.ln()).sum::<f64>())
        .collect()
}

/// Fuzzy point cross entropies of a UMAP map `y` (`n x dim`) for the fuzzy graph it was fitted to and
/// the curve parameters `a`, `b` ([`crate::umap::find_ab`]). Each edge counts for both of its ends.
pub fn umap_point_cross_entropy(g: &FuzzyGraph, y: &[f64], dim: usize, a: f64, b: f64) -> Result<Vec<f64>, String> {
    if dim == 0 || y.len() != g.n * dim {
        return Err(format!("the map has {} values, expected {} points x {dim}", y.len(), g.n));
    }
    const TINY: f64 = 1e-12;
    let mut h = vec![0.0; g.n];
    for &(i, j, p) in &g.edges {
        let (i, j) = (i as usize, j as usize);
        let d2: f64 = (0..dim).map(|c| (y[i * dim + c] - y[j * dim + c]).powi(2)).sum();
        let q = (1.0 / (1.0 + a * d2.powf(b))).clamp(TINY, 1.0 - TINY);
        let term = -(p * q.ln() + (1.0 - p) * (1.0 - q).ln());
        h[i] += term;
        h[j] += term;
    }
    Ok(h)
}

// ---- Kolmogorov-Smirnov -------------------------------------------------------------------------------

/// Survival function of the Kolmogorov distribution, `Q(x) = 2 sum_{k>=1} (-1)^(k-1) exp(-2 k^2 x^2)`.
pub fn kolmogorov_sf(x: f64) -> f64 {
    if x.is_nan() {
        return f64::NAN;
    }
    if x <= 0.0 {
        return 1.0;
    }
    if x < 0.2 {
        return 1.0; // 1 - Q < 1e-17 here, and the alternating series converges too slowly to use
    }
    let mut sum = 0.0;
    for k in 1..=200 {
        let term = (-2.0 * (k * k) as f64 * x * x).exp();
        sum += if k % 2 == 1 { term } else { -term };
        if term < 1e-18 {
            break;
        }
    }
    (2.0 * sum).clamp(0.0, 1.0)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ks {
    /// Largest vertical gap between the two empirical distribution functions (0..1).
    pub d: f64,
    /// Two-sided asymptotic p-value, `Q(sqrt(n1 n2 / (n1 + n2)) * D)`.
    pub p: f64,
    pub n1: usize,
    pub n2: usize,
}

/// Two-sample, two-sided Kolmogorov-Smirnov test with the asymptotic p-value. Non-finite values are an
/// error rather than being dropped silently.
///
/// `D` equals R's `ks.test` and SciPy's `ks_2samp` exactly. The p-value is the limiting Kolmogorov
/// distribution, which is what R's `ks.test(exact = FALSE)` reports (checked to 1e-5; R truncates its
/// series earlier). SciPy's `method="asymp"` instead evaluates a finite-sample distribution and gives
/// somewhat smaller p-values for small samples; for the thousands of cells this test is run on the two
/// agree closely.
pub fn ks_two_sample(a: &[f64], b: &[f64]) -> Result<Ks, String> {
    if a.is_empty() || b.is_empty() {
        return Err("both samples need at least one value".into());
    }
    if a.iter().chain(b).any(|v| !v.is_finite()) {
        return Err("values must be finite".into());
    }
    let (mut a, mut b) = (a.to_vec(), b.to_vec());
    a.sort_by(f64::total_cmp);
    b.sort_by(f64::total_cmp);
    let (n1, n2) = (a.len(), b.len());
    let (mut i, mut j, mut d) = (0, 0, 0.0f64);
    while i < n1 && j < n2 {
        let v = a[i].min(b[j]);
        while i < n1 && a[i] <= v {
            i += 1;
        }
        while j < n2 && b[j] <= v {
            j += 1;
        }
        d = d.max((i as f64 / n1 as f64 - j as f64 / n2 as f64).abs());
    }
    let en = (n1 as f64 * n2 as f64 / (n1 + n2) as f64).sqrt();
    Ok(Ks { d, p: kolmogorov_sf(en * d), n1, n2 })
}

/// Holm's step-down adjustment of a family of p-values (same order out as in), capped at 1.
pub fn holm(p: &[f64]) -> Vec<f64> {
    let m = p.len();
    let mut order: Vec<usize> = (0..m).collect();
    order.sort_by(|&a, &b| p[a].total_cmp(&p[b]));
    let mut out = vec![0.0; m];
    let mut running = 0.0f64;
    for (rank, &i) in order.iter().enumerate() {
        running = running.max(((m - rank) as f64 * p[i]).min(1.0));
        out[i] = running;
    }
    out
}

// ---- comparing partitions -------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct PairTest {
    pub a: usize,
    pub b: usize,
    pub d: f64,
    pub p: f64,
    /// Holm-adjusted over all pairs of this comparison.
    pub p_holm: f64,
}

/// One merge of an agglomerative clustering, in SciPy's convention: ids below the number of leaves are
/// leaves, id `leaves + m` is the cluster made by merge `m`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Merge {
    pub a: usize,
    pub b: usize,
    pub height: f64,
    pub size: usize,
}

#[derive(Debug, Clone)]
pub struct CeComparison {
    pub names: Vec<String>,
    /// Points per partition.
    pub n: Vec<usize>,
    /// Median point cross entropy per partition.
    pub median: Vec<f64>,
    /// Every pair of partitions, `a < b`.
    pub pairs: Vec<PairTest>,
    /// `k x k` symmetric matrix of KS `D` (zero diagonal).
    pub distance: Vec<f64>,
    /// Complete-linkage dendrogram of `distance` (empty for fewer than two partitions).
    pub dendrogram: Vec<Merge>,
}

/// Complete-linkage agglomerative clustering of a `k x k` distance matrix.
pub fn complete_linkage(dist: &[f64], k: usize) -> Result<Vec<Merge>, String> {
    if dist.len() != k * k {
        return Err("distance matrix must be k x k".into());
    }
    if dist.iter().any(|v| v.is_nan()) {
        return Err("a distance is not a number".into());
    }
    // active clusters: (id, member leaves)
    let mut active: Vec<(usize, Vec<usize>)> = (0..k).map(|i| (i, vec![i])).collect();
    let mut merges = Vec::new();
    while active.len() > 1 {
        let mut best = (0, 1, f64::INFINITY);
        for x in 0..active.len() {
            for y in (x + 1)..active.len() {
                let far = active[x].1.iter().flat_map(|&i| active[y].1.iter().map(move |&j| dist[i * k + j])).fold(f64::NEG_INFINITY, f64::max);
                if far < best.2 {
                    best = (x, y, far);
                }
            }
        }
        let (x, y, height) = best;
        let (idb, mb) = active.remove(y);
        let (ida, mut ma) = active.remove(x);
        ma.extend(mb);
        merges.push(Merge { a: ida, b: idb, height, size: ma.len() });
        active.push((k + merges.len() - 1, ma));
    }
    Ok(merges)
}

fn median(v: &[f64]) -> f64 {
    let mut s = v.to_vec();
    s.sort_by(f64::total_cmp);
    let h = s.len() / 2;
    if s.len() % 2 == 1 { s[h] } else { (s[h - 1] + s[h]) / 2.0 }
}

/// Compare the point cross entropies of the partitions given by `label` (`None` = the point is in no
/// partition, e.g. outside every map gate). Every pair is KS-tested, p-values are Holm-adjusted over the
/// pairs, and the `D` matrix is clustered. A partition with no points is an error: it names a group the
/// user expects to see.
pub fn compare_partitions(ce: &[f64], label: &[Option<usize>], names: &[String]) -> Result<CeComparison, String> {
    if ce.len() != label.len() {
        return Err(format!("{} cross entropies but {} labels", ce.len(), label.len()));
    }
    let k = names.len();
    let mut groups: Vec<Vec<f64>> = vec![Vec::new(); k];
    for (v, l) in ce.iter().zip(label) {
        if let Some(l) = l {
            groups.get_mut(*l).ok_or_else(|| format!("label {l} but only {k} partitions"))?.push(*v);
        }
    }
    if let Some(i) = groups.iter().position(Vec::is_empty) {
        return Err(format!("partition '{}' has no points on the map", names[i]));
    }
    let mut pairs = Vec::new();
    let mut distance = vec![0.0; k * k];
    for a in 0..k {
        for b in (a + 1)..k {
            let ks = ks_two_sample(&groups[a], &groups[b])?;
            distance[a * k + b] = ks.d;
            distance[b * k + a] = ks.d;
            pairs.push(PairTest { a, b, d: ks.d, p: ks.p, p_holm: ks.p });
        }
    }
    let adjusted = holm(&pairs.iter().map(|t| t.p).collect::<Vec<_>>());
    for (t, p) in pairs.iter_mut().zip(adjusted) {
        t.p_holm = p;
    }
    let dendrogram = if k >= 2 { complete_linkage(&distance, k)? } else { Vec::new() };
    Ok(CeComparison { names: names.to_vec(), n: groups.iter().map(Vec::len).collect(), median: groups.iter().map(|g| median(g)).collect(), pairs, distance, dendrogram })
}

/// Empirical distribution function of `values` evaluated on `steps` evenly spaced points across
/// `[lo, hi]`, for drawing. Returns `(x, F(x))`.
pub fn ecdf_curve(values: &[f64], lo: f64, hi: f64, steps: usize) -> Vec<(f64, f64)> {
    let mut s: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
    s.sort_by(f64::total_cmp);
    if s.is_empty() || steps < 2 || !(hi > lo) {
        return Vec::new();
    }
    (0..steps)
        .map(|t| {
            let x = lo + (hi - lo) * t as f64 / (steps - 1) as f64;
            (x, s.partition_point(|v| *v <= x) as f64 / s.len() as f64)
        })
        .collect()
}

// ---- changed regions ------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct GroupShare {
    /// Per point: the share (0..1) of its neighbourhood (itself and its neighbours that belong to either
    /// group) that comes from group `b`. `None` for points in neither group.
    pub share: Vec<Option<f64>>,
    /// The share expected everywhere if the two groups were mixed evenly: `n_b / (n_a + n_b)`. Compare
    /// each point with THIS, not with one half, when the groups contribute different numbers of cells.
    pub expected: f64,
}

/// "Changed regions" between two groups: for every cell of either group, how much of its high-dimensional
/// neighbourhood is made of group `b`. Cells whose share is far above `expected` sit where `b` is
/// enriched, far below where `a` is. `neighbors` is the `n x k` self-excluded nearest-neighbour table in
/// MARKER space ([`crate::graphcluster::knn`]), never in map coordinates.
pub fn neighbour_group_share(neighbors: &[u32], n: usize, k: usize, group: &[Option<usize>], a: usize, b: usize) -> Result<GroupShare, String> {
    if neighbors.len() != n * k || group.len() != n {
        return Err(format!("need an n x k neighbour table and n labels (got {} neighbours, {} labels for n={n}, k={k})", neighbors.len(), group.len()));
    }
    if a == b {
        return Err("the two groups must differ".into());
    }
    let (na, nb) = (group.iter().filter(|g| **g == Some(a)).count(), group.iter().filter(|g| **g == Some(b)).count());
    if na == 0 || nb == 0 {
        return Err("both groups need at least one cell on the map".into());
    }
    let share = (0..n)
        .map(|i| {
            let own = group[i].filter(|g| *g == a || *g == b)?;
            let (mut from_b, mut total) = (usize::from(own == b), 1usize);
            for &j in &neighbors[i * k..(i + 1) * k] {
                match group[j as usize] {
                    Some(g) if g == b => {
                        from_b += 1;
                        total += 1;
                    }
                    Some(g) if g == a => total += 1,
                    _ => {}
                }
            }
            Some(from_b as f64 / total as f64)
        })
        .collect();
    Ok(GroupShare { share, expected: nb as f64 / (na + nb) as f64 })
}

// ---- sample-level test ----------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Permanova {
    /// Pseudo-F: between-group over within-group sum of squared distances, each over its degrees of freedom.
    pub pseudo_f: f64,
    /// Share of the total squared distance explained by the grouping.
    pub r2: f64,
    /// `(1 + permutations with F >= observed) / (1 + permutations)`.
    pub p: f64,
    pub permutations: usize,
}

fn pseudo_f(dist: &[f64], n: usize, group: &[usize], g: usize) -> Option<(f64, f64)> {
    let mut size = vec![0usize; g];
    for &l in group {
        size[l] += 1;
    }
    let (mut total, mut within) = (0.0, 0.0);
    for i in 0..n {
        for j in (i + 1)..n {
            let d2 = dist[i * n + j].powi(2);
            total += d2 / n as f64;
            if group[i] == group[j] {
                within += d2 / size[group[i]] as f64;
            }
        }
    }
    let between = total - within;
    if !(within > 0.0) || n <= g || g < 2 {
        return None;
    }
    Some(((between / (g - 1) as f64) / (within / (n - g) as f64), between / total))
}

/// Permutational multivariate analysis of variance (Anderson, Austral Ecology 2001) on a distance matrix
/// between *samples* (here: the KS `D` between samples' cross entropy distributions), testing whether
/// samples of the same group are closer to each other than to other groups. Seeded. Needs at least two
/// groups, more samples than groups, and some within-group distance.
pub fn permanova(dist: &[f64], n: usize, group: &[usize], permutations: usize, seed: u64) -> Result<Permanova, String> {
    if dist.len() != n * n || group.len() != n {
        return Err("need an n x n distance matrix and n group labels".into());
    }
    let g = group.iter().max().map_or(0, |m| m + 1);
    if (0..g).any(|l| !group.contains(&l)) {
        return Err("group labels must be 0..g with no gaps".into());
    }
    let (f_obs, r2) = pseudo_f(dist, n, group, g).ok_or("the comparison needs at least two groups, more samples than groups, and samples that differ within a group")?;
    let mut rng = Rng::new(seed);
    let mut perm = group.to_vec();
    let mut at_least = 0usize;
    for _ in 0..permutations {
        for i in (1..n).rev() {
            perm.swap(i, rng.below(i + 1));
        }
        if pseudo_f(dist, n, &perm, g).is_some_and(|(f, _)| f >= f_obs - f_obs.abs() * 1e-12) {
            at_least += 1;
        }
    }
    Ok(Permanova { pseudo_f: f_obs, r2, p: (1 + at_least) as f64 / (1 + permutations) as f64, permutations })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tsne;

    fn gauss(rng: &mut Rng) -> f64 {
        let (u1, u2) = (rng.next_f64().max(1e-300), rng.next_f64());
        (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos()
    }

    /// `per` points around each of `centres` in 5 dimensions.
    fn blobs(centres: &[[f64; 5]], per: usize, spread: f64, seed: u64) -> Vec<f64> {
        let mut rng = Rng::new(seed);
        let mut x = Vec::new();
        for c in centres {
            for _ in 0..per {
                x.extend(c.iter().map(|m| m + spread * gauss(&mut rng)));
            }
        }
        x
    }

    #[test]
    fn mean_point_divergence_is_the_kl_cost_of_the_map() {
        // eq. 17: D(P, Q) = mean_i [ H_i(P, Q) - H_i(P) ]
        let x = blobs(&[[0.0; 5], [6.0, 0.0, 0.0, 0.0, 0.0]], 60, 1.0, 1);
        let n = 120;
        let p = tsne::affinities(&x, n, 5, 10.0).unwrap();
        let mut rng = Rng::new(2);
        let y: Vec<f64> = (0..n * 2).map(|_| 3.0 * gauss(&mut rng)).collect();
        let (z, exact) = tsne_normaliser(&y, n, 0).unwrap();
        assert!(exact);
        let ce = tsne_point_cross_entropy(&p, &y, z).unwrap();
        let h = tsne_point_entropy(&p);
        let mean_div = ce.iter().zip(&h).map(|(a, b)| a - b).sum::<f64>() / n as f64;
        let kl = tsne::kl_divergence(&p, &y);
        assert!((mean_div - kl).abs() < 1e-9, "{mean_div} vs {kl}");
    }

    #[test]
    fn normaliser_matches_a_direct_double_loop() {
        let mut rng = Rng::new(5);
        let n = 257;
        let y: Vec<f64> = (0..n * 2).map(|_| 10.0 * gauss(&mut rng)).collect();
        let mut direct = 0.0;
        for i in 0..n {
            for j in 0..n {
                if i != j {
                    direct += 1.0 / (1.0 + (y[2 * i] - y[2 * j]).powi(2) + (y[2 * i + 1] - y[2 * j + 1]).powi(2));
                }
            }
        }
        let (z, _) = tsne_normaliser(&y, n, 0).unwrap();
        assert!((z - direct).abs() < 1e-9 * direct);
        assert!(tsne_normaliser(&y, n + 1, 0).is_err() && tsne_normaliser(&[0.0, 0.0], 1, 0).is_err());
    }

    #[test]
    fn ks_statistic_and_p_follow_the_textbook_definition() {
        // disjoint samples: D = 1
        let ks = ks_two_sample(&[1.0, 2.0, 3.0], &[10.0, 11.0]).unwrap();
        assert_eq!(ks.d, 1.0);
        // identical samples: D = 0, p = 1
        let v: Vec<f64> = (0..50).map(f64::from).collect();
        let same = ks_two_sample(&v, &v).unwrap();
        assert_eq!((same.d, same.p), (0.0, 1.0));
        // ties are consumed together: F1 jumps to 1 at 1.0 where F2 is 0.5
        assert_eq!(ks_two_sample(&[1.0, 1.0], &[1.0, 2.0]).unwrap().d, 0.5);
        // Q(1.36) is the classic 5 % point
        assert!((kolmogorov_sf(1.3581) - 0.05).abs() < 1e-4);
        assert!(kolmogorov_sf(0.0) == 1.0 && kolmogorov_sf(10.0) < 1e-80);
        assert!(ks_two_sample(&[], &[1.0]).is_err() && ks_two_sample(&[f64::NAN], &[1.0]).is_err());
    }

    #[test]
    fn holm_is_monotone_capped_and_keeps_the_input_order() {
        let adj = holm(&[0.01, 0.04, 0.03, 0.5]);
        // sorted: .01*4=.04, .03*3=.09, .04*2=.08 -> raised to .09, .5*1=.5
        for (a, e) in adj.iter().zip([0.04, 0.09, 0.09, 0.5]) {
            assert!((a - e).abs() < 1e-12, "{adj:?}");
        }
        assert_eq!(holm(&[0.6, 0.9]), vec![1.0, 1.0]);
        assert!(holm(&[]).is_empty());
    }

    #[test]
    fn complete_linkage_joins_the_closest_pair_first_and_uses_the_farthest_members() {
        // leaves 0,1 close; 2 nearer to 1 than to 0
        let d = [0.0, 0.1, 0.9, 0.1, 0.0, 0.4, 0.9, 0.4, 0.0];
        let m = complete_linkage(&d, 3).unwrap();
        assert_eq!(m[0], Merge { a: 0, b: 1, height: 0.1, size: 2 });
        assert_eq!(m[1], Merge { a: 2, b: 3, height: 0.9, size: 3 });
    }

    #[test]
    fn the_test_separates_a_changed_group_from_replicates_on_a_shared_map() {
        // Three groups embedded together. Two populations whose cells sit in different kinds of
        // neighbourhood, as real populations do: a flat sheet (2 of the 5 markers vary; a 2-D map can keep
        // its neighbours) and a ball varying in all 5 (a 2-D map must crowd it, so its cross entropy is
        // higher). A and B are replicates (half and half); C is 90 % sheet. On the shared map A-B must
        // look alike and C must not.
        // What this test does NOT see: a population that merely sits elsewhere in marker space with the
        // same local structure. Perplexity calibration rescales every neighbourhood, so position and
        // spread alone leave the cross entropy distribution unchanged.
        let per = 150;
        let group = |sheet: usize, seed: u64| {
            let mut rng = Rng::new(seed);
            let mut g = Vec::new();
            for _ in 0..sheet {
                g.extend([gauss(&mut rng), gauss(&mut rng), 0.0, 0.0, 0.0]);
            }
            g.extend(blobs(&[[14.0, 0.0, 0.0, 0.0, 0.0]], 2 * per - sheet, 1.0, seed + 100));
            g
        };
        let mut x = group(per, 11);
        x.extend(group(per, 12));
        x.extend(group(per * 9 / 5, 13));
        let n = 6 * per;
        let params = tsne::TsneParams { perplexity: 20.0, n_iter: 400, seed: 3, ..Default::default() };
        let y = tsne::tsne(&x, n, 5, &params).unwrap().y;
        let p = tsne::affinities(&x, n, 5, 20.0).unwrap();
        let (z, _) = tsne_normaliser(&y, n, 0).unwrap();
        let ce = tsne_point_cross_entropy(&p, &y, z).unwrap();
        let label: Vec<Option<usize>> = (0..n).map(|i| Some(i / (2 * per))).collect();
        let names: Vec<String> = ["A", "B", "C"].iter().map(|s| s.to_string()).collect();
        let cmp = compare_partitions(&ce, &label, &names).unwrap();
        let d = |a: usize, b: usize| cmp.distance[a * 3 + b];
        // replicates are clearly closer than the changed group, though with 300 cells a group the ratio moves with
        // the map (0.07 vs 0.14-0.20 on one layout, 0.09 vs 0.18-0.19 on another)
        assert!(d(0, 1) < 0.7 * d(0, 2) && d(0, 1) < 0.7 * d(1, 2), "replicates {} vs changed {} / {}", d(0, 1), d(0, 2), d(1, 2));
        // the dendrogram joins the replicates first
        assert_eq!((cmp.dendrogram[0].a, cmp.dendrogram[0].b), (0, 1));
        let ab = cmp.pairs.iter().find(|t| (t.a, t.b) == (0, 1)).unwrap();
        let ac = cmp.pairs.iter().find(|t| (t.a, t.b) == (0, 2)).unwrap();
        let bc = cmp.pairs.iter().find(|t| (t.a, t.b) == (1, 2)).unwrap();
        assert!(ac.p_holm < 0.05 && bc.p_holm < 0.05 && ab.p_holm > 0.05, "{:?}", cmp.pairs);
        assert_eq!(cmp.n, vec![2 * per; 3]);
        // unlabelled points are left out; an empty partition is an error, not a silent zero
        let mut some = label.clone();
        some[0] = None;
        assert_eq!(compare_partitions(&ce, &some, &names).unwrap().n[0], 2 * per - 1);
        let two: Vec<Option<usize>> = (0..n).map(|i| Some(i % 2)).collect();
        assert!(compare_partitions(&ce, &two, &names).unwrap_err().contains("'C'"));
    }

    #[test]
    fn umap_cross_entropy_is_lower_for_a_map_that_keeps_neighbours_together() {
        let x = blobs(&[[0.0; 5], [8.0, 0.0, 0.0, 0.0, 0.0]], 80, 1.0, 21);
        let n = 160;
        let g = crate::umap::fuzzy_graph(&x, n, 5, 15).unwrap();
        let (a, b) = crate::umap::find_ab(0.1, 1.0).unwrap();
        // good map: first two data coordinates; bad map: random positions
        let good: Vec<f64> = (0..n).flat_map(|i| [x[i * 5], x[i * 5 + 1]]).collect();
        let mut rng = Rng::new(22);
        let bad: Vec<f64> = (0..n * 2).map(|_| 8.0 * gauss(&mut rng)).collect();
        let mean = |y: &[f64]| umap_point_cross_entropy(&g, y, 2, a, b).unwrap().iter().sum::<f64>() / n as f64;
        assert!(mean(&good) < mean(&bad));
        assert!(umap_point_cross_entropy(&g, &good[..10], 2, a, b).is_err());
    }

    #[test]
    fn neighbour_share_marks_the_region_only_one_group_occupies() {
        // population 1 is shared by both groups; population 2 exists only in group 1
        let mut x = blobs(&[[0.0; 5]], 120, 1.0, 31);
        x.extend(blobs(&[[20.0, 0.0, 0.0, 0.0, 0.0]], 60, 1.0, 32));
        let n = 180;
        let group: Vec<Option<usize>> = (0..n).map(|i| if i >= 120 { Some(1) } else if i % 3 == 0 { None } else { Some(i % 2) }).collect();
        let k = 15;
        let nb = crate::graphcluster::knn(&x, n, 5, k).unwrap();
        let r = neighbour_group_share(&nb, n, k, &group, 0, 1).unwrap();
        assert!((120..180).all(|i| r.share[i] == Some(1.0)), "the private region is all group 1");
        let shared: Vec<f64> = (0..120).filter_map(|i| r.share[i]).collect();
        let mean = shared.iter().sum::<f64>() / shared.len() as f64;
        assert!(mean > 0.3 && mean < 0.7, "the shared region is mixed: {mean}");
        assert!((0..120).filter(|i| i % 3 == 0).all(|i| r.share[i].is_none()), "cells of neither group get no score");
        assert!(r.expected > 0.5, "group 1 contributes more cells, so an even mix is above one half: {}", r.expected);
        assert!(neighbour_group_share(&nb, n, k, &group, 0, 0).is_err() && neighbour_group_share(&nb, n, k, &group, 0, 7).is_err());
    }

    #[test]
    fn permanova_finds_grouped_samples_and_not_shuffled_ones() {
        // six samples on a line: group 0 near 0, group 1 near 10
        let pos = [0.0, 0.4, 0.9, 10.0, 10.3, 10.8];
        let n = pos.len();
        let dist: Vec<f64> = (0..n * n).map(|k| (pos[k / n] - pos[k % n] as f64).abs()).collect();
        let res = permanova(&dist, n, &[0, 0, 0, 1, 1, 1], 999, 1).unwrap();
        // only 2 of the 20 distinct splits reproduce the observed F, so p is about 0.1 at best
        assert!(res.pseudo_f > 100.0 && res.r2 > 0.98 && res.p <= 0.15, "{res:?}");
        let mixed = permanova(&dist, n, &[0, 1, 0, 1, 0, 1], 999, 1).unwrap();
        assert!(mixed.p > 0.5 && mixed.pseudo_f < 1.0, "{mixed:?}");
        assert_eq!(permanova(&dist, n, &[0, 0, 0, 1, 1, 1], 999, 1).unwrap(), res, "seeded");
        assert!(permanova(&dist, n, &[0; 6], 99, 1).is_err() && permanova(&dist, n, &[0, 0, 0, 2, 2, 2], 99, 1).is_err());
    }
}
