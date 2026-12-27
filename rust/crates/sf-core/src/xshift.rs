//! X-Shift clustering, written from the paper: Samusik N, Good Z, Spitzer MH, Davis KL, Nolan GP. Automated mapping
//! of phenotype space with single-cell data. Nat Methods 13, 493-496 (2016), doi:10.1038/nmeth.3863 (Online Methods).
//! No code of the published implementation (VorteX) was read or used.
//!
//! The method, step by step as the paper describes it:
//!
//! 1. **Density.** A k-nearest-neighbour density estimate at every event (Biau et al. 2011 with p = 1). As in the
//!    paper only its monotone transform `f'(x) = -sum_{j<=K} |X_(j)(x) - x|` is computed: every decision compares
//!    densities, so the transform changes nothing.
//! 2. **Gradient.** Each event is linked to its nearest neighbour of higher density; if none is among its `Z` nearest
//!    neighbours, it is a candidate cluster centre. `Z = ceil(-log2(p / n))` (p = 0.01 by default): the chance that an
//!    event is denser than all of `Z` neighbours by luck alone, corrected for `n` events. Events connected to a centre,
//!    directly or through others, are its cluster.
//! 3. **Density valleys.** Centres that are Gabriel neighbours (no other centre in the sphere whose diameter joins
//!    them) are checked for a density minimum on the segment between them; with none, the lower centre is joined to
//!    the higher, merging the two clusters. Here the density is estimated at 10 evenly spaced points inside the
//!    segment, and a minimum means a point where the events are on average 10% farther apart than at the less dense
//!    centre (the centres' density smoothed over their K nearest events; the paper gives neither number).
//! 4. **Mahalanobis merging.** Clusters are merged, closest pair first, until every pair is at least 2.0 apart in
//!    Mahalanobis distance (the paper's limit of density separation for normal distributions). The distance here is
//!    between the two clusters' means under their pooled covariance, in the space the metric works in (unit vectors
//!    for angular distance, so a dim and a bright event in the same direction count as alike there too).
//! 5. **Choosing K** ([`auto_k`]): the number of clusters is found for a descending series of K; the switch point is
//!    the K where a straight line on the larger K followed by an exponential rise on the smaller K fits best (least
//!    squares), as the paper's elbow rule.
//!
//! Distance: the paper used angular distance (`arccos` of the cosine similarity) on `asinh(max(x - 1, 0) / 5)` mass
//! cytometry values; [`Metric::Euclidean`] is offered too, and the one used is reported. Neighbours are exact up to
//! 5,000 events and NN-Descent (seeded) above, as for the other graph methods.

use crate::nndescent::knn_graph;

/// The distance between events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Metric {
    /// The angle between the two events' vectors (the paper's choice).
    Angular,
    Euclidean,
}

impl Metric {
    pub fn label(self) -> &'static str {
        match self {
            Metric::Angular => "angular",
            Metric::Euclidean => "Euclidean",
        }
    }

    pub fn parse(s: &str) -> Option<Metric> {
        match s.trim().to_ascii_lowercase().as_str() {
            "angular" | "cosine" | "angle" => Some(Metric::Angular),
            "euclidean" => Some(Metric::Euclidean),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Params {
    /// Neighbours for the density estimate (the method's one resolution parameter).
    pub k: usize,
    pub metric: Metric,
    /// The chance of a false density maximum, before correction for the number of events (paper: 0.01).
    pub p_value: f64,
    /// Clusters closer than this Mahalanobis distance are merged (paper: 2.0); 0 skips the step.
    pub mahalanobis: f64,
}

impl Default for Params {
    fn default() -> Self {
        Params { k: 30, metric: Metric::Angular, p_value: 0.01, mahalanobis: 2.0 }
    }
}

/// The result: a cluster for every event, numbered by size (largest first).
#[derive(Debug, Clone)]
pub struct XShift {
    pub labels: Vec<usize>,
    pub n_clusters: usize,
    /// The event at the density maximum of each cluster.
    pub centres: Vec<usize>,
    /// `f'` of every event (larger = denser).
    pub density: Vec<f64>,
    /// Candidate centres found by the gradient step.
    pub candidates: usize,
    /// Merges by the density-valley test and by the Mahalanobis step.
    pub merged_valley: usize,
    pub merged_mahalanobis: usize,
    pub k: usize,
    pub z: usize,
    pub metric: Metric,
}

/// Rows scaled to unit length (angular distance follows the chord between them).
fn prepared(data: &[f64], n: usize, d: usize, metric: Metric) -> Vec<f64> {
    let mut x = data.to_vec();
    if metric == Metric::Angular {
        for r in 0..n {
            let row = &mut x[r * d..(r + 1) * d];
            let norm = row.iter().map(|v| v * v).sum::<f64>().sqrt();
            if norm > 0.0 {
                row.iter_mut().for_each(|v| *v /= norm);
            }
        }
    }
    x
}

fn dist(a: &[f64], b: &[f64], metric: Metric) -> f64 {
    let e = a.iter().zip(b).map(|(x, y)| (x - y) * (x - y)).sum::<f64>().sqrt();
    match metric {
        Metric::Euclidean => e,
        // the chord between two unit vectors is 2 sin(angle / 2)
        Metric::Angular => 2.0 * (e / 2.0).clamp(0.0, 1.0).asin(),
    }
}

/// `f'` at an arbitrary point: minus the sum of its `k` smallest distances to the events.
fn density_at(q: &[f64], x: &[f64], n: usize, d: usize, k: usize, metric: Metric) -> f64 {
    let mut ds: Vec<f64> = (0..n).map(|j| dist(q, &x[j * d..(j + 1) * d], metric)).collect();
    let k = k.min(n);
    ds.select_nth_unstable_by(k - 1, |a, b| a.partial_cmp(b).unwrap());
    -ds[..k].iter().sum::<f64>()
}

/// The density around a centre, smoothed: the mean `f'` of its `k` nearest events. A candidate centre's own `f'` is
/// biased upwards (it was chosen for being a maximum) and noisy, so the segment's points are compared with the
/// centres' smoothed density; against the centres' own values, noise alone made "valleys" between the maxima of one
/// population. (The segment's points are not smoothed: a point in an empty gap would take the density of the nearest
/// population and hide the gap.)
fn smoothed_at(q: &[f64], x: &[f64], f: &[f64], n: usize, d: usize, k: usize, metric: Metric) -> f64 {
    let mut ds: Vec<(f64, usize)> = (0..n).map(|j| (dist(q, &x[j * d..(j + 1) * d], metric), j)).collect();
    let k = k.min(n);
    ds.select_nth_unstable_by(k - 1, |a, b| a.0.partial_cmp(&b.0).unwrap().then(a.1.cmp(&b.1)));
    ds[..k].iter().map(|e| f[e.1]).sum::<f64>() / k as f64
}

/// Higher density, ties by index (so the links can never form a loop).
fn denser(fa: f64, a: usize, fb: f64, b: usize) -> bool {
    fa > fb || (fa == fb && a > b)
}

struct Find(Vec<usize>);

impl Find {
    fn root(&mut self, mut i: usize) -> usize {
        while self.0[i] != i {
            self.0[i] = self.0[self.0[i]];
            i = self.0[i];
        }
        i
    }
}

/// Count, sum and sum of outer products of a cluster's events (for means and covariances that merge exactly).
#[derive(Clone)]
struct Moments {
    n: f64,
    s: Vec<f64>,
    ss: Vec<f64>,
}

impl Moments {
    fn mean(&self) -> Vec<f64> {
        self.s.iter().map(|v| v / self.n).collect()
    }
    fn cov(&self, d: usize) -> Vec<f64> {
        let m = self.mean();
        let mut c = vec![0.0; d * d];
        for a in 0..d {
            for b in 0..d {
                c[a * d + b] = self.ss[a * d + b] / self.n - m[a] * m[b];
            }
        }
        c
    }
    fn add(&mut self, o: &Moments) {
        self.n += o.n;
        self.s.iter_mut().zip(&o.s).for_each(|(a, b)| *a += b);
        self.ss.iter_mut().zip(&o.ss).for_each(|(a, b)| *a += b);
    }
}

/// Mahalanobis distance between two clusters' means under their pooled covariance (a small ridge keeps it defined).
fn mahalanobis(a: &Moments, b: &Moments, d: usize, ridge: f64) -> f64 {
    let (ca, cb) = (a.cov(d), b.cov(d));
    let w = a.n + b.n;
    let mut pooled: Vec<f64> = ca.iter().zip(&cb).map(|(x, y)| (a.n * x + b.n * y) / w).collect();
    for i in 0..d {
        pooled[i * d + i] += ridge;
    }
    let delta: Vec<f64> = a.mean().iter().zip(b.mean()).map(|(x, y)| x - y).collect();
    match crate::linalg::solve(&pooled, d, &delta, 1) {
        Ok(sol) => sol.iter().zip(&delta).map(|(s, x)| s * x).sum::<f64>().max(0.0).sqrt(),
        Err(_) => f64::INFINITY,
    }
}

/// X-Shift on `n` events of `d` values (row-major).
pub fn xshift(data: &[f64], n: usize, d: usize, p: &Params) -> Result<XShift, String> {
    if data.len() != n * d || d == 0 || n < 3 {
        return Err("X-Shift needs at least 3 events of at least one value".into());
    }
    if data.iter().any(|v| !v.is_finite()) {
        return Err("X-Shift input contains non-finite values".into());
    }
    if p.k < 2 || p.k >= n {
        return Err(format!("K = {} must be between 2 and {} (events - 1)", p.k, n - 1));
    }
    if !(p.p_value > 0.0 && p.p_value < 1.0) {
        return Err("the p-value must be between 0 and 1".into());
    }
    let z = ((-(p.p_value / n as f64).log2()).ceil() as usize).clamp(1, n - 1);
    let kk = p.k.max(z).min(n - 1);
    let x = prepared(data, n, d, p.metric);
    let nb = knn_graph(&x, n, d, kk)?;
    // 1. density
    let density: Vec<f64> = (0..n).map(|i| -nb[i * kk..i * kk + p.k].iter().map(|&j| dist(&x[i * d..(i + 1) * d], &x[j as usize * d..(j as usize + 1) * d], p.metric)).sum::<f64>()).collect();
    // 2. each event to its nearest denser neighbour among its Z nearest
    let mut f = Find((0..n).collect());
    let mut candidates = Vec::new();
    for i in 0..n {
        match nb[i * kk..i * kk + z.min(kk)].iter().map(|&j| j as usize).find(|&j| denser(density[j], j, density[i], i)) {
            Some(j) => f.0[i] = j,
            None => candidates.push(i),
        }
    }
    // links point uphill only, so following them ends at a candidate
    for i in 0..n {
        let r = f.root(i);
        f.0[i] = r;
    }
    // 3. density valleys between Gabriel-neighbour centres
    let c = candidates.len();
    let cx = |i: usize| &x[candidates[i] * d..(candidates[i] + 1) * d];
    let sq = |a: &[f64], b: &[f64]| a.iter().zip(b).map(|(u, v)| (u - v) * (u - v)).sum::<f64>();
    let mut pairs = Vec::new();
    for a in 0..c {
        for b in a + 1..c {
            let ab = sq(cx(a), cx(b));
            if (0..c).all(|o| o == a || o == b || sq(cx(a), cx(o)) + sq(cx(b), cx(o)) >= ab) {
                pairs.push((a, b));
            }
        }
    }
    // the density along each pair's segment, in parallel (each point is a full search over the events)
    const STEPS: usize = 10;
    // a valley: neighbours on average this much farther apart than at the less dense centre (the paper gives no depth;
    // without one, the noise of the estimate made valleys inside one population)
    const VALLEY_DEPTH: f64 = 0.10;
    let valley: Vec<bool> = {
        let threads = std::thread::available_parallelism().map_or(1, |t| t.get()).min(16).max(1);
        let chunk = pairs.len().div_ceil(threads).max(1);
        let mut out = vec![false; pairs.len()];
        std::thread::scope(|s| {
            for (t, slab) in out.chunks_mut(chunk).enumerate() {
                let (pairs, x, density, candidates) = (&pairs, &x, &density, &candidates);
                s.spawn(move || {
                    for (r, o) in slab.iter_mut().enumerate() {
                        let (a, b) = pairs[t * chunk + r];
                        let (ia, ib) = (candidates[a], candidates[b]);
                        let floor = smoothed_at(&x[ia * d..(ia + 1) * d], x, density, n, d, p.k, p.metric).min(smoothed_at(&x[ib * d..(ib + 1) * d], x, density, n, d, p.k, p.metric));
                        let (pa, pb) = (&x[ia * d..(ia + 1) * d], &x[ib * d..(ib + 1) * d]);
                        *o = (1..=STEPS).any(|s| {
                            let t = s as f64 / (STEPS + 1) as f64;
                            let mut q: Vec<f64> = pa.iter().zip(pb).map(|(u, v)| u + t * (v - u)).collect();
                            if p.metric == Metric::Angular {
                                let norm = q.iter().map(|v| v * v).sum::<f64>().sqrt();
                                if norm > 0.0 {
                                    q.iter_mut().for_each(|v| *v /= norm);
                                }
                            }
                            density_at(&q, x, n, d, p.k, p.metric) < floor * (1.0 + VALLEY_DEPTH)
                        });
                    }
                });
            }
        });
        out
    };
    let mut centre_of: Vec<usize> = (0..c).collect(); // union-find over candidates, root = densest
    let croot = |cf: &mut Vec<usize>, mut i: usize| {
        while cf[i] != i {
            cf[i] = cf[cf[i]];
            i = cf[i];
        }
        i
    };
    let mut merged_valley = 0;
    for (&(a, b), &v) in pairs.iter().zip(&valley) {
        if v {
            continue;
        }
        let (ra, rb) = (croot(&mut centre_of, a), croot(&mut centre_of, b));
        if ra == rb {
            continue;
        }
        let (hi, lo) = if denser(density[candidates[ra]], candidates[ra], density[candidates[rb]], candidates[rb]) { (ra, rb) } else { (rb, ra) };
        centre_of[lo] = hi;
        merged_valley += 1;
    }
    let cand_index: std::collections::HashMap<usize, usize> = candidates.iter().enumerate().map(|(k, &e)| (e, k)).collect();
    let mut group: Vec<usize> = (0..n).map(|i| croot(&mut centre_of, cand_index[&f.0[i]])).collect();
    // 4. Mahalanobis merging on the values given
    let mut merged_mahalanobis = 0;
    if p.mahalanobis > 0.0 {
        let roots: Vec<usize> = {
            let mut r: Vec<usize> = group.clone();
            r.sort_unstable();
            r.dedup();
            r
        };
        let mut mom: Vec<Option<Moments>> = vec![None; c];
        for &r in &roots {
            mom[r] = Some(Moments { n: 0.0, s: vec![0.0; d], ss: vec![0.0; d * d] });
        }
        // about the overall mean, so a large offset does not eat the digits of the covariances
        let centre: Vec<f64> = (0..d).map(|a| (0..n).map(|i| x[i * d + a]).sum::<f64>() / n as f64).collect();
        for i in 0..n {
            let m = mom[group[i]].as_mut().unwrap();
            let row: Vec<f64> = x[i * d..(i + 1) * d].iter().zip(&centre).map(|(v, c)| v - c).collect();
            m.n += 1.0;
            for a in 0..d {
                m.s[a] += row[a];
                for b in 0..d {
                    m.ss[a * d + b] += row[a] * row[b];
                }
            }
        }
        // a ridge of a millionth of the average variance, so a cluster of one event still has a distance
        let all_var = {
            let mut tot = Moments { n: 0.0, s: vec![0.0; d], ss: vec![0.0; d * d] };
            for r in &roots {
                tot.add(mom[*r].as_ref().unwrap());
            }
            let cv = tot.cov(d);
            (0..d).map(|i| cv[i * d + i]).sum::<f64>() / d as f64
        };
        let ridge = (all_var * 1e-6).max(1e-12);
        let mut alive: Vec<usize> = roots.clone();
        let mut into: Vec<usize> = (0..c).collect();
        let mut dm: std::collections::HashMap<(usize, usize), f64> = std::collections::HashMap::new();
        for (ia, &a) in alive.iter().enumerate() {
            for &b in &alive[ia + 1..] {
                dm.insert((a.min(b), a.max(b)), mahalanobis(mom[a].as_ref().unwrap(), mom[b].as_ref().unwrap(), d, ridge));
            }
        }
        loop {
            let best = dm.iter().filter(|&(_, &v)| v < p.mahalanobis).min_by(|x, y| x.1.partial_cmp(y.1).unwrap().then(x.0.cmp(y.0))).map(|(&k, _)| k);
            let Some((a, b)) = best else { break };
            let (hi, lo) = if denser(density[candidates[a]], candidates[a], density[candidates[b]], candidates[b]) { (a, b) } else { (b, a) };
            let lm = mom[lo].take().unwrap();
            mom[hi].as_mut().unwrap().add(&lm);
            into[lo] = hi;
            alive.retain(|&r| r != lo);
            dm.retain(|&(u, v), _| u != lo && v != lo && u != hi && v != hi);
            for &o in &alive {
                if o != hi {
                    dm.insert((o.min(hi), o.max(hi)), mahalanobis(mom[o].as_ref().unwrap(), mom[hi].as_ref().unwrap(), d, ridge));
                }
            }
            merged_mahalanobis += 1;
        }
        for g in group.iter_mut() {
            while into[*g] != *g {
                *g = into[*g];
            }
        }
    }
    // number clusters by size, largest first (ties by centre)
    let mut sizes: std::collections::BTreeMap<usize, usize> = std::collections::BTreeMap::new();
    for &g in &group {
        *sizes.entry(g).or_default() += 1;
    }
    let mut order: Vec<(usize, usize)> = sizes.into_iter().collect();
    order.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    let number: std::collections::HashMap<usize, usize> = order.iter().enumerate().map(|(k, &(g, _))| (g, k)).collect();
    let labels = group.iter().map(|g| number[g]).collect();
    let centres = order.iter().map(|&(g, _)| candidates[g]).collect();
    Ok(XShift { labels, n_clusters: order.len(), centres, density, candidates: c, merged_valley, merged_mahalanobis, k: p.k, z, metric: p.metric })
}

/// The switch point of a cluster-count curve: `ks` descending, `counts` the clusters at each. For every split, a
/// line is fitted to the larger K and a line plus an exponential to the rest; the K of the best fit is returned.
pub fn switch_point(ks: &[usize], counts: &[usize]) -> Option<usize> {
    let n = ks.len();
    if n < 4 || counts.len() != n {
        return ks.last().copied();
    }
    let (k, c): (Vec<f64>, Vec<f64>) = (ks.iter().map(|&v| v as f64).collect(), counts.iter().map(|&v| v as f64).collect());
    let line = |xs: &[f64], ys: &[f64]| -> (f64, f64) {
        let m = xs.len() as f64;
        let (mx, my) = (xs.iter().sum::<f64>() / m, ys.iter().sum::<f64>() / m);
        let sxx: f64 = xs.iter().map(|x| (x - mx) * (x - mx)).sum();
        let b = if sxx > 0.0 { xs.iter().zip(ys).map(|(x, y)| (x - mx) * (y - my)).sum::<f64>() / sxx } else { 0.0 };
        (b, my - b * mx)
    };
    let mut best: Option<(f64, usize)> = None;
    for i in 2..n - 1 {
        let (b1, a1) = line(&k[..i], &c[..i]);
        let resid: Vec<f64> = (0..n).map(|j| c[j] - (b1 * k[j] + a1)).collect();
        // the exponential on the smaller K: a2 exp(b2 k), fitted on log residuals (positive ones)
        let pts: Vec<(f64, f64)> = (i..n).filter(|&j| resid[j] > 0.0).map(|j| (k[j], resid[j].ln())).collect();
        let (b2, la2) = if pts.len() >= 2 { line(&pts.iter().map(|p| p.0).collect::<Vec<_>>(), &pts.iter().map(|p| p.1).collect::<Vec<_>>()) } else { (0.0, f64::NEG_INFINITY) };
        let ss: f64 = (0..n).map(|j| if j < i { resid[j].powi(2) } else { (resid[j] - (la2 + b2 * k[j]).exp()).powi(2) }).sum();
        if best.map_or(true, |(s, _)| ss < s) {
            best = Some((ss, i));
        }
    }
    best.map(|(_, i)| ks[i])
}

/// Run X-Shift over `ks` (any order) and pick K at the switch point of the cluster counts. Returns the chosen run
/// and `(K, clusters)` for every K tried.
pub fn auto_k(data: &[f64], n: usize, d: usize, ks: &[usize], p: &Params) -> Result<(XShift, Vec<(usize, usize)>), String> {
    let mut ks: Vec<usize> = ks.iter().copied().filter(|&k| k >= 2 && k < n).collect();
    ks.sort_unstable_by(|a, b| b.cmp(a));
    ks.dedup();
    if ks.is_empty() {
        return Err("no K to try is between 2 and the number of events".into());
    }
    let mut runs = Vec::new();
    for &k in &ks {
        runs.push(xshift(data, n, d, &Params { k, ..*p })?);
    }
    let curve: Vec<(usize, usize)> = runs.iter().map(|r| (r.k, r.n_clusters)).collect();
    let pick = switch_point(&ks, &curve.iter().map(|c| c.1).collect::<Vec<_>>()).unwrap_or(ks[ks.len() - 1]);
    let at = runs.iter().position(|r| r.k == pick).unwrap_or(0);
    Ok((runs.swap_remove(at), curve))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    fn gauss(r: &mut Rng) -> f64 {
        let (u, v) = (r.next_f64().max(1e-300), r.next_f64());
        (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
    }

    /// Blobs at `centres` with `sizes` events and spread `sd`, and the true label of each event.
    fn blobs(centres: &[[f64; 3]], sizes: &[usize], sd: f64, seed: u64) -> (Vec<f64>, Vec<usize>) {
        let mut r = Rng::new(seed);
        let (mut x, mut y) = (Vec::new(), Vec::new());
        for (l, (c, &s)) in centres.iter().zip(sizes).enumerate() {
            for _ in 0..s {
                for v in c {
                    x.push(v + sd * gauss(&mut r));
                }
                y.push(l);
            }
        }
        (x, y)
    }

    #[test]
    fn separated_populations_and_a_rare_one_are_found() {
        // four populations and a rare one of 2.6% (40 events, more than K)
        let (x, truth) = blobs(&[[0.0, 0.0, 0.0], [6.0, 0.0, 0.0], [0.0, 6.0, 0.0], [0.0, 0.0, 6.0], [6.0, 6.0, 6.0]], &[500, 400, 350, 250, 40], 0.6, 7);
        let n = truth.len();
        let r = xshift(&x, n, 3, &Params { k: 20, metric: Metric::Euclidean, ..Params::default() }).unwrap();
        let ari = crate::cluster::adjusted_rand_index(&r.labels, &truth);
        assert_eq!(r.n_clusters, 5, "candidates {}, valley merges {}, Mahalanobis merges {}", r.candidates, r.merged_valley, r.merged_mahalanobis);
        assert!(ari > 0.98, "ARI {ari}");
        assert_eq!(r.z, (-(0.01f64 / n as f64).log2()).ceil() as usize);
        // the rare population is one cluster of its own
        let rare: std::collections::HashSet<usize> = (n - 40..n).map(|i| r.labels[i]).collect();
        assert_eq!(rare.len(), 1);
        assert_eq!(r.labels.iter().filter(|&&l| Some(&l) == rare.iter().next()).count(), 40);
        // the same input gives the same clusters
        let again = xshift(&x, n, 3, &Params { k: 20, metric: Metric::Euclidean, ..Params::default() }).unwrap();
        assert_eq!(again.labels, r.labels);
    }

    #[test]
    fn one_population_with_noise_maxima_stays_one_cluster() {
        // a single Gaussian: the gradient step finds noise maxima; valleys and Mahalanobis merging remove them
        let (x, _) = blobs(&[[0.0, 0.0, 0.0]], &[800], 1.0, 3);
        let r = xshift(&x, 800, 3, &Params { k: 15, metric: Metric::Euclidean, ..Params::default() }).unwrap();
        assert_eq!(r.n_clusters, 1, "candidates {}", r.candidates);
        // without the Mahalanobis step, only the density valleys merge
        let raw = xshift(&x, 800, 3, &Params { k: 15, metric: Metric::Euclidean, mahalanobis: 0.0, ..Params::default() }).unwrap();
        assert!(raw.n_clusters >= r.n_clusters);
    }

    #[test]
    fn angular_distance_separates_directions_not_brightness() {
        // two directions, each at a dim and a bright level: angular X-Shift sees two populations
        let mut r = Rng::new(11);
        let mut x = Vec::new();
        let mut truth = Vec::new();
        for (l, dir) in [[1.0, 0.2, 0.1], [0.1, 0.3, 1.0]].iter().enumerate() {
            for scale in [2.0, 6.0] {
                for _ in 0..200 {
                    for v in dir {
                        x.push(v * scale + 0.05 * scale * gauss(&mut r));
                    }
                    truth.push(l);
                }
            }
        }
        let res = xshift(&x, 800, 3, &Params { k: 20, metric: Metric::Angular, ..Params::default() }).unwrap();
        assert!(crate::cluster::adjusted_rand_index(&res.labels, &truth) > 0.95, "{} clusters, candidates {}, valley {}, mahal {}, ARI {}", res.n_clusters, res.candidates, res.merged_valley, res.merged_mahalanobis, crate::cluster::adjusted_rand_index(&res.labels, &truth));
        assert!(xshift(&x, 800, 3, &Params { k: 1, ..Params::default() }).is_err());
    }

    #[test]
    fn the_switch_point_is_where_the_count_starts_to_climb() {
        // flat near 4 clusters for large K, then rising fast as K gets small
        let ks = [100, 80, 60, 50, 40, 30, 20, 15, 10, 5];
        let counts = [4, 4, 4, 4, 5, 5, 7, 11, 18, 40];
        let k = switch_point(&ks, &counts).unwrap();
        assert!((20..=40).contains(&k), "switch point at K = {k}");
        let (x, truth) = blobs(&[[0.0, 0.0, 0.0], [6.0, 0.0, 0.0], [0.0, 6.0, 0.0]], &[300, 300, 300], 0.7, 5);
        let (best, curve) = auto_k(&x, 900, 3, &[10, 20, 30, 40, 60, 80], &Params { metric: Metric::Euclidean, ..Params::default() }).unwrap();
        assert_eq!(curve.len(), 6);
        assert!(crate::cluster::adjusted_rand_index(&best.labels, &truth) > 0.95, "K {} gave {} clusters; curve {curve:?}", best.k, best.n_clusters);
    }
}
