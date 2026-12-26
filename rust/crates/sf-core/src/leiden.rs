//! Leiden community detection (Traag, Waltman & van Eck 2019, Sci Rep 9:5233), written from the paper.
//!
//! Louvain (in [`crate::graphcluster`]) can leave a community internally disconnected: a node that held it
//! together moves elsewhere, and once communities are aggregated nothing can split them again. Leiden adds a
//! refinement phase between moving and aggregating, and that is what guarantees connected communities.
//! One iteration is:
//!
//! 1. **Fast local moving.** Every node is put in a queue (random order). A node is popped and moved to the
//!    neighbouring (or an empty) community with the largest strict gain in quality; when it moves, its
//!    neighbours outside its new community are queued again. Ends when the queue is empty.
//! 2. **Refinement.** Inside each community `S` the refined partition starts from singletons. Only
//!    *well-connected* nodes are visited (`E(v, S-v) >= r w_v (W_S - w_v)`), in random order, and only while
//!    still alone; such a node joins a well-connected refined subcommunity `C` of `S`
//!    (`E(C, S-C) >= r W_C (W_S - W_C)`) with a gain `>= 0`, chosen at random with probability
//!    `~ exp(gain / theta)`, theta = 0.01 (staying alone, gain 0, is one of the choices). Merges only happen
//!    along edges, so every refined subcommunity is connected.
//! 3. **Aggregation** of the *refined* partition into super-nodes, with the unrefined partition as the starting
//!    assignment on the aggregate graph. Steps 1-3 repeat until local moving leaves every node alone; the
//!    communities are then single super-nodes, each a connected refined subcommunity.
//!
//! Iterations are repeated from the previous partition until one changes nothing (or `max_iterations`).
//!
//! Quality, with `e_c` = internal edge weight (each edge once) and `W_c` = community weight:
//! * modularity: `Q = sum_c [ e_c / m - gamma (K_c / 2m)^2 ]` (node weight = degree, igraph's definition);
//! * CPM (constant Potts model): `H = sum_c [ e_c - gamma n_c (n_c - 1) / 2 ]` (node weight = 1).
//!
//! Both are optimised in the common form `sum_c [e_c - r W_c^2 / 2]` (up to a constant), with `r = gamma / 2m`
//! for modularity and `r = gamma` for CPM; gains (and the randomness scale theta) are in edge-weight units.
//! Randomness comes from [`crate::rng::Rng`]: the same seed gives the same partition.

use crate::graphcluster::{jaccard_graph, Graph};
use crate::rng::Rng;
use std::collections::VecDeque;

/// Randomness of the refinement merge choice (the paper's theta).
pub const THETA: f64 = 0.01;

/// Safety cap when `max_iterations` is `None`: quality strictly rises whenever the partition changes, so the
/// loop ends on its own; the cap only guards against floating-point ping-pong.
const MAX_ITERATIONS_CAP: usize = 1000;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Quality {
    /// Newman-Girvan modularity with a resolution `gamma` (1 = classic modularity; larger = smaller communities).
    Modularity { resolution: f64 },
    /// Constant Potts model: a community is worth keeping when its internal density exceeds `resolution`.
    Cpm { resolution: f64 },
}

impl Quality {
    fn resolution(&self) -> f64 {
        match *self {
            Quality::Modularity { resolution } | Quality::Cpm { resolution } => resolution,
        }
    }
}

#[derive(Debug, Clone)]
pub struct LeidenResult {
    /// Community of each node, numbered by size (largest = 0; equal sizes by lowest node index).
    pub labels: Vec<u32>,
    pub n_communities: usize,
    /// Quality of `labels` under the requested function (normalised modularity, or CPM).
    pub quality: f64,
    /// Leiden iterations run (the last one changed nothing unless `max_iterations` stopped it).
    pub iterations: usize,
}

/// Working graph: CSR adjacency without self-loops, plus the internal weight folded into each node.
#[derive(Clone)]
struct Level {
    n: usize,
    off: Vec<usize>,
    nbr: Vec<u32>,
    w: Vec<f64>,
    /// weight of the edges inside each (super-)node, each edge once
    self_w: Vec<f64>,
    /// degree (modularity) or number of original nodes (CPM)
    node_w: Vec<f64>,
}

impl Level {
    #[inline]
    fn edges(&self, v: usize) -> impl Iterator<Item = (usize, f64)> + '_ {
        (self.off[v]..self.off[v + 1]).map(move |e| (self.nbr[e] as usize, self.w[e]))
    }

    fn from_graph(g: &Graph, quality: Quality) -> Result<Level, String> {
        let n = g.n;
        let mut off = Vec::with_capacity(n + 1);
        off.push(0);
        let (mut nbr, mut w) = (Vec::new(), Vec::new());
        for (i, a) in g.adj.iter().enumerate() {
            for &(j, wt) in a {
                if j as usize == i {
                    return Err(format!("node {i} has a self-loop; Leiden needs a graph without self-loops"));
                }
                if !(wt.is_finite() && wt >= 0.0) {
                    return Err(format!("edge {i}-{j} has weight {wt}; weights must be finite and >= 0"));
                }
                if wt > 0.0 {
                    nbr.push(j);
                    w.push(wt);
                }
            }
            off.push(nbr.len());
        }
        let node_w = match quality {
            Quality::Modularity { .. } => (0..n).map(|v| w[off[v]..off[v + 1]].iter().sum()).collect(),
            Quality::Cpm { .. } => vec![1.0; n],
        };
        Ok(Level { n, off, nbr, w, self_w: vec![0.0; n], node_w })
    }

    fn total_weight(&self) -> f64 {
        self.w.iter().sum::<f64>() / 2.0 + self.self_w.iter().sum::<f64>()
    }
}

fn check(quality: Quality) -> Result<(), String> {
    let r = quality.resolution();
    if !(r.is_finite() && r >= 0.0) {
        return Err(format!("resolution must be a finite number >= 0 (got {r})"));
    }
    Ok(())
}

/// Graph from an undirected edge list over nodes `0..n`; parallel edges are summed, zero weights dropped.
fn graph_from_edges(n: usize, edges: &[(u32, u32, f64)]) -> Result<Graph, String> {
    for &(i, j, w) in edges {
        if i as usize >= n || j as usize >= n {
            return Err(format!("edge {i}-{j} refers to a node outside 0..{n}"));
        }
        if i == j {
            return Err(format!("edge {i}-{j} is a self-loop; Leiden needs a graph without self-loops"));
        }
        if !(w.is_finite() && w >= 0.0) {
            return Err(format!("edge {i}-{j} has weight {w}; weights must be finite and >= 0"));
        }
    }
    Ok(Graph::from_edges(n, edges.iter().filter(|e| e.2 > 0.0).map(|&(i, j, w)| (i as usize, j as usize, w))))
}

/// Phase 1: queue-based local moving. `comm` holds ids `< n`. Returns whether any node moved.
fn fast_move(g: &Level, comm: &mut [usize], r: f64, eps: f64, rng: &mut Rng) -> bool {
    let n = g.n;
    let mut tot = vec![0.0f64; n];
    let mut size = vec![0usize; n];
    for v in 0..n {
        tot[comm[v]] += g.node_w[v];
        size[comm[v]] += 1;
    }
    let mut empty: Vec<usize> = (0..n).filter(|&c| size[c] == 0).collect();
    let mut order: Vec<usize> = (0..n).collect();
    for i in (1..n).rev() {
        order.swap(i, rng.below(i + 1));
    }
    let mut queue: VecDeque<usize> = order.into();
    let mut queued = vec![true; n];
    let mut link = vec![0.0f64; n];
    let mut seen = vec![false; n];
    let mut touched: Vec<usize> = Vec::new();
    let mut moved_any = false;
    while let Some(v) = queue.pop_front() {
        queued[v] = false;
        let old = comm[v];
        let wv = g.node_w[v];
        touched.clear();
        for (u, wt) in g.edges(v) {
            let c = comm[u];
            if !seen[c] {
                seen[c] = true;
                touched.push(c);
            }
            link[c] += wt;
        }
        tot[old] -= wv;
        size[old] -= 1;
        // gain of joining c (relative to being alone) = E(v, c) - r w_v W_c ; staying wins ties
        let mut best = old;
        let mut best_gain = link[old] - r * wv * tot[old];
        for &c in &touched {
            if c != old {
                let gain = link[c] - r * wv * tot[c];
                if gain > best_gain + eps {
                    best = c;
                    best_gain = gain;
                }
            }
        }
        if size[old] > 0 && 0.0 > best_gain + eps {
            best = empty.pop().expect("a node leaving a shared community frees no id, but n ids exist for n nodes");
        }
        tot[best] += wv;
        size[best] += 1;
        comm[v] = best;
        if size[old] == 0 && best != old {
            empty.push(old);
        }
        if best != old {
            moved_any = true;
            for (u, _) in g.edges(v) {
                if !queued[u] && comm[u] != best {
                    queued[u] = true;
                    queue.push_back(u);
                }
            }
        }
        for &c in &touched {
            link[c] = 0.0;
            seen[c] = false;
        }
    }
    moved_any
}

/// Phase 2: refinement of each community of `comm` (paper's MergeNodesSubset). `greedy` drops the random
/// choice and the option to stay alone (used only if a random pass merged nothing at all, which would
/// otherwise stall the aggregation).
fn refine(g: &Level, comm: &[usize], r: f64, eps: f64, rng: &mut Rng, greedy: bool) -> Vec<usize> {
    let n = g.n;
    let mut members: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut comm_w = vec![0.0f64; n];
    for v in 0..n {
        members[comm[v]].push(v);
        comm_w[comm[v]] += g.node_w[v];
    }
    // E(v, S - v): weight from v to the rest of its community
    let ext_v: Vec<f64> = (0..n).map(|v| g.edges(v).filter(|&(u, _)| comm[u] == comm[v]).map(|e| e.1).sum()).collect();
    let mut refc: Vec<usize> = (0..n).collect();
    let mut ref_w = g.node_w.clone();
    let mut ref_ext = ext_v.clone();
    let mut ref_size = vec![1usize; n];
    let mut link = vec![0.0f64; n];
    let mut seen = vec![false; n];
    let mut touched: Vec<usize> = Vec::new();
    let mut cand: Vec<(usize, f64)> = Vec::new();
    for s in 0..n {
        if members[s].len() < 2 {
            continue;
        }
        let ws = comm_w[s];
        let mut well: Vec<usize> = members[s].iter().copied().filter(|&v| ext_v[v] + eps >= r * g.node_w[v] * (ws - g.node_w[v])).collect();
        for i in (1..well.len()).rev() {
            well.swap(i, rng.below(i + 1));
        }
        for &v in &well {
            if ref_size[refc[v]] != 1 {
                continue; // already merged with something
            }
            let own = refc[v];
            let wv = g.node_w[v];
            touched.clear();
            for (u, wt) in g.edges(v) {
                if comm[u] == s && refc[u] != own {
                    let c = refc[u];
                    if !seen[c] {
                        seen[c] = true;
                        touched.push(c);
                    }
                    link[c] += wt;
                }
            }
            cand.clear();
            for &c in &touched {
                let well_connected = ref_ext[c] + eps >= r * ref_w[c] * (ws - ref_w[c]);
                let gain = link[c] - r * wv * ref_w[c];
                if well_connected && gain >= -eps {
                    cand.push((c, gain));
                }
            }
            let target = if cand.is_empty() {
                None
            } else if greedy {
                let mut b = cand[0];
                for &x in &cand[1..] {
                    if x.1 > b.1 {
                        b = x;
                    }
                }
                Some(b.0)
            } else {
                // Pr(C) ~ exp(gain / theta), staying alone (gain 0) included; shifted by the max for stability
                let top = cand.iter().map(|x| x.1).fold(0.0f64, f64::max);
                let stay = (-top / THETA).exp();
                let total: f64 = stay + cand.iter().map(|x| ((x.1 - top) / THETA).exp()).sum::<f64>();
                let mut pick = rng.next_f64() * total;
                let mut chosen = None;
                if pick >= stay {
                    pick -= stay;
                    for &(c, gain) in &cand {
                        let p = ((gain - top) / THETA).exp();
                        chosen = Some(c);
                        if pick < p {
                            break;
                        }
                        pick -= p;
                    }
                }
                chosen
            };
            if let Some(c) = target {
                // E(C + v, S - C - v) = E(C, S - C) + E(v, S - v) - 2 E(v, C)
                ref_ext[c] = ref_ext[c] + ext_v[v] - 2.0 * link[c];
                ref_w[c] += wv;
                ref_size[c] += 1;
                ref_size[own] = 0;
                refc[v] = c;
            }
            for &c in &touched {
                link[c] = 0.0;
                seen[c] = false;
            }
        }
    }
    refc
}

/// Dense renumbering in order of first appearance; returns (labels, count).
fn renumber(labels: &[usize]) -> (Vec<usize>, usize) {
    let top = labels.iter().max().map_or(0, |m| m + 1);
    if top > 4 * labels.len() + 1024 {
        // labels from elsewhere can be any number: no table as long as the largest one
        let mut map = std::collections::HashMap::new();
        let out = labels.iter().map(|&c| { let n = map.len(); *map.entry(c).or_insert(n) }).collect();
        return (out, map.len());
    }
    let mut map = vec![usize::MAX; top];
    let mut next = 0;
    let out = labels
        .iter()
        .map(|&c| {
            if map[c] == usize::MAX {
                map[c] = next;
                next += 1;
            }
            map[c]
        })
        .collect();
    (out, next)
}

/// Phase 3: one super-node per refined community. Returns the aggregate graph, the node -> super-node map
/// and the unrefined partition carried onto the super-nodes.
fn aggregate(g: &Level, refined: &[usize], comm: &[usize]) -> (Level, Vec<usize>, Vec<usize>) {
    let (map, nn) = renumber(refined);
    let mut members: Vec<Vec<usize>> = vec![Vec::new(); nn];
    for v in 0..g.n {
        members[map[v]].push(v);
    }
    let mut off = Vec::with_capacity(nn + 1);
    off.push(0);
    let (mut nbr, mut w) = (Vec::new(), Vec::new());
    let mut self_w = vec![0.0f64; nn];
    let mut node_w = vec![0.0f64; nn];
    let mut acc = vec![0.0f64; nn];
    let mut seen = vec![false; nn];
    let mut touched: Vec<usize> = Vec::new();
    for a in 0..nn {
        touched.clear();
        for &v in &members[a] {
            node_w[a] += g.node_w[v];
            self_w[a] += g.self_w[v];
            for (u, wt) in g.edges(v) {
                let b = map[u];
                if b == a {
                    self_w[a] += wt / 2.0; // each internal edge is seen from both ends
                } else {
                    if !seen[b] {
                        seen[b] = true;
                        touched.push(b);
                    }
                    acc[b] += wt;
                }
            }
        }
        for &b in &touched {
            nbr.push(b as u32);
            w.push(acc[b]);
            acc[b] = 0.0;
            seen[b] = false;
        }
        off.push(nbr.len());
    }
    let carried: Vec<usize> = (0..nn).map(|a| comm[members[a][0]]).collect();
    let (carried, _) = renumber(&carried);
    (Level { n: nn, off, nbr, w, self_w, node_w }, map, carried)
}

/// One full Leiden iteration from the partition `init` of the base graph.
fn iterate(base: &Level, init: &[usize], r: f64, eps: f64, rng: &mut Rng) -> Vec<usize> {
    let mut owned: Option<Level> = None;
    let mut comm = renumber(init).0;
    let mut node_of: Vec<usize> = (0..base.n).collect();
    loop {
        crate::cancel::here();
        let g: &Level = owned.as_ref().unwrap_or(base);
        fast_move(g, &mut comm, r, eps, rng);
        let (dense, nc) = renumber(&comm);
        comm = dense;
        if nc == g.n {
            break; // every community is one super-node: connected by construction
        }
        let mut refined = refine(g, &comm, r, eps, rng, false);
        if renumber(&refined).1 == g.n {
            refined = refine(g, &comm, r, eps, rng, true);
            if renumber(&refined).1 == g.n {
                break; // nothing can merge (only possible at resolution 0); split_disconnected tidies up
            }
        }
        let (next, map, carried) = aggregate(g, &refined, &comm);
        for x in node_of.iter_mut() {
            *x = map[*x];
        }
        comm = carried;
        owned = Some(next);
    }
    node_of.iter().map(|&a| comm[a]).collect()
}

/// Splits any community that is not connected in `g` into its connected components. Leiden's own phases
/// never produce one; this keeps the guarantee unconditional (e.g. at resolution 0, where joining two
/// unconnected groups costs nothing). Splitting never lowers either quality for resolution >= 0.
fn split_disconnected(g: &Level, labels: &[usize]) -> (Vec<usize>, usize) {
    let n = g.n;
    let mut out = vec![usize::MAX; n];
    let mut next = 0;
    let mut stack = Vec::new();
    let mut first_of = vec![usize::MAX; labels.iter().max().map_or(0, |m| m + 1)];
    let mut extra = 0;
    for s in 0..n {
        if out[s] != usize::MAX {
            continue;
        }
        if first_of[labels[s]] == usize::MAX {
            first_of[labels[s]] = next;
        } else {
            extra += 1;
        }
        out[s] = next;
        stack.push(s);
        while let Some(v) = stack.pop() {
            for (u, _) in g.edges(v) {
                if out[u] == usize::MAX && labels[u] == labels[s] {
                    out[u] = next;
                    stack.push(u);
                }
            }
        }
        next += 1;
    }
    (out, extra)
}

fn quality_value(g: &Level, labels: &[usize], quality: Quality) -> f64 {
    let nc = labels.iter().max().map_or(0, |m| m + 1);
    let (mut inside, mut wsum) = (vec![0.0f64; nc], vec![0.0f64; nc]);
    for v in 0..g.n {
        wsum[labels[v]] += g.node_w[v];
        inside[labels[v]] += g.self_w[v];
        for (u, wt) in g.edges(v) {
            if u > v && labels[u] == labels[v] {
                inside[labels[v]] += wt;
            }
        }
    }
    match quality {
        Quality::Modularity { resolution } => {
            let m = g.total_weight();
            if m == 0.0 {
                return 0.0;
            }
            (0..nc).map(|c| inside[c] / m - resolution * (wsum[c] / (2.0 * m)).powi(2)).sum()
        }
        Quality::Cpm { resolution } => (0..nc).map(|c| inside[c] - resolution * wsum[c] * (wsum[c] - 1.0) / 2.0).sum(),
    }
}

/// Core run; also returns how many extra pieces the final connectivity pass had to split off (zero when the
/// algorithm's guarantee holds, which the tests check).
fn run(g: &Graph, quality: Quality, seed: u64, max_iterations: Option<usize>) -> Result<(LeidenResult, usize), String> {
    check(quality)?;
    if max_iterations == Some(0) {
        return Err("max_iterations must be at least 1 (or None to run until the partition is stable)".into());
    }
    let base = Level::from_graph(g, quality)?;
    let n = base.n;
    let m = base.total_weight();
    let r = match quality {
        Quality::Modularity { resolution } => {
            if m > 0.0 {
                resolution / (2.0 * m)
            } else {
                0.0
            }
        }
        Quality::Cpm { resolution } => resolution,
    };
    // gains below this are rounding noise relative to the graph's total weight
    let eps = 1e-12 * m.max(f64::MIN_POSITIVE);
    let mut rng = Rng::new(seed);
    let mut labels: Vec<usize> = (0..n).collect();
    let cap = max_iterations.unwrap_or(MAX_ITERATIONS_CAP);
    let mut iterations = 0;
    while iterations < cap && n > 0 {
        let next = iterate(&base, &labels, r, eps, &mut rng);
        iterations += 1;
        let unchanged = renumber(&next).0 == renumber(&labels).0;
        labels = next;
        if unchanged {
            break;
        }
    }
    let (labels, extra) = split_disconnected(&base, &labels);
    // number by size, largest first, ties by first node
    let nc = labels.iter().max().map_or(0, |m| m + 1);
    let mut size = vec![0usize; nc];
    for &c in &labels {
        size[c] += 1;
    }
    let mut order: Vec<usize> = (0..nc).collect(); // ids are already in first-appearance order
    order.sort_by(|&a, &b| size[b].cmp(&size[a]).then(a.cmp(&b)));
    let mut rank = vec![0u32; nc];
    for (k, &c) in order.iter().enumerate() {
        rank[c] = k as u32;
    }
    let labels: Vec<u32> = labels.iter().map(|&c| rank[c]).collect();
    let q = quality_value(&base, &labels.iter().map(|&c| c as usize).collect::<Vec<_>>(), quality);
    Ok((LeidenResult { labels, n_communities: nc, quality: q, iterations }, extra))
}

/// Leiden on an undirected weighted edge list over nodes `0..n` (parallel edges summed; no self-loops).
/// `max_iterations: None` runs until an iteration leaves the partition unchanged.
pub fn leiden(n: usize, edges: &[(u32, u32, f64)], quality: Quality, seed: u64, max_iterations: Option<usize>) -> Result<LeidenResult, String> {
    let g = graph_from_edges(n, edges)?;
    Ok(run(&g, quality, seed, max_iterations)?.0)
}

/// Leiden on a [`Graph`] (e.g. the PhenoGraph Jaccard graph).
pub fn leiden_graph(g: &Graph, quality: Quality, seed: u64, max_iterations: Option<usize>) -> Result<LeidenResult, String> {
    Ok(run(g, quality, seed, max_iterations)?.0)
}

/// Quality of any partition (`labels`, arbitrary ids) of `g`: normalised modularity with resolution
/// (identical to igraph's `modularity(membership, weights, resolution)`) or CPM.
pub fn quality_of(g: &Graph, labels: &[u32], quality: Quality) -> Result<f64, String> {
    check(quality)?;
    if labels.len() != g.n {
        return Err(format!("{} labels for {} nodes", labels.len(), g.n));
    }
    let base = Level::from_graph(g, quality)?;
    let dense = renumber(&labels.iter().map(|&c| c as usize).collect::<Vec<_>>()).0;
    Ok(quality_value(&base, &dense, quality))
}

/// Whether every community of `labels` induces a connected subgraph of `g`.
pub fn communities_connected(g: &Graph, labels: &[u32]) -> bool {
    let n = g.n;
    if labels.len() != n {
        return false;
    }
    let nc = labels.iter().max().map_or(0, |m| *m as usize + 1);
    let mut seen_comm = vec![false; nc];
    let mut visited = vec![false; n];
    let mut stack = Vec::new();
    for s in 0..n {
        if visited[s] {
            continue;
        }
        let c = labels[s] as usize;
        if seen_comm[c] {
            return false; // a second piece of a community already visited
        }
        seen_comm[c] = true;
        visited[s] = true;
        stack.push(s);
        while let Some(v) = stack.pop() {
            for &(u, w) in &g.adj[v] {
                let u = u as usize;
                if w > 0.0 && !visited[u] && labels[u] == labels[s] {
                    visited[u] = true;
                    stack.push(u);
                }
            }
        }
    }
    true
}

#[derive(Debug, Clone)]
pub struct PhenoGraphLeiden {
    /// `None` = unclustered (community smaller than `min_cluster_size`); clusters numbered by size, largest = 0.
    pub labels: Vec<Option<usize>>,
    pub n_clusters: usize,
    /// Quality of the full partition (before small communities are set to unclustered).
    pub quality: f64,
    pub graph: Graph,
}

/// PhenoGraph with Leiden: the same Jaccard-weighted kNN graph as [`crate::graphcluster::phenograph`],
/// optimised by Leiden; `runs` seeds are tried and the highest-quality partition kept.
#[allow(clippy::too_many_arguments)]
pub fn phenograph_leiden(data: &[f64], n: usize, d: usize, k: usize, min_cluster_size: usize, quality: Quality, runs: usize, seed: u64) -> Result<PhenoGraphLeiden, String> {
    if runs == 0 {
        return Err("phenograph_leiden needs at least one Leiden run".into());
    }
    check(quality)?;
    // exact up to 5000 events, NN-Descent above (crate::nndescent)
    let nb = crate::nndescent::knn_graph(data, n, d, k)?;
    let graph = jaccard_graph(&nb, n, k);
    let mut best: Option<LeidenResult> = None;
    for r in 0..runs as u64 {
        let res = leiden_graph(&graph, quality, seed.wrapping_add(r.wrapping_mul(0x9E37_79B9)), None)?;
        if best.as_ref().is_none_or(|b| res.quality > b.quality) {
            best = Some(res);
        }
    }
    let best = best.unwrap();
    let nc = best.n_communities;
    let mut size = vec![0usize; nc];
    for &c in &best.labels {
        size[c as usize] += 1;
    }
    // Leiden labels are already ordered by size, so the kept ones are a prefix
    let kept = (0..nc).filter(|&c| size[c] >= min_cluster_size).count();
    let labels = best.labels.iter().map(|&c| if (c as usize) < kept { Some(c as usize) } else { None }).collect();
    Ok(PhenoGraphLeiden { labels, n_clusters: kept, quality: best.quality, graph })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graphcluster::modularity;

    fn two_cliques() -> Vec<(u32, u32, f64)> {
        let mut e = Vec::new();
        for base in [0u32, 5] {
            for i in 0..5 {
                for j in i + 1..5 {
                    e.push((base + i, base + j, 1.0));
                }
            }
        }
        e.push((4, 5, 1.0));
        e
    }

    /// planted partition: `blocks` groups of `size`, edge probabilities p_in / p_out
    fn sbm(blocks: usize, size: usize, p_in: f64, p_out: f64, seed: u64) -> (usize, Vec<(u32, u32, f64)>) {
        let n = blocks * size;
        let mut r = Rng::new(seed);
        let mut e = Vec::new();
        for i in 0..n {
            for j in i + 1..n {
                let p = if i / size == j / size { p_in } else { p_out };
                if r.next_f64() < p {
                    e.push((i as u32, j as u32, 1.0));
                }
            }
        }
        (n, e)
    }

    #[test]
    fn splits_two_cliques_with_the_hand_modularity() {
        for seed in 0..5 {
            let res = leiden(10, &two_cliques(), Quality::Modularity { resolution: 1.0 }, seed, None).unwrap();
            assert_eq!(res.labels[..5], [res.labels[0]; 5]);
            assert_eq!(res.labels[5..], [res.labels[5]; 5]);
            assert_ne!(res.labels[0], res.labels[5]);
            assert!((res.quality - 0.4523809523809524).abs() < 1e-12, "{}", res.quality);
            assert!(res.iterations >= 2, "the last iteration confirms nothing changes");
        }
        // CPM at density 0.5: each clique (10 edges, 10 possible) is worth 10 - 0.5*10 = 5
        let res = leiden(10, &two_cliques(), Quality::Cpm { resolution: 0.5 }, 1, None).unwrap();
        assert_eq!(res.n_communities, 2);
        assert!((res.quality - 10.0).abs() < 1e-12, "{}", res.quality);
    }

    #[test]
    fn quality_matches_graphcluster_modularity_and_resolution_scales_it() {
        let (n, e) = sbm(4, 30, 0.3, 0.03, 7);
        let g = graph_from_edges(n, &e).unwrap();
        let lab: Vec<u32> = (0..n as u32).map(|i| i / 30).collect();
        let q = quality_of(&g, &lab, Quality::Modularity { resolution: 1.0 }).unwrap();
        let q0 = modularity(&g, &lab.iter().map(|&c| c as usize).collect::<Vec<_>>());
        assert!((q - q0).abs() < 1e-12);
        // Q(gamma) = coverage - gamma * sum (K_c/2m)^2 is linear in gamma
        let q2 = quality_of(&g, &lab, Quality::Modularity { resolution: 2.0 }).unwrap();
        let q3 = quality_of(&g, &lab, Quality::Modularity { resolution: 3.0 }).unwrap();
        assert!(((q3 - q2) - (q2 - q)).abs() < 1e-12);
    }

    #[test]
    fn recovers_a_planted_partition_and_is_seed_reproducible() {
        let (n, e) = sbm(5, 40, 0.3, 0.01, 3);
        let a = leiden(n, &e, Quality::Modularity { resolution: 1.0 }, 11, None).unwrap();
        let b = leiden(n, &e, Quality::Modularity { resolution: 1.0 }, 11, None).unwrap();
        assert_eq!(a.labels, b.labels);
        assert_eq!(a.n_communities, 5);
        for blk in 0..5 {
            let l = a.labels[blk * 40];
            assert!(a.labels[blk * 40..(blk + 1) * 40].iter().all(|&x| x == l));
        }
    }

    #[test]
    fn communities_are_connected_without_the_safety_split() {
        // sparse random graphs and noisy SBMs are where Louvain is known to leave disconnected communities
        for seed in 0..20u64 {
            let (n, e) = if seed % 2 == 0 { sbm(6, 25, 0.15, 0.02, seed) } else { sbm(1, 200, 0.02, 0.0, seed) };
            let g = graph_from_edges(n, &e).unwrap();
            for q in [Quality::Modularity { resolution: 1.0 }, Quality::Modularity { resolution: 2.5 }, Quality::Cpm { resolution: 0.05 }] {
                let (res, extra) = run(&g, q, seed, None).unwrap();
                assert_eq!(extra, 0, "seed {seed} {q:?}: Leiden produced a disconnected community");
                assert!(communities_connected(&g, &res.labels));
                let again = quality_of(&g, &res.labels, q).unwrap();
                assert!((again - res.quality).abs() < 1e-9);
            }
        }
    }

    #[test]
    fn beats_or_matches_louvain_on_random_graphs() {
        for seed in 0..6u64 {
            let (n, e) = sbm(8, 20, 0.2, 0.03, 100 + seed);
            let g = graph_from_edges(n, &e).unwrap();
            let lv = crate::graphcluster::louvain(&g, seed).1;
            let ld = leiden_graph(&g, Quality::Modularity { resolution: 1.0 }, seed, None).unwrap().quality;
            assert!(ld >= lv - 0.01, "seed {seed}: leiden {ld} louvain {lv}");
        }
    }

    #[test]
    fn edge_cases_and_bad_input() {
        let r = leiden(3, &[], Quality::Modularity { resolution: 1.0 }, 1, None).unwrap();
        assert_eq!((r.labels, r.n_communities, r.quality), (vec![0, 1, 2], 3, 0.0));
        assert_eq!(leiden(0, &[], Quality::Cpm { resolution: 1.0 }, 1, None).unwrap().n_communities, 0);
        assert!(leiden(2, &[(0, 2, 1.0)], Quality::Cpm { resolution: 1.0 }, 1, None).is_err());
        assert!(leiden(2, &[(1, 1, 1.0)], Quality::Cpm { resolution: 1.0 }, 1, None).is_err());
        assert!(leiden(2, &[(0, 1, -1.0)], Quality::Cpm { resolution: 1.0 }, 1, None).is_err());
        assert!(leiden(2, &[(0, 1, 1.0)], Quality::Modularity { resolution: f64::NAN }, 1, None).is_err());
        assert!(leiden(2, &[(0, 1, 1.0)], Quality::Modularity { resolution: 1.0 }, 1, Some(0)).is_err());
        // resolution 0: one community per connected component, never a disconnected one
        let mut e = two_cliques();
        e.retain(|x| x != &(4, 5, 1.0));
        let r0 = leiden(10, &e, Quality::Cpm { resolution: 0.0 }, 2, None).unwrap();
        assert_eq!(r0.n_communities, 2);
        // max_iterations stops early
        assert_eq!(leiden(10, &two_cliques(), Quality::Modularity { resolution: 1.0 }, 1, Some(1)).unwrap().iterations, 1);
    }

    #[test]
    fn phenograph_leiden_separates_blobs() {
        let mut rng = Rng::new(8);
        let mut x = Vec::new();
        for i in 0..400 {
            let c = (i % 2) as f64 * 10.0;
            x.extend([c + rng.next_f64(), rng.next_f64()]);
        }
        let a = phenograph_leiden(&x, 400, 2, 15, 10, Quality::Modularity { resolution: 1.0 }, 2, 4).unwrap();
        assert!(a.n_clusters >= 2);
        for c in 0..a.n_clusters {
            let blobs: std::collections::HashSet<usize> = (0..400).filter(|&i| a.labels[i] == Some(c)).map(|i| i % 2).collect();
            assert_eq!(blobs.len(), 1);
        }
        let b = phenograph_leiden(&x, 400, 2, 15, 10, Quality::Modularity { resolution: 1.0 }, 2, 4).unwrap();
        assert_eq!(a.labels, b.labels);
    }
}
