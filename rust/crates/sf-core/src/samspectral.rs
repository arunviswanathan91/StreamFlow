//! SamSPECTRAL: spectral clustering of many events ("spectral" as in the eigenvalues of a graph, not of a dye). Dense
//! regions are first thinned into small communities that keep count of their events, the communities become a graph
//! whose edges add up the closeness of every pair of events, the graph's leading eigenvectors are cut into clusters by
//! k-means, and clusters that touch as strongly as they hold together are joined. Populations need not be round,
//! though a long one can still be cut into pieces.
//!
//! Zare H, Shooshtari P, Gupta A, Brinkman RR, "Data reduction for spectral clustering to analyze high throughput flow
//! cytometry data", BMC Bioinformatics 11:403, 2010; the steps and settings are those of the authors' R package
//! SamSPECTRAL 1.68.0 (GPL-2 or later), checked against it in `tests/samspectral_reference.rs`. One difference: k-means
//! starts from spread-out centres (k-means++) 100 times, where the package starts from random events 1000 times.

use crate::kmeans::kmeans;

#[derive(Debug, Clone, PartialEq)]
pub struct Params {
    /// How fast closeness falls with distance: an edge is `exp(-2 sigma distance^2)`, every channel scaled to 0..1.
    /// Larger: more, smaller clusters. The package leaves it to the user; its example uses 200.
    pub sigma: f64,
    /// Two clusters are joined when their strongest link reaches this share of the weaker one's own. The example: 0.39.
    pub separation: f64,
    /// How many communities to aim for.
    pub communities: usize,
    /// Communities further apart than this many community widths are compared by their centres alone.
    pub beta: f64,
    /// Edges are rounded to this many decimals.
    pub precision: i32,
    /// The knee is looked for among twice this many eigenvalues.
    pub max_clusters: usize,
    /// Clusters before joining; `None`: from the knee of the eigenvalues, 15 or more.
    pub k: Option<usize>,
    pub starts: usize,
    pub seed: u64,
}

impl Default for Params {
    fn default() -> Self {
        Params { sigma: 200.0, separation: 0.39, communities: 3000, beta: 4.0, precision: 6, max_clusters: 30, k: None, starts: 100, seed: 1 }
    }
}

#[derive(Debug, Clone)]
pub struct Society {
    /// Half the side of a community's box.
    pub width: f64,
    /// The event each community was built around.
    pub centre: Vec<usize>,
    pub members: Vec<Vec<usize>>,
}

#[derive(Debug, Clone)]
pub struct SamSpectral {
    /// 1 = the largest cluster; 0 = an event with no link to any other community.
    pub labels: Vec<usize>,
    pub clusters: usize,
    pub society: Society,
    /// The leading eigenvalues.
    pub eigenvalues: Vec<f64>,
    /// Clusters the eigenvectors were cut into, before joining.
    pub before_joining: usize,
}

/// Every channel to 0..1 (a flat one stays as it is).
fn scaled(x: &[f64], n: usize, d: usize) -> Vec<f64> {
    let mut y = x.to_vec();
    for j in 0..d {
        let col = || (0..n).map(|i| x[i * d + j]);
        let (lo, hi) = (col().fold(f64::INFINITY, f64::min), col().fold(f64::NEG_INFINITY, f64::max));
        if hi > lo {
            for i in 0..n {
                y[i * d + j] = (x[i * d + j] - lo) / (hi - lo);
            }
        }
    }
    y
}

/// Faithful sampling: each event not yet in a community starts one and takes the free events in the box around it; the
/// box is changed until about `m` communities come out.
pub fn communities(y: &[f64], n: usize, d: usize, m: usize) -> Society {
    let mut width = 1.0 / (m as f64).powf(1.0 / d as f64) / 2.0;
    loop {
        let mut closest = f64::INFINITY;
        let mut taken = vec![false; n];
        let mut s = Society { width, centre: Vec::new(), members: Vec::new() };
        for i in 0..n {
            if taken[i] {
                continue;
            }
            crate::cancel::here();
            let me = &y[i * d..(i + 1) * d];
            let mut mine = Vec::new();
            for (e, p) in y.chunks_exact(d).enumerate() {
                let far = p.iter().zip(me).fold(0.0f64, |a, (p, q)| a.max((p - q).abs()));
                if far > 0.0 && far < closest {
                    closest = far;
                }
                if far < width && !taken[e] {
                    taken[e] = true;
                    mine.push(e);
                }
            }
            s.centre.push(i);
            s.members.push(mine);
        }
        let got = s.centre.len();
        if (got as f64 <= 1.1 * m as f64 && got as f64 > 0.95 * m as f64 / 2.0) || got >= n || width < closest {
            return s;
        }
        width /= (m as f64 / got as f64).powf(1.0 / d as f64);
    }
}

fn dist2(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(p, q)| (p - q) * (p - q)).sum()
}

/// The graph: between two communities, the closeness of all their pairs of events added up.
pub fn conductance(y: &[f64], d: usize, s: &Society, p: &Params) -> Vec<f64> {
    let m = s.centre.len();
    let row = |i: usize| &y[i * d..(i + 1) * d];
    let unit = 10f64.powi(p.precision);
    let edge = |a: usize, b: usize| -> f64 {
        let r2 = dist2(row(s.centre[a]), row(s.centre[b]));
        let sum = if r2.sqrt() > p.beta * s.width {
            (s.members[a].len() * s.members[b].len()) as f64 * (-2.0 * p.sigma * r2).exp()
        } else {
            s.members[a].iter().map(|&i| s.members[b].iter().map(|&j| (-2.0 * p.sigma * dist2(row(i), row(j))).exp()).sum::<f64>()).sum()
        };
        (sum * unit).round_ties_even() / unit
    };
    let mut out = vec![0.0; m * m];
    let next = std::sync::atomic::AtomicUsize::new(0);
    let hands = std::thread::available_parallelism().map_or(1, |x| x.get());
    let rows: Vec<(usize, Vec<f64>)> = std::thread::scope(|sc| {
        let going: Vec<_> = (0..hands)
            .map(|_| {
                sc.spawn(|| {
                    let mut mine = Vec::new();
                    loop {
                        let a = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if a >= m {
                            return mine;
                        }
                        mine.push((a, (a + 1..m).map(|b| edge(a, b)).collect()));
                    }
                })
            })
            .collect();
        going.into_iter().flat_map(|g| g.join().unwrap_or_else(|e| std::panic::resume_unwind(e))).collect()
    });
    for (a, r) in rows {
        for (k, v) in r.into_iter().enumerate() {
            out[a * m + a + 1 + k] = v;
            out[(a + 1 + k) * m + a] = v;
        }
    }
    out
}

/// Straight line through `v[from..to]` against 1, 2, 3 ...: (intercept, slope).
fn line(v: &[f64], from: usize, to: usize) -> (f64, f64) {
    let n = (to - from) as f64;
    let mx = (from + 1 + to) as f64 / 2.0;
    let my = v[from..to].iter().sum::<f64>() / n;
    let (mut sxx, mut sxy) = (0.0, 0.0);
    for i in from..to {
        let x = (i + 1) as f64 - mx;
        sxx += x * x;
        sxy += x * (v[i] - my);
    }
    let b = if sxx > 0.0 { sxy / sxx } else { 0.0 };
    (my - b * mx, b)
}

/// How many clusters the eigenvalues ask for: up to the knee they stay near 1, after it they fall along a line; the
/// first one at or above that line closes the count, and at least 15 are kept (joining comes later).
pub fn knee(values: &[f64]) -> usize {
    let n = values.len();
    if n < 5 {
        return n.max(1);
    }
    let mut best = (f64::INFINITY, 1);
    for i in 2..=n - 2 {
        let near_one: f64 = values[..i].iter().map(|v| (1.0 - v).abs()).sum();
        let (a, b) = line(values, i, n);
        let off: f64 = (i..n).map(|k| (values[k] - a - b * (k + 1) as f64).abs()).sum();
        if near_one + off < best.0 {
            best = (near_one + off, i);
        }
    }
    let (a, b) = line(values, best.1, n);
    let mut last = best.1;
    while last < n && values[last - 1] - (a + b * last as f64) < 0.0 {
        last += 1;
    }
    (last + 1).max(15)
}

/// Join clusters: first any two that are linked as strongly as each holds together, then one into its strongest
/// neighbour when that link reaches `separation` of its own. Returns, per cluster, the number of the group it is in.
fn join(link: Vec<Vec<f64>>, separation: f64) -> Vec<usize> {
    let k = link.len();
    let mut g = link;
    let mut name: Vec<usize> = (1..=k).collect();
    let mut group: Vec<usize> = (0..k).collect();
    // what holds each cluster together; a cluster of one community has no link inside, so it gets a small one
    let inside = |g: &[Vec<f64>], lowest: f64| -> Vec<f64> {
        let low = g.iter().flatten().copied().filter(|v| *v != 0.0).fold(lowest, f64::min);
        (0..g.len()).map(|i| if g[i][i] == 0.0 { low * separation.min(1.0) / 2.0 } else { g[i][i] }).collect()
    };
    let drop = |g: &mut Vec<Vec<f64>>, name: &mut Vec<usize>, i: usize| {
        g.remove(i);
        g.iter_mut().for_each(|r| {
            r.remove(i);
        });
        name.remove(i);
    };
    let merge = |group: &mut Vec<usize>, from: usize, into: usize| group.iter_mut().filter(|x| **x == from - 1).for_each(|x| *x = into - 1);
    'all: loop {
        while g.len() > 1 {
            let n = g.len();
            // the package looks for the smallest link in a table that also holds the clusters' numbers
            let w = inside(&g, name.iter().min().map_or(1.0, |&v| v as f64));
            let Some((i, j)) = (0..n).flat_map(|i| (0..n).map(move |j| (i, j))).find(|&(i, j)| i != j && g[i][j] / w[j] >= 1.0 && g[j][i] / w[i] >= 1.0) else { break };
            merge(&mut group, name[i].min(name[j]), name[i].max(name[j]));
            name[j] = name[i].max(name[j]);
            for c in 0..n {
                g[j][c] = g[j][c].max(g[i][c]);
            }
            for r in g.iter_mut() {
                r[j] = r[j].max(r[i]);
            }
            drop(&mut g, &mut name, i);
        }
        let n = g.len();
        if n > 1 {
            let w = inside(&g, f64::INFINITY);
            for i in 0..n {
                if !(0..n).any(|r| r != i && g[r][i] / w[i] >= separation) {
                    continue;
                }
                let mut host = usize::from(i == 0);
                for r in (0..n).filter(|&r| r != i) {
                    if g[r][i] > g[host][i] {
                        host = r;
                    }
                }
                merge(&mut group, name[i], name[host]);
                let col: Vec<f64> = g.iter().map(|r| r[i]).collect();
                for c in 0..n {
                    g[host][c] = g[host][c].max(g[i][c]);
                }
                for (r, v) in g.iter_mut().zip(&col) {
                    r[host] = r[host].max(*v);
                }
                drop(&mut g, &mut name, i);
                continue 'all;
            }
        }
        return group;
    }
}

pub fn samspectral(x: &[f64], n: usize, d: usize, p: &Params) -> Result<SamSpectral, String> {
    if d == 0 || x.len() != n * d {
        return Err(format!("SamSPECTRAL: {} values for {n} events x {d} channels", x.len()));
    }
    if n < 50 {
        return Err(format!("SamSPECTRAL needs 50 or more events; there are {n}"));
    }
    if x.iter().any(|v| !v.is_finite()) {
        return Err("SamSPECTRAL: a value is not a number".into());
    }
    if !(p.sigma > 0.0 && p.separation > 0.0 && p.beta > 0.0 && p.communities >= 50 && p.max_clusters >= 5) {
        return Err("SamSPECTRAL: sigma, the separation factor and beta must be above 0, with 50 or more communities".into());
    }
    let y = scaled(x, n, d);
    let society = communities(&y, n, d, p.communities);
    let m = society.centre.len();
    crate::cancel::here();
    let c = conductance(&y, d, &society, p);
    let degree: Vec<f64> = c.chunks_exact(m).map(|r| r.iter().sum()).collect();
    let linked: Vec<usize> = (0..m).filter(|&i| degree[i] > 0.0).collect();
    let ml = linked.len();
    let want = (2 * p.max_clusters).max(p.k.unwrap_or(0) + 1).min(ml);
    if want < 5 {
        return Err(format!("only {ml} of {m} communities have a neighbour: lower the scale (sigma), or map more events"));
    }
    let l: Vec<f64> = linked.iter().flat_map(|&a| linked.iter().map(move |&b| (a, b))).map(|(a, b)| c[a * m + b] / (degree[a] * degree[b]).sqrt()).collect();
    crate::cancel::here();
    let (values, vectors) = crate::phate::top_eigen(&l, ml, want, p.seed)?;
    let values = values[..want].to_vec();
    let k = p.k.unwrap_or_else(|| knee(&values)).clamp(2, want);
    let mut rows = vec![0.0; ml * k];
    for i in 0..ml {
        let size = (0..k).map(|v| vectors[v][i].powi(2)).sum::<f64>().sqrt();
        if size > 0.0 {
            for v in 0..k {
                rows[i * k + v] = vectors[v][i] / size;
            }
        }
    }
    let km = kmeans(&rows, ml, k, k, p.starts, 200, p.seed)?;
    let mut of = vec![usize::MAX; m]; // cluster of each community
    for (at, &i) in linked.iter().enumerate() {
        of[i] = km.labels[at];
    }
    let mut link = vec![vec![0.0f64; k]; k];
    for (at, &a) in linked.iter().enumerate() {
        for &b in &linked[at + 1..] {
            let (i, j, v) = (of[a], of[b], c[a * m + b]);
            if v > link[i][j] {
                link[i][j] = v;
                link[j][i] = v;
            }
        }
    }
    let group = join(link, p.separation);
    let mut size = vec![0usize; k];
    for (i, mem) in society.members.iter().enumerate() {
        if of[i] != usize::MAX {
            size[group[of[i]]] += mem.len();
        }
    }
    let mut order: Vec<usize> = (0..k).filter(|&g| size[g] > 0).collect();
    order.sort_by_key(|&g| std::cmp::Reverse(size[g]));
    let mut labels = vec![0; n];
    for (i, mem) in society.members.iter().enumerate() {
        if of[i] != usize::MAX {
            let rank = order.iter().position(|&g| g == group[of[i]]).map_or(0, |r| r + 1);
            mem.iter().for_each(|&e| labels[e] = rank);
        }
    }
    Ok(SamSpectral { labels, clusters: order.len(), society, eigenvalues: values, before_joining: k })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    /// A ring around a ball: no straight cut separates them. The ring itself is cut into pieces, as SamSPECTRAL 1.68.0
    /// cuts it (3 to 5 of them on four such rings), but no piece holds events of the ball.
    #[test]
    fn a_ring_and_the_ball_inside_it_are_never_mixed() {
        let mut rng = Rng::new(3);
        let mut x = Vec::new();
        for i in 0..3000 {
            let t = std::f64::consts::TAU * rng.next_f64();
            let r = if i < 2000 { 10.0 + 0.8 * (rng.next_f64() - 0.5) } else { 3.0 * rng.next_f64().sqrt() };
            x.extend([r * t.cos(), r * t.sin()]);
        }
        let s = samspectral(&x, 3000, 2, &Params { communities: 500, ..Params::default() }).unwrap();
        let ball: std::collections::BTreeSet<usize> = s.labels[2000..].iter().copied().filter(|&l| l > 0).collect();
        assert_eq!(ball.len(), 1, "the ball is one cluster");
        assert!(s.labels[..2000].iter().all(|l| !ball.contains(l)) && (3..=7).contains(&s.clusters), "{} clusters", s.clusters);
    }

    #[test]
    fn communities_hold_every_event_once() {
        let mut rng = Rng::new(9);
        let x: Vec<f64> = (0..6000).map(|_| rng.next_f64()).collect();
        let s = communities(&x, 2000, 3, 200);
        let mut all: Vec<usize> = s.members.concat();
        all.sort_unstable();
        assert_eq!(all, (0..2000).collect::<Vec<_>>());
        assert!((96..=220).contains(&s.centre.len()), "{}", s.centre.len());
    }

    #[test]
    fn a_cluster_joins_the_neighbour_it_is_tied_to_and_no_other() {
        let g = join(vec![vec![1.0, 0.8, 0.01], vec![0.8, 1.0, 0.01], vec![0.01, 0.01, 1.0]], 0.5);
        assert!(g[0] == g[1] && g[2] != g[0]);
        let g = join(vec![vec![1.0, 0.8, 0.01], vec![0.8, 1.0, 0.01], vec![0.01, 0.01, 1.0]], 0.9);
        assert!(g[0] != g[1]);
    }

    #[test]
    fn bad_input_is_refused() {
        assert!(samspectral(&[0.0; 20], 10, 2, &Params::default()).is_err());
        assert!(samspectral(&[f64::NAN; 200], 100, 2, &Params::default()).is_err());
    }
}
