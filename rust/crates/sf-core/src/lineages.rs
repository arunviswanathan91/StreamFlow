//! Branching trajectories over clusters.
//!
//! * [`paga`]: how strongly each two clusters are joined in the cells' neighbour graph, against what chance would give
//!   (partition-based graph abstraction, Wolf et al. 2019, the model of its connectivity measure).
//! * [`lineages`]: from a starting cluster along a tree over the clusters to every end (Street et al. 2018, Slingshot,
//!   step 1).
//! * [`curves`]: a smooth curve per lineage, fitted together so that lineages agree where they share cells, and each
//!   cell's place along it (Slingshot, step 2: simultaneous principal curves after Hastie and Stuetzle 1989).
//!
//! Written from the papers.

/// Connectivity 0-1 of every two of `g` clusters (row-major, symmetric, zero diagonal): the edges found between them
/// divided by the edges expected if every edge end were placed at random, at most 1. `knn` holds `k` neighbours per
/// cell; cells without a cluster are left out with their edges.
pub fn paga(knn: &[u32], n: usize, k: usize, labels: &[Option<usize>], g: usize) -> Result<Vec<f64>, String> {
    if knn.len() != n * k || labels.len() != n || labels.iter().flatten().any(|&l| l >= g) {
        return Err("the neighbours and the cluster labels do not fit together".into());
    }
    let mut size = vec![0.0f64; g];
    labels.iter().flatten().for_each(|&l| size[l] += 1.0);
    let total: f64 = size.iter().sum();
    let mut between = vec![0.0f64; g * g];
    let mut out_edges = vec![0.0f64; g];
    for i in 0..n {
        let Some(a) = labels[i] else { continue };
        for &j in &knn[i * k..(i + 1) * k] {
            let Some(b) = labels[j as usize] else { continue };
            out_edges[a] += 1.0;
            if a != b {
                between[a * g + b] += 1.0;
                between[b * g + a] += 1.0;
            }
        }
    }
    Ok((0..g * g).map(|q| {
        let (a, b) = (q / g, q % g);
        let chance = (out_edges[a] * size[b] + out_edges[b] * size[a]) / (total - 1.0).max(1.0);
        if a == b || between[q] == 0.0 { 0.0 } else if chance > 0.0 { (between[q] / chance).min(1.0) } else { 1.0 }
    }).collect())
}

/// The strongest tree over a symmetric `g` x `g` strength matrix (0 = not joined), and the paths from `start` to each
/// of its ends. Clusters that nothing joins to `start` are in no lineage.
pub fn lineages(strength: &[f64], g: usize, start: usize) -> Result<Vec<Vec<usize>>, String> {
    if strength.len() != g * g || start >= g {
        return Err("the starting cluster is not one of the clusters".into());
    }
    let mut inside = vec![false; g];
    let mut parent = vec![usize::MAX; g];
    inside[start] = true;
    loop {
        // Prim: the strongest link from inside to outside
        let best = (0..g).filter(|&a| inside[a]).flat_map(|a| (0..g).map(move |b| (a, b))).filter(|&(a, b)| !inside[b] && strength[a * g + b] > 0.0).max_by(|x, y| strength[x.0 * g + x.1].total_cmp(&strength[y.0 * g + y.1]));
        let Some((a, b)) = best else { break };
        parent[b] = a;
        inside[b] = true;
    }
    let ends: Vec<usize> = (0..g).filter(|&c| inside[c] && c != start && !parent.contains(&c)).collect();
    if ends.is_empty() {
        return Err("no other cluster is joined to the starting one".into());
    }
    Ok(ends.into_iter().map(|e| {
        let mut path = vec![e];
        while path[path.len() - 1] != start {
            path.push(parent[path[path.len() - 1]]);
        }
        path.reverse();
        path
    }).collect())
}

pub struct Curves {
    /// Cells x lineages: the cell's distance along the curve from its start; NaN where the cell is not on that lineage.
    pub time: Vec<f64>,
    /// Cells x lineages, 0-1: how much of the cell belongs to the lineage.
    pub weight: Vec<f64>,
    /// One curve per lineage: points in order, `d` values each.
    pub curve: Vec<Vec<f64>>,
    pub rounds: usize,
}

const POINTS: usize = 60;

/// Nearest place of `x` on a curve: (distance along it, squared distance from it).
fn project(x: &[f64], curve: &[f64], along: &[f64], d: usize) -> (f64, f64) {
    let mut best = (0.0, f64::INFINITY);
    for s in 0..along.len() - 1 {
        let (p, q) = (&curve[s * d..(s + 1) * d], &curve[(s + 1) * d..(s + 2) * d]);
        let len2: f64 = p.iter().zip(q).map(|(a, b)| (b - a).powi(2)).sum();
        let t = if len2 > 0.0 { (x.iter().zip(p).zip(q).map(|((x, a), b)| (x - a) * (b - a)).sum::<f64>() / len2).clamp(0.0, 1.0) } else { 0.0 };
        let far: f64 = x.iter().zip(p).zip(q).map(|((x, a), b)| (x - a - t * (b - a)).powi(2)).sum();
        if far < best.1 {
            best = (along[s] + t * (along[s + 1] - along[s]), far);
        }
    }
    best
}

fn lengths(curve: &[f64], d: usize) -> Vec<f64> {
    let mut s = vec![0.0];
    for i in 1..curve.len() / d {
        s.push(s[i - 1] + (0..d).map(|j| (curve[i * d + j] - curve[(i - 1) * d + j]).powi(2)).sum::<f64>().sqrt());
    }
    s
}

/// Weighted local straight-line fit of every marker against the place along the curve, at `at` (tricube window over
/// the nearest third of the weight).
fn smooth(order: &[(f64, usize, f64)], x: &[f64], d: usize, at: &[f64]) -> Vec<f64> {
    let total: f64 = order.iter().map(|o| o.2).sum();
    let mut out = Vec::with_capacity(at.len() * d);
    for &t in at {
        // window: grow from t until it holds a third of the weight
        let mut hi = order.partition_point(|o| o.0 < t);
        let mut lo = hi;
        let mut w = 0.0;
        while w < total / 3.0 && (lo > 0 || hi < order.len()) {
            if hi >= order.len() || (lo > 0 && t - order[lo - 1].0 <= order[hi].0 - t) {
                lo -= 1;
                w += order[lo].2;
            } else {
                w += order[hi].2;
                hi += 1;
            }
        }
        let h = order[lo..hi].iter().map(|o| (o.0 - t).abs()).fold(0.0, f64::max).max(1e-12) * 1.0001;
        let (mut s0, mut s1, mut s2) = (0.0, 0.0, 0.0);
        let (mut y0, mut y1) = (vec![0.0; d], vec![0.0; d]);
        for &(u, i, wt) in &order[lo..hi] {
            let v = u - t;
            let k = wt * (1.0 - (v.abs() / h).powi(3)).powi(3);
            s0 += k;
            s1 += k * v;
            s2 += k * v * v;
            for j in 0..d {
                y0[j] += k * x[i * d + j];
                y1[j] += k * v * x[i * d + j];
            }
        }
        let det = s0 * s2 - s1 * s1;
        for j in 0..d {
            out.push(if det > 1e-9 * s0 * s2 { (s2 * y0[j] - s1 * y1[j]) / det } else { y0[j] / s0.max(1e-300) });
        }
    }
    out
}

/// The curves of `paths` (from [`lineages`]) through cells `x` (row-major, `d` markers) with their cluster labels.
pub fn curves(x: &[f64], d: usize, labels: &[Option<usize>], paths: &[Vec<usize>], most_rounds: usize) -> Result<Curves, String> {
    let n = labels.len();
    if d == 0 || x.len() != n * d || x.iter().any(|v| !v.is_finite()) || paths.is_empty() {
        return Err("the curves need finite values, labels and lineages".into());
    }
    let g = paths.iter().flatten().max().unwrap_or(&0) + 1;
    let mut size = vec![0.0f64; g];
    let mut centre = vec![0.0f64; g * d];
    for (i, l) in labels.iter().enumerate() {
        if let Some(l) = l.filter(|&l| l < g) {
            size[l] += 1.0;
            (0..d).for_each(|j| centre[l * d + j] += x[i * d + j]);
        }
    }
    if paths.iter().flatten().any(|&c| size[c] < 5.0) {
        return Err("a cluster on the way has fewer than five cells".into());
    }
    (0..g * d).filter(|q| size[q / d] > 0.0).for_each(|q| centre[q] /= size[q / d]);
    let m = paths.len();
    // a cell belongs at first to every lineage its cluster is on
    let mut weight: Vec<f64> = (0..n * m).map(|q| if labels[q / m].is_some_and(|l| paths[q % m].contains(&l)) { 1.0 } else { 0.0 }).collect();
    let mine = weight.clone();
    let mut curve: Vec<Vec<f64>> = paths.iter().map(|p| p.iter().flat_map(|&c| centre[c * d..(c + 1) * d].to_vec()).collect()).collect();
    let mut time = vec![f64::NAN; n * m];
    let mut miss = f64::INFINITY;
    let mut rounds = 0;
    for round in 0..most_rounds.max(1) {
        rounds = round + 1;
        // each cell's place and distance on every lineage it may be on
        let mut far = vec![f64::INFINITY; n * m];
        let mut sum = 0.0;
        for (l, c) in curve.iter().enumerate() {
            let along = lengths(c, d);
            for i in (0..n).filter(|i| mine[i * m + l] > 0.0) {
                (time[i * m + l], far[i * m + l]) = project(&x[i * d..(i + 1) * d], c, &along, d);
            }
        }
        for i in 0..n {
            let best = (0..m).map(|l| far[i * m + l]).fold(f64::INFINITY, f64::min);
            if !best.is_finite() {
                continue;
            }
            sum += best;
            // shared cells stay on both lineages as long as both pass equally near
            for l in 0..m {
                weight[i * m + l] = if mine[i * m + l] == 0.0 { 0.0 } else if far[i * m + l] <= best { 1.0 } else { (best / far[i * m + l]).sqrt() };
            }
        }
        if (miss - sum).abs() <= 1e-3 * sum.max(1e-300) {
            break;
        }
        miss = sum;
        let mut next: Vec<Vec<f64>> = Vec::with_capacity(m);
        let mut grid: Vec<Vec<f64>> = Vec::with_capacity(m);
        for l in 0..m {
            let mut order: Vec<(f64, usize, f64)> = (0..n).filter(|i| weight[i * m + l] > 0.0).map(|i| (time[i * m + l], i, weight[i * m + l])).collect();
            order.sort_by(|a, b| a.0.total_cmp(&b.0));
            let (lo, hi) = (order[0].0, order[order.len() - 1].0);
            let at: Vec<f64> = (0..POINTS).map(|k| lo + (hi - lo) * k as f64 / (POINTS - 1) as f64).collect();
            next.push(smooth(&order, x, d, &at));
            grid.push(at.iter().map(|t| t - lo).collect());
        }
        if m > 1 {
            // where lineages share cells their curves are drawn to their mean, less and less towards the branch
            let shared_until: Vec<f64> = (0..m).map(|l| {
                let mut t: Vec<f64> = (0..n).filter(|i| (0..m).filter(|&k| mine[i * m + k] > 0.0).count() > 1 && mine[i * m + l] > 0.0).map(|i| time[i * m + l]).collect();
                t.sort_by(f64::total_cmp);
                if t.is_empty() { 0.0 } else { crate::stats::percentile_sorted(&t, 95.0) }
            }).collect();
            let old = next.clone();
            for l in 0..m {
                if shared_until[l] <= 0.0 {
                    continue;
                }
                for p in 0..POINTS {
                    let u = grid[l][p] / shared_until[l];
                    if u >= 1.0 {
                        break;
                    }
                    let pull = 1.0 - u.powi(3);
                    // the same share of the common stretch on the other lineages
                    let mut avg = vec![0.0; d];
                    for k in 0..m {
                        let along = &grid[k];
                        let want = u * shared_until[k];
                        let q = along.partition_point(|a| *a < want).clamp(1, POINTS - 1);
                        let f = ((want - along[q - 1]) / (along[q] - along[q - 1]).max(1e-300)).clamp(0.0, 1.0);
                        for (j, a) in avg.iter_mut().enumerate() {
                            *a += (old[k][(q - 1) * d + j] * (1.0 - f) + old[k][q * d + j] * f) / m as f64;
                        }
                    }
                    for j in 0..d {
                        next[l][p * d + j] = pull * avg[j] + (1.0 - pull) * old[l][p * d + j];
                    }
                }
            }
        }
        curve = next;
    }
    // from the first cell on
    for l in 0..m {
        let lo = (0..n).map(|i| time[i * m + l]).filter(|t| t.is_finite()).fold(f64::INFINITY, f64::min);
        (0..n).for_each(|i| time[i * m + l] -= lo);
    }
    Ok(Curves { time, weight, curve, rounds })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    #[test]
    fn paga_counts_edges_against_chance() {
        // cells 0,1 | 2,3 | 4,5; one neighbour each: 0-1, 1-2, 2-3, 3-2, 4-5, 5-4
        let l: Vec<Option<usize>> = [0, 0, 1, 1, 2, 2].map(Some).to_vec();
        let c = paga(&[1, 2, 3, 2, 5, 4], 6, 1, &l, 3).unwrap();
        // clusters 0 and 1: one edge; chance (2 x 2 + 2 x 2) / 5 = 1.6
        assert!((c[1] - 0.625).abs() < 1e-12 && c[1] == c[3], "{c:?}");
        assert_eq!((c[0], c[2], c[5]), (0.0, 0.0, 0.0));
        assert!(paga(&[0], 1, 1, &[Some(4)], 3).is_err());
    }

    /// A stem from 0 to 10 along x, then two arms going up and down; the true place of each cell is known. The second
    /// cluster holds the fork itself, as a clustering that follows the data gives it.
    fn fork(n: usize, seed: u64) -> (Vec<f64>, Vec<Option<usize>>, Vec<f64>, Vec<usize>) {
        let mut r = Rng::new(seed);
        let mut g = |s: f64| s * (-2.0 * (1.0 - r.next_f64()).ln()).sqrt() * (std::f64::consts::TAU * r.next_f64()).cos();
        let (mut x, mut l, mut t, mut arm) = (vec![], vec![], vec![], vec![]);
        for i in 0..n {
            let u = 20.0 * (i as f64 + 0.5) / n as f64;
            let a = i % 2;
            let (px, py) = if u < 10.0 { (u, 0.0) } else { (10.0 + (u - 10.0) * 0.6, (u - 10.0) * 0.8 * if a == 0 { 1.0 } else { -1.0 }) };
            x.extend([px + g(0.4), py + g(0.4), g(0.4)]);
            l.push(Some(if u < 5.0 { 0 } else if u < 12.0 { 1 } else if u < 16.0 { 2 + a } else { 4 + a }));
            t.push(u);
            arm.push(a);
        }
        (x, l, t, arm)
    }

    #[test]
    fn a_fork_gives_two_lineages_that_put_the_cells_in_their_true_order() {
        let (x, l, t, arm) = fork(2400, 3);
        let knn = crate::graphcluster::knn(&x, 2400, 3, 15).unwrap();
        let c = paga(&knn, 2400, 15, &l, 6).unwrap();
        let mut p = lineages(&c, 6, 0).unwrap();
        p.sort();
        assert_eq!(p, vec![vec![0, 1, 2, 4], vec![0, 1, 3, 5]]);
        let r = curves(&x, 3, &l, &p, 15).unwrap();
        for side in 0..2 {
            let on: Vec<usize> = (0..2400).filter(|&i| arm[i] == side || t[i] < 10.0).collect();
            let (a, b): (Vec<f64>, Vec<f64>) = on.iter().map(|&i| (r.time[i * 2 + side], t[i])).unzip();
            let rho = crate::correlate::line(&a, &b).unwrap().rho;
            assert!(rho > 0.985, "lineage {side}: rho {rho} after {} rounds", r.rounds);
        }
        // the lineages agree on the stem, and a cell far out on one arm is not on the other
        let stem: Vec<f64> = (0..2400).filter(|&i| t[i] < 8.0).map(|i| (r.time[i * 2] - r.time[i * 2 + 1]).abs()).collect();
        assert!(crate::stats::median(&stem) < 0.4, "{}", crate::stats::median(&stem));
        assert!((0..2400).filter(|&i| t[i] > 15.0).all(|i| r.time[i * 2 + 1 - arm[i]].is_nan()));
    }

    #[test]
    fn a_line_is_one_lineage_and_an_island_is_in_none() {
        let s = [0.0, 0.9, 0.1, 0.0, 0.9, 0.0, 0.8, 0.0, 0.1, 0.8, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        assert_eq!(lineages(&s, 4, 0).unwrap(), vec![vec![0, 1, 2]]);
        assert_eq!(lineages(&s, 4, 1).unwrap().len(), 2);
        assert!(lineages(&s, 4, 3).is_err() && lineages(&s, 4, 9).is_err());
    }
}
