//! HDBSCAN* density-based clustering (Campello, Moulavi & Sander 2013; McInnes, Healy & Astels 2017),
//! with GLOSH outlier scores (Campello, Moulavi, Zimek & Sander 2015).
//!
//! Pipeline, one function per stage so each can be checked on its own:
//!
//! 1. [`core_distances`]: distance from each point to its `min_samples`-th nearest neighbour, the point
//!    itself counting as the first (scikit-learn's convention; the `hdbscan` package does not count it).
//! 2. [`mutual_reachability_mst`]: minimum spanning tree of the mutual-reachability graph
//!    `d_mr(a, b) = max(core(a), core(b), |a - b|)`, by Prim's algorithm on the implicit dense graph:
//!    O(n^2 d) time and O(n) memory, comfortable up to ~20 000 points. The tree grows from point 0 and
//!    always adds the lowest-indexed point among equally near ones, so it is reproducible.
//! 3. [`single_linkage`]: the MST edges sorted by weight (stable, so equal weights keep MST order) and
//!    merged with a union-find into a scipy-style dendrogram.
//! 4. [`condense_tree`]: the dendrogram walked top-down; a split where both sides have at least
//!    `min_cluster_size` points gives birth to two clusters, otherwise the small side's points "fall out" of
//!    the cluster at that level. Levels are densities `lambda = 1 / distance`.
//! 5. [`from_single_linkage`]: cluster stability (excess of mass), selection by excess of mass or by leaf,
//!    optional `cluster_selection_epsilon`, labels, membership probabilities and GLOSH scores.
//!
//! Ties: mutual-reachability distances tie often (every edge whose weight is a core distance). A tie in the
//! dendrogram can decide which of two clusters a bridging point is assigned to. scikit-learn orders tied
//! MST edges with numpy's unstable quicksort, so its own output for such points is arbitrary; here the
//! order is the stable one, and the reference test pins scikit-learn to the same stable order.

use crate::graphcluster::knn;

/// How flat clusters are chosen from the condensed tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Selection {
    /// Excess of mass: the set of non-overlapping clusters with the largest total stability (the default).
    ExcessOfMass,
    /// The leaves of the condensed tree: many small, homogeneous clusters.
    Leaf,
}

#[derive(Debug, Clone)]
pub struct HdbscanParams {
    /// Smallest group of points that counts as a cluster (>= 2).
    pub min_cluster_size: usize,
    /// Neighbourhood size for the core distance, the point itself included; `None` = `min_cluster_size`.
    /// Larger values make the clustering more conservative (more points declared noise).
    pub min_samples: Option<usize>,
    pub selection: Selection,
    /// Clusters born at a distance below this are merged up to the cluster alive at this distance
    /// (0 = off). In the units of the data.
    pub cluster_selection_epsilon: f64,
    /// Allow the root (all points) to be the one selected cluster. Off by default because the root is
    /// otherwise always the single most stable "cluster" when there is no structure.
    pub allow_single_cluster: bool,
}

impl Default for HdbscanParams {
    fn default() -> Self {
        HdbscanParams { min_cluster_size: 5, min_samples: None, selection: Selection::ExcessOfMass, cluster_selection_epsilon: 0.0, allow_single_cluster: false }
    }
}

/// One merge of the single-linkage dendrogram (scipy format): nodes `< n` are points, node `n + i` is the
/// cluster made by merge `i`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Merge {
    pub left: usize,
    pub right: usize,
    pub distance: f64,
    pub size: usize,
}

/// One row of the condensed tree: `child` (a point `< n`, or a cluster `>= n`) leaves `parent` (a cluster;
/// the root is `n`) at density `lambda`; `size` is 1 for a point.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CondensedEdge {
    pub parent: usize,
    pub child: usize,
    pub lambda: f64,
    pub size: usize,
}

#[derive(Debug, Clone)]
pub struct Hdbscan {
    /// Cluster of each point, `None` = noise. Clusters are numbered in condensed-tree order (as scikit-learn does).
    pub labels: Vec<Option<u32>>,
    /// Membership strength in `[0, 1]`: the density at which the point leaves its cluster relative to the
    /// densest level of that cluster. 0 for noise.
    pub probabilities: Vec<f64>,
    /// GLOSH outlier score in `[0, 1]`: `1 - lambda(point) / lambda_max(subtree it falls out of)`; high = outlying.
    pub outlier_scores: Vec<f64>,
    pub n_clusters: usize,
    /// Stability (excess of mass) of each output cluster, indexed by label.
    pub stabilities: Vec<f64>,
    pub core_distances: Vec<f64>,
    pub condensed_tree: Vec<CondensedEdge>,
}

fn check_data(data: &[f64], n: usize, d: usize) -> Result<(), String> {
    if d == 0 || data.len() != n * d {
        return Err(format!("HDBSCAN input must be an n x d matrix (got {} values for n={n}, d={d})", data.len()));
    }
    if n < 2 {
        return Err("HDBSCAN needs at least two points".into());
    }
    if data.iter().any(|v| !v.is_finite()) {
        return Err("HDBSCAN input contains non-finite values (NaN or infinity); remove those events first".into());
    }
    Ok(())
}

/// Euclidean distance summed in coordinate order (so it is bit-identical to scikit-learn's KD-tree and
/// Prim distances, which keeps tie structure identical).
#[inline]
fn dist(a: &[f64], b: &[f64]) -> f64 {
    let mut s = 0.0;
    for c in 0..a.len() {
        let t = a[c] - b[c];
        s += t * t;
    }
    s.sqrt()
}

/// Distance from each point to its `min_samples`-th nearest neighbour, counting the point itself as the
/// first (so `min_samples = 1` gives all zeros).
pub fn core_distances(data: &[f64], n: usize, d: usize, min_samples: usize) -> Result<Vec<f64>, String> {
    check_data(data, n, d)?;
    if min_samples == 0 || min_samples > n {
        return Err(format!("min_samples={min_samples} must be between 1 and the number of points ({n})"));
    }
    if min_samples == 1 {
        return Ok(vec![0.0; n]);
    }
    let k = min_samples - 1;
    let nb = knn(data, n, d, k)?;
    Ok((0..n).map(|i| dist(&data[i * d..(i + 1) * d], &data[nb[i * k + k - 1] as usize * d..][..d])).collect())
}

/// Minimum spanning tree of the mutual-reachability graph, as `(in-tree point, new point, weight)` in the
/// order Prim's algorithm adds them (starting from point 0).
pub fn mutual_reachability_mst(data: &[f64], n: usize, d: usize, core: &[f64]) -> Result<Vec<(usize, usize, f64)>, String> {
    check_data(data, n, d)?;
    if core.len() != n {
        return Err("one core distance per point is needed".into());
    }
    let mut in_tree = vec![false; n];
    let mut min_reach = vec![f64::INFINITY; n];
    let mut source = vec![0usize; n];
    let mut mst = Vec::with_capacity(n - 1);
    let mut current = 0usize;
    for _ in 0..n - 1 {
        in_tree[current] = true;
        crate::cancel::here();
        let a = &data[current * d..(current + 1) * d];
        let core_a = core[current];
        let (mut best, mut best_j) = (f64::INFINITY, usize::MAX);
        for j in 0..n {
            if in_tree[j] {
                continue;
            }
            let mr = core_a.max(core[j]).max(dist(a, &data[j * d..(j + 1) * d]));
            // strict comparisons: the earliest source and the lowest index win ties
            if mr < min_reach[j] {
                min_reach[j] = mr;
                source[j] = current;
            }
            if min_reach[j] < best {
                best = min_reach[j];
                best_j = j;
            }
        }
        if best_j == usize::MAX {
            return Err("the distances between the points are too large to compute (or a core distance is not a number)".into());
        }
        mst.push((source[best_j], best_j, best));
        current = best_j;
    }
    Ok(mst)
}

/// Single-linkage dendrogram from spanning-tree edges over `n` points (any order; sorted stably here).
pub fn single_linkage(edges: &[(usize, usize, f64)], n: usize) -> Result<Vec<Merge>, String> {
    if n < 2 || edges.len() != n - 1 {
        return Err(format!("a spanning tree over {n} points has {} edges, got {}", n.saturating_sub(1), edges.len()));
    }
    if edges.iter().any(|e| e.0 >= n || e.1 >= n || e.2.is_nan()) {
        return Err("spanning-tree edge refers to a missing point or has a NaN weight".into());
    }
    let mut order: Vec<usize> = (0..edges.len()).collect();
    order.sort_by(|&a, &b| edges[a].2.partial_cmp(&edges[b].2).unwrap()); // stable
    // union-find whose roots are dendrogram node ids (points, then n, n+1, ... for each merge)
    let mut parent: Vec<usize> = (0..2 * n - 1).collect();
    let mut size = vec![1usize; 2 * n - 1];
    fn find(parent: &mut [usize], mut x: usize) -> usize {
        let mut root = x;
        while parent[root] != root {
            root = parent[root];
        }
        while parent[x] != root {
            let nx = parent[x];
            parent[x] = root;
            x = nx;
        }
        root
    }
    let mut out = Vec::with_capacity(n - 1);
    for (step, &e) in order.iter().enumerate() {
        let (u, v, w) = edges[e];
        let (a, b) = (find(&mut parent, u), find(&mut parent, v));
        if a == b {
            return Err("the edges do not form a spanning tree (a cycle was found)".into());
        }
        let node = n + step;
        size[node] = size[a] + size[b];
        out.push(Merge { left: a, right: b, distance: w, size: size[node] });
        parent[a] = node;
        parent[b] = node;
    }
    Ok(out)
}

/// Breadth-first order of the dendrogram below `from` (scipy node ids), left before right.
fn bfs_hierarchy(slt: &[Merge], n: usize, from: usize, out: &mut Vec<usize>) {
    out.clear();
    out.push(from);
    let mut head = 0;
    while head < out.len() {
        let x = out[head];
        head += 1;
        if x >= n {
            let m = slt[x - n];
            out.push(m.left);
            out.push(m.right);
        }
    }
}

/// Condensed cluster tree for `min_cluster_size`. Rows come in the order of a breadth-first walk of the
/// dendrogram; clusters are numbered `n` (root), `n+1`, ... in birth order, so a child always has a larger
/// id than its parent.
pub fn condense_tree(slt: &[Merge], min_cluster_size: usize) -> Vec<CondensedEdge> {
    let n = slt.len() + 1;
    let root = 2 * slt.len();
    let size_of = |x: usize| if x >= n { slt[x - n].size } else { 1 };
    let mut order = Vec::new();
    bfs_hierarchy(slt, n, root, &mut order);
    let mut relabel = vec![0usize; root + 1];
    relabel[root] = n;
    let mut next_label = n + 1;
    let mut ignore = vec![false; root + 1];
    let mut rows = Vec::with_capacity(n + 2 * n / min_cluster_size.max(1));
    let mut sub = Vec::new();
    // every point of the subtree below `x` leaves cluster `into` at `lambda`
    let mut fall_out = |x: usize, into: usize, lambda: f64, rows: &mut Vec<CondensedEdge>, ignore: &mut Vec<bool>| {
        bfs_hierarchy(slt, n, x, &mut sub);
        for &s in &sub {
            if s < n {
                rows.push(CondensedEdge { parent: into, child: s, lambda, size: 1 });
            }
            ignore[s] = true;
        }
    };
    for &node in &order {
        if node < n || ignore[node] {
            continue;
        }
        let m = slt[node - n];
        let lambda = if m.distance > 0.0 { 1.0 / m.distance } else { f64::INFINITY };
        let (lc, rc) = (size_of(m.left), size_of(m.right));
        let here = relabel[node];
        let (big_l, big_r) = (lc >= min_cluster_size, rc >= min_cluster_size);
        if big_l && big_r {
            for (child, cnt) in [(m.left, lc), (m.right, rc)] {
                relabel[child] = next_label;
                rows.push(CondensedEdge { parent: here, child: next_label, lambda, size: cnt });
                next_label += 1;
            }
        } else if !big_l && !big_r {
            fall_out(m.left, here, lambda, &mut rows, &mut ignore);
            fall_out(m.right, here, lambda, &mut rows, &mut ignore);
        } else if !big_l {
            relabel[m.right] = here; // the cluster continues as the big side
            fall_out(m.left, here, lambda, &mut rows, &mut ignore);
        } else {
            relabel[m.left] = here;
            fall_out(m.right, here, lambda, &mut rows, &mut ignore);
        }
    }
    rows
}

/// Clusters, probabilities and outlier scores from a single-linkage dendrogram over `n` points.
/// Useful on its own to re-cut the same tree with another `min_cluster_size` or selection without
/// recomputing distances. `params.min_samples` is not used here (it shaped the tree already), and the
/// result's `core_distances` is left empty (they cannot be recovered from the tree).
pub fn from_single_linkage(slt: &[Merge], params: &HdbscanParams) -> Result<Hdbscan, String> {
    check_params(params)?;
    if slt.is_empty() {
        return Err("the dendrogram is empty (HDBSCAN needs at least two points)".into());
    }
    let n = slt.len() + 1;
    let tree = condense_tree(slt, params.min_cluster_size);
    let root = n;
    let n_nodes = tree.iter().map(|r| r.parent.max(r.child)).max().unwrap_or(root).max(root) + 1;
    let n_cl = n_nodes - root; // cluster ids root..n_nodes

    let mut parent_of = vec![usize::MAX; n_nodes];
    let mut row_of_point = vec![usize::MAX; n];
    let mut birth = vec![0.0f64; n_cl];
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); n_cl];
    for (i, r) in tree.iter().enumerate() {
        parent_of[r.child] = r.parent;
        if r.child < n {
            row_of_point[r.child] = i;
        } else {
            birth[r.child - root] = r.lambda;
            children[r.parent - root].push(r.child);
        }
    }
    // stability (excess of mass): sum over rows of (lambda_leave - lambda_birth(parent)) * size
    let mut stability = vec![0.0f64; n_cl];
    // densest level reached directly inside each cluster (rows whose parent it is)
    let mut death = vec![0.0f64; n_cl];
    for r in &tree {
        let p = r.parent - root;
        // identical events: born and gone at infinite density, which adds nothing (infinity - infinity is no number)
        if r.lambda > birth[p] {
            stability[p] += (r.lambda - birth[p]) * r.size as f64;
        }
        if r.lambda > death[p] {
            death[p] = r.lambda;
        }
    }
    let raw_stability = stability.clone();

    // candidate clusters: all but the root unless a single cluster is allowed
    let first = if params.allow_single_cluster { root } else { root + 1 };
    let mut is_cluster = vec![false; n_cl];
    for c in first..n_nodes {
        is_cluster[c - root] = true;
    }
    let descendants = |c: usize, out: &mut Vec<usize>| {
        out.clear();
        out.push(c);
        let mut h = 0;
        while h < out.len() {
            let x = out[h];
            h += 1;
            out.extend_from_slice(&children[x - root]);
        }
    };
    let mut buf = Vec::new();
    let has_splits = n_cl > 1;
    let epsilon = params.cluster_selection_epsilon;
    // distance at which a cluster is born (inverse of its birth density)
    let birth_dist = |c: usize| 1.0 / birth[c - root];
    let epsilon_search = |leaves: &[usize], buf: &mut Vec<usize>| -> Vec<usize> {
        let mut selected = Vec::new();
        let mut processed = vec![false; n_cl];
        for &leaf in leaves {
            if birth_dist(leaf) < epsilon {
                if !processed[leaf - root] {
                    // climb to the cluster that is alive at distance epsilon
                    let mut c = leaf;
                    let up = loop {
                        let p = parent_of[c];
                        if p == root {
                            break if params.allow_single_cluster { root } else { c };
                        }
                        if birth_dist(p) > epsilon {
                            break p;
                        }
                        c = p;
                    };
                    selected.push(up);
                    descendants(up, buf);
                    for &s in &buf[1..] {
                        processed[s - root] = true;
                    }
                }
            } else {
                selected.push(leaf);
            }
        }
        // a cluster born exactly at epsilon can be picked beside the one above it: keep the upper one only
        let all = selected.clone();
        selected.retain(|&c| {
            let mut p = parent_of[c];
            while p != usize::MAX {
                if all.contains(&p) {
                    return false;
                }
                p = parent_of[p];
            }
            true
        });
        selected
    };

    match params.selection {
        Selection::ExcessOfMass => {
            // children have larger ids than parents, so descending ids is bottom-up
            for c in (first..n_nodes).rev() {
                let sub: f64 = children[c - root].iter().map(|&ch| stability[ch - root]).sum();
                if sub > stability[c - root] {
                    is_cluster[c - root] = false;
                    stability[c - root] = sub;
                } else {
                    descendants(c, &mut buf);
                    for &s in &buf[1..] {
                        is_cluster[s - root] = false;
                    }
                }
            }
            if epsilon != 0.0 && has_splits {
                let eom: Vec<usize> = (root..n_nodes).filter(|&c| is_cluster[c - root]).collect();
                let selected = if eom == [root] { if params.allow_single_cluster { eom } else { vec![] } } else { epsilon_search(&eom, &mut buf) };
                is_cluster.iter_mut().for_each(|x| *x = false);
                for c in selected {
                    if c >= first {
                        is_cluster[c - root] = true;
                    }
                }
            }
        }
        Selection::Leaf => {
            let leaves: Vec<usize> = if has_splits { (root + 1..n_nodes).filter(|&c| children[c - root].is_empty()).collect() } else { vec![] };
            let selected = if epsilon != 0.0 { epsilon_search(&leaves, &mut buf) } else { leaves };
            is_cluster.iter_mut().for_each(|x| *x = false);
            for c in selected {
                if c >= first {
                    is_cluster[c - root] = true;
                }
            }
        }
    }

    let clusters: Vec<usize> = (root..n_nodes).filter(|&c| is_cluster[c - root]).collect();
    let mut label_of = vec![u32::MAX; n_cl];
    for (k, &c) in clusters.iter().enumerate() {
        label_of[c - root] = k as u32;
    }
    let only_root = clusters == [root];
    // for a lone root cluster, points that leave it before its densest direct split are noise
    let root_threshold = if epsilon != 0.0 { 1.0 / epsilon } else { tree.iter().filter(|r| r.parent == root).map(|r| r.lambda).fold(f64::NEG_INFINITY, f64::max) };

    let mut labels = vec![None; n];
    let mut prob = vec![0.0; n];
    for p in 0..n {
        let row = tree[row_of_point[p]];
        // nearest selected cluster above the point
        let mut c = row.parent;
        let mut found = None;
        loop {
            if is_cluster[c - root] && c != root {
                found = Some(c);
                break;
            }
            if c == root {
                if only_root && params.allow_single_cluster && row.lambda >= root_threshold {
                    found = Some(root);
                }
                break;
            }
            c = parent_of[c];
        }
        if let Some(c) = found {
            labels[p] = Some(label_of[c - root]);
            let max_lambda = death[c - root];
            prob[p] = if max_lambda == 0.0 || row.lambda.is_infinite() { 1.0 } else { row.lambda.min(max_lambda) / max_lambda };
        }
    }

    // GLOSH: compare each point with the densest point anywhere in the subtree it falls out of
    let mut sub_max = death.clone();
    for c in (root + 1..n_nodes).rev() {
        let p = parent_of[c] - root;
        if sub_max[c - root] > sub_max[p] {
            sub_max[p] = sub_max[c - root];
        }
    }
    let outlier: Vec<f64> = (0..n)
        .map(|p| {
            let row = tree[row_of_point[p]];
            let lmax = sub_max[row.parent - root];
            if row.lambda.is_infinite() || lmax == 0.0 {
                0.0
            } else if lmax.is_infinite() {
                1.0
            } else {
                (lmax - row.lambda) / lmax
            }
        })
        .collect();
    let stabilities: Vec<f64> = clusters.iter().map(|&c| raw_stability[c - root]).collect();
    Ok(Hdbscan { n_clusters: stabilities.len(), labels, probabilities: prob, outlier_scores: outlier, stabilities, core_distances: Vec::new(), condensed_tree: tree })
}

fn check_params(p: &HdbscanParams) -> Result<(), String> {
    if p.min_cluster_size < 2 {
        return Err(format!("min_cluster_size must be at least 2 (got {})", p.min_cluster_size));
    }
    if !(p.cluster_selection_epsilon.is_finite() && p.cluster_selection_epsilon >= 0.0) {
        return Err("cluster_selection_epsilon must be a finite distance >= 0".into());
    }
    Ok(())
}

/// HDBSCAN* on an `n x d` row-major matrix (Euclidean distance).
pub fn hdbscan(data: &[f64], n: usize, d: usize, params: &HdbscanParams) -> Result<Hdbscan, String> {
    check_data(data, n, d)?;
    check_params(params)?;
    let ms = params.min_samples.unwrap_or(params.min_cluster_size);
    if ms == 0 || ms > n {
        return Err(format!("min_samples={ms} must be between 1 and the number of points ({n})"));
    }
    let core = core_distances(data, n, d, ms)?;
    let mst = mutual_reachability_mst(data, n, d, &core)?;
    let slt = single_linkage(&mst, n)?;
    let mut out = from_single_linkage(&slt, params)?;
    out.core_distances = core;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    fn normal(r: &mut Rng) -> f64 {
        let (u, v) = (r.next_f64().max(1e-300), r.next_f64());
        (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
    }

    /// two tight 2-D blobs of 100 points and one far outlier (index 200)
    fn blobs() -> Vec<f64> {
        let mut r = Rng::new(5);
        let mut x = Vec::new();
        for i in 0..200 {
            let c = if i < 100 { 0.0 } else { 20.0 };
            x.extend([c + normal(&mut r), normal(&mut r)]);
        }
        x.extend([10.0, 40.0]);
        x
    }

    #[test]
    fn two_blobs_and_an_outlier() {
        let x = blobs();
        let h = hdbscan(&x, 201, 2, &HdbscanParams { min_cluster_size: 10, ..Default::default() }).unwrap();
        assert_eq!(h.n_clusters, 2);
        let a = h.labels[0].unwrap();
        assert!(h.labels[..100].iter().filter(|l| **l == Some(a)).count() >= 90);
        assert!(h.labels[100..200].iter().all(|l| *l != Some(a)));
        assert_eq!(h.labels[200], None, "the far point is noise");
        assert_eq!(h.probabilities[200], 0.0);
        let top = h.outlier_scores.iter().cloned().fold(0.0, f64::max);
        assert_eq!(h.outlier_scores[200], top, "the far point has the highest GLOSH score");
        assert!(h.probabilities.iter().chain(&h.outlier_scores).all(|v| (0.0..=1.0).contains(v)));
        assert!(h.stabilities.iter().all(|s| *s > 0.0));
    }

    #[test]
    fn the_condensed_tree_accounts_for_every_point_once() {
        let x = blobs();
        let core = core_distances(&x, 201, 2, 5).unwrap();
        let mst = mutual_reachability_mst(&x, 201, 2, &core).unwrap();
        let slt = single_linkage(&mst, 201).unwrap();
        assert_eq!(slt.last().unwrap().size, 201);
        assert!(slt.windows(2).all(|w| w[0].distance <= w[1].distance));
        let t = condense_tree(&slt, 10);
        let mut seen = vec![0; 201];
        for r in &t {
            if r.child < 201 {
                seen[r.child] += 1;
            } else {
                assert!(r.child > r.parent && r.size >= 10);
            }
        }
        assert!(seen.iter().all(|&s| s == 1));
    }

    #[test]
    fn core_distance_counts_the_point_itself() {
        let x = [0.0, 1.0, 3.0, 7.0];
        assert_eq!(core_distances(&x, 4, 1, 1).unwrap(), vec![0.0; 4]);
        assert_eq!(core_distances(&x, 4, 1, 2).unwrap(), vec![1.0, 1.0, 2.0, 4.0]);
        assert_eq!(core_distances(&x, 4, 1, 3).unwrap(), vec![3.0, 2.0, 3.0, 6.0]);
    }

    #[test]
    fn mst_total_weight_matches_a_brute_force_kruskal() {
        let mut r = Rng::new(2);
        let (n, d) = (120, 3);
        let x: Vec<f64> = (0..n * d).map(|_| r.next_f64()).collect();
        let core = core_distances(&x, n, d, 4).unwrap();
        let mst = mutual_reachability_mst(&x, n, d, &core).unwrap();
        let mut all = Vec::new();
        for i in 0..n {
            for j in i + 1..n {
                all.push((core[i].max(core[j]).max(dist(&x[i * d..][..d], &x[j * d..][..d])), i, j));
            }
        }
        all.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
        let mut comp: Vec<usize> = (0..n).collect();
        let mut total = 0.0;
        for (w, i, j) in all {
            let (a, b) = (comp[i], comp[j]);
            if a != b {
                total += w;
                comp.iter_mut().for_each(|c| if *c == b { *c = a });
            }
        }
        let ours: f64 = mst.iter().map(|e| e.2).sum();
        assert!((ours - total).abs() < 1e-9, "{ours} vs {total}");
    }

    #[test]
    fn leaf_selection_never_gives_fewer_clusters_and_single_cluster_rules_hold() {
        let x = blobs();
        let eom = hdbscan(&x, 201, 2, &HdbscanParams { min_cluster_size: 5, ..Default::default() }).unwrap();
        let leaf = hdbscan(&x, 201, 2, &HdbscanParams { min_cluster_size: 5, selection: Selection::Leaf, ..Default::default() }).unwrap();
        assert!(leaf.n_clusters >= eom.n_clusters);
        // one Gaussian blob: without allow_single_cluster the root cannot be chosen
        let mut r = Rng::new(9);
        let one: Vec<f64> = (0..400).map(|_| normal(&mut r)).collect();
        let s = hdbscan(&one, 200, 2, &HdbscanParams { min_cluster_size: 150, allow_single_cluster: true, ..Default::default() }).unwrap();
        assert_eq!(s.n_clusters, 1);
        let ns = hdbscan(&one, 200, 2, &HdbscanParams { min_cluster_size: 150, ..Default::default() }).unwrap();
        assert_eq!(ns.n_clusters, 0);
        assert!(ns.labels.iter().all(|l| l.is_none()));
    }

    #[test]
    fn epsilon_merges_clusters_closer_than_it() {
        // two sub-blobs 3 apart inside one group, another group 30 away
        let mut r = Rng::new(4);
        let mut x = Vec::new();
        for i in 0..300 {
            let c = [0.0, 3.0, 30.0][i % 3];
            x.extend([c + 0.3 * normal(&mut r), 0.3 * normal(&mut r)]);
        }
        let p = HdbscanParams { min_cluster_size: 20, ..Default::default() };
        assert_eq!(hdbscan(&x, 300, 2, &p).unwrap().n_clusters, 3);
        let merged = hdbscan(&x, 300, 2, &HdbscanParams { cluster_selection_epsilon: 5.0, ..p }).unwrap();
        assert_eq!(merged.n_clusters, 2);
    }

    #[test]
    fn bad_input_is_refused_in_plain_words() {
        assert!(hdbscan(&[1.0, 2.0], 1, 2, &HdbscanParams::default()).is_err());
        assert!(hdbscan(&[1.0, f64::NAN, 2.0, 3.0], 2, 2, &HdbscanParams::default()).is_err());
        assert!(hdbscan(&[1.0, 2.0, 3.0], 3, 1, &HdbscanParams { min_cluster_size: 1, ..Default::default() }).is_err());
        assert!(hdbscan(&[1.0, 2.0, 3.0], 3, 1, &HdbscanParams { min_samples: Some(4), min_cluster_size: 2, ..Default::default() }).is_err());
        assert!(hdbscan(&[1.0, 2.0, 3.0], 3, 1, &HdbscanParams { cluster_selection_epsilon: -1.0, min_cluster_size: 2, ..Default::default() }).is_err());
        assert!(single_linkage(&[(0, 1, 1.0), (1, 0, 2.0)], 3).is_err());
    }
}
