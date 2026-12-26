//! UMAP (McInnes, Healy & Melville 2018): a fuzzy neighbourhood graph on the data, then a force-directed
//! layout whose attraction/repulsion come from the cross-entropy between that graph and one defined on the
//! embedding by `q(d) = 1 / (1 + a d^(2b))`.
//!
//! 1. [`fuzzy_graph`]: for each point, `rho` = distance to its nearest neighbour and `sigma` solved so the
//!    memberships `exp(-(d - rho) / sigma)` over its neighbours sum to `log2(n_neighbors)`; the directed
//!    graph is symmetrised with the fuzzy union `a + b - a*b`. As in umap-learn, `n_neighbors` counts the
//!    point itself, so `n_neighbors - 1` real neighbours are used.
//! 2. [`find_ab`]: `a, b` from a least-squares fit of `q` to the target curve set by `min_dist` and `spread`.
//! 3. spectral initialisation (leading eigenvectors of the normalised graph by subspace iteration) so the
//!    layout starts with global structure, falling back to a seeded random start if that fails.
//! 4. stochastic gradient descent over edges sampled in proportion to their weight, with negative sampling
//!    for repulsion and a linearly decaying learning rate.
//!
//! The graph is deterministic given the neighbours and is checked against umap-learn exactly; the layout is
//! stochastic and is judged by neighbourhood preservation, not coordinates.
//!
//! densMAP (Narayan, Berger & Cho 2021, Nat Biotechnol 39:765) is the option [`UmapParams::dens_lambda`]: over
//! the last `dens_frac` of the epochs the layout also raises the correlation between each point's local radius
//! in the data and on the map, so dense populations stay compact and diffuse ones spread out, instead of UMAP's
//! roughly uniform packing. With `dens_lambda = 0` (the default) the layout is exactly plain UMAP.
//! [`umap_with_radii`] returns both radii for any run (umap-learn's `output_dens`).

use crate::nndescent::knn_graph as knn;
use crate::rng::Rng;

/// Fit `a, b` of `1 / (1 + a x^(2b))` to `1` for `x <= min_dist`, `exp(-(x - min_dist) / spread)` beyond,
/// on 300 points of `[0, 3 * spread]` (Levenberg-Marquardt from `(1, 1)`).
pub fn find_ab(min_dist: f64, spread: f64) -> Result<(f64, f64), String> {
    if !(min_dist >= 0.0 && spread > 0.0 && min_dist <= spread) || !min_dist.is_finite() || !spread.is_finite() {
        return Err(format!("need 0 <= min_dist <= spread (got {min_dist}, {spread})"));
    }
    let m = 300;
    let xs: Vec<f64> = (0..m).map(|i| 3.0 * spread * i as f64 / (m - 1) as f64).collect();
    let ys: Vec<f64> = xs.iter().map(|&x| if x <= min_dist { 1.0 } else { (-(x - min_dist) / spread).exp() }).collect();
    let (mut a, mut b, mut lambda) = (1.0f64, 1.0f64, 1e-3f64);
    let resid = |a: f64, b: f64| -> f64 { xs.iter().zip(&ys).map(|(&x, &y)| (1.0 / (1.0 + a * x.powf(2.0 * b)) - y).powi(2)).sum() };
    let mut cost = resid(a, b);
    for _ in 0..500 {
        let (mut jtj, mut jtr) = ([[0.0f64; 2]; 2], [0.0f64; 2]);
        for (&x, &y) in xs.iter().zip(&ys) {
            if x <= 0.0 {
                continue; // x^(2b) = 0 there: no gradient information (and ln x undefined)
            }
            let p = x.powf(2.0 * b);
            let f = 1.0 / (1.0 + a * p);
            let (da, db) = (-p * f * f, -a * p * 2.0 * x.ln() * f * f);
            let r = f - y;
            jtj[0][0] += da * da;
            jtj[0][1] += da * db;
            jtj[1][1] += db * db;
            jtr[0] += da * r;
            jtr[1] += db * r;
        }
        jtj[1][0] = jtj[0][1];
        let mut improved = false;
        for _ in 0..30 {
            let (h00, h11) = (jtj[0][0] * (1.0 + lambda) + 1e-300, jtj[1][1] * (1.0 + lambda) + 1e-300);
            let det = h00 * h11 - jtj[0][1] * jtj[1][0];
            if det.abs() < 1e-300 {
                lambda *= 10.0;
                continue;
            }
            let (sa, sb) = (-(h11 * jtr[0] - jtj[0][1] * jtr[1]) / det, -(-jtj[1][0] * jtr[0] + h00 * jtr[1]) / det);
            let (na, nb) = (a + sa, b + sb);
            if na > 0.0 && nb > 0.0 {
                let nc = resid(na, nb);
                if nc < cost {
                    let done = (cost - nc) < 1e-14 * cost.max(1e-30);
                    (a, b, cost, lambda) = (na, nb, nc, (lambda / 3.0).max(1e-12));
                    improved = true;
                    if done {
                        return Ok((a, b));
                    }
                    break;
                }
            }
            lambda *= 4.0;
        }
        if !improved {
            break;
        }
    }
    Ok((a, b))
}

#[derive(Debug, Clone)]
pub struct FuzzyGraph {
    pub n: usize,
    /// Symmetric fuzzy-union edges `(i, j, weight)` with `i < j`, weight in `(0, 1]`.
    pub edges: Vec<(u32, u32, f64)>,
    pub sigmas: Vec<f64>,
    pub rhos: Vec<f64>,
}

/// `rho` and `sigma` for one point from its (self-excluded) neighbour distances.
fn smooth_knn(dists: &[f64], target: f64) -> (f64, f64) {
    let rho = dists.iter().cloned().filter(|&d| d > 0.0).fold(f64::INFINITY, f64::min);
    let rho = if rho.is_finite() { rho } else { 0.0 };
    let (mut lo, mut hi, mut mid) = (0.0f64, f64::INFINITY, 1.0f64);
    for _ in 0..64 {
        let psum: f64 = dists
            .iter()
            .map(|&d| {
                let g = d - rho;
                if g > 0.0 {
                    (-g / mid).exp()
                } else {
                    1.0
                }
            })
            .sum();
        if (psum - target).abs() < 1e-5 {
            break;
        }
        if psum > target {
            hi = mid;
            mid = (lo + hi) / 2.0;
        } else {
            lo = mid;
            mid = if hi.is_infinite() { mid * 2.0 } else { (lo + hi) / 2.0 };
        }
    }
    (rho, mid)
}

/// The fuzzy simplicial set of the data for `n_neighbors` (which counts the point itself).
pub fn fuzzy_graph(data: &[f64], n: usize, d: usize, n_neighbors: usize) -> Result<FuzzyGraph, String> {
    if n_neighbors < 2 {
        return Err("n_neighbors must be at least 2".into());
    }
    let k = n_neighbors - 1;
    let nb = knn(data, n, d, k)?;
    let dist = |i: usize, j: usize| (0..d).map(|c| (data[i * d + c] - data[j * d + c]).powi(2)).sum::<f64>().sqrt();
    let target = (n_neighbors as f64).log2();
    let mut sigmas = vec![0.0; n];
    let mut rhos = vec![0.0; n];
    let mut directed: std::collections::HashMap<(u32, u32), f64> = std::collections::HashMap::with_capacity(n * k);
    let mut all_mean = 0.0;
    let mut row_dists: Vec<Vec<f64>> = Vec::with_capacity(n);
    for i in 0..n {
        let ds: Vec<f64> = nb[i * k..(i + 1) * k].iter().map(|&j| dist(i, j as usize)).collect();
        all_mean += ds.iter().sum::<f64>() / k as f64;
        row_dists.push(ds);
    }
    all_mean /= n as f64;
    for i in 0..n {
        let ds = &row_dists[i];
        let (rho, mut sigma) = smooth_knn(ds, target);
        let row_mean = ds.iter().sum::<f64>() / k as f64;
        // guard against a collapsing kernel (umap's MIN_K_DIST_SCALE = 1e-3)
        let floor = 1e-3 * if rho > 0.0 { row_mean } else { all_mean };
        if sigma < floor {
            sigma = floor;
        }
        rhos[i] = rho;
        sigmas[i] = sigma;
        for (&j, &dij) in nb[i * k..(i + 1) * k].iter().zip(ds) {
            let w = if dij - rho <= 0.0 || sigma == 0.0 { 1.0 } else { (-(dij - rho) / sigma).exp() };
            if w > 0.0 {
                directed.insert((i as u32, j), w);
            }
        }
    }
    let mut edges = Vec::new();
    for (&(i, j), &a) in &directed {
        if i < j {
            let b = directed.get(&(j, i)).copied().unwrap_or(0.0);
            edges.push((i, j, a + b - a * b));
        } else if !directed.contains_key(&(j, i)) {
            edges.push((j, i, a)); // one-way edge stored under its (smaller, larger) key
        }
    }
    edges.sort_by_key(|e| (e.0, e.1));
    Ok(FuzzyGraph { n, edges, sigmas, rhos })
}

#[derive(Debug, Clone)]
pub struct UmapParams {
    pub n_neighbors: usize,
    pub min_dist: f64,
    pub spread: f64,
    /// `None` = 500 for up to 10,000 points, else 200 (umap-learn's rule), plus 200 when densMAP is on.
    pub n_epochs: Option<usize>,
    pub negative_sample_rate: usize,
    pub learning_rate: f64,
    pub seed: u64,
    /// densMAP (Narayan, Berger & Cho 2021): weight `lambda` of the density-preservation term. `0` = plain UMAP
    /// (the default here); the paper's and umap-learn's densMAP default is 2.0.
    pub dens_lambda: f64,
    /// densMAP: the share of epochs, at the end, during which the density term is optimised (paper: 0.3).
    pub dens_frac: f64,
    /// densMAP: added to the variance of the map's log radii before dividing by it, so the correlation's gradient
    /// stays finite while the map's radii are still nearly equal (paper: 0.1).
    pub dens_var_shift: f64,
}

impl Default for UmapParams {
    fn default() -> Self {
        UmapParams { n_neighbors: 15, min_dist: 0.1, spread: 1.0, n_epochs: None, negative_sample_rate: 5, learning_rate: 1.0, seed: 42, dens_lambda: 0.0, dens_frac: 0.3, dens_var_shift: 0.1 }
    }
}

impl UmapParams {
    /// densMAP with the paper's settings (lambda 2, last 30 % of the epochs, variance shift 0.1).
    pub fn densmap() -> Self {
        UmapParams { dens_lambda: 2.0, ..Default::default() }
    }
}

/// A map with the local radii densMAP compares (umap-learn's `output_dens`).
#[derive(Debug, Clone)]
pub struct UmapOutput {
    /// `n x 2`, row-major.
    pub embedding: Vec<f64>,
    /// Per point, `ln(1e-8 + sum_j w_ij d_ij^2 / sum_j w_ij)` over its edges of the data's fuzzy graph: the
    /// log of the membership-weighted mean squared distance to its neighbours, i.e. how spread out the data are
    /// around it (large = sparse). Identical to umap-learn's `rad_orig`.
    pub log_radius_data: Vec<f64>,
    /// The same on the finished map, from a fuzzy graph built on the map with the same `n_neighbors`. Its
    /// correlation with `log_radius_data` says how faithfully the map shows local density.
    pub log_radius_map: Vec<f64>,
}

/// Log local radius of each point: `ln(1e-8 + sum_j w_ij |p_i - p_j|^2 / sum_j w_ij)` over the undirected
/// weighted `edges` (each counts for both ends) of `points` (`n x dim`). Narayan et al. 2021, eq. (2) of the
/// main text with the fuzzy memberships as weights; the 1e-8 is umap-learn's guard against `ln 0`.
pub fn log_local_radii(points: &[f64], dim: usize, n: usize, edges: &[(u32, u32, f64)]) -> Vec<f64> {
    let mut num = vec![0.0; n];
    let mut den = vec![0.0; n];
    for &(i, j, w) in edges {
        let (i, j) = (i as usize, j as usize);
        let d2: f64 = (0..dim).map(|c| (points[i * dim + c] - points[j * dim + c]).powi(2)).sum();
        num[i] += w * d2;
        num[j] += w * d2;
        den[i] += w;
        den[j] += w;
    }
    // a point without edges has no measurable radius; give it the smallest one rather than NaN
    num.iter().zip(&den).map(|(&a, &b)| (1e-8 + if b > 0.0 { a / b } else { 0.0 }).ln()).collect()
}

fn clip(v: f64) -> f64 {
    v.clamp(-4.0, 4.0)
}

/// The two leading non-trivial eigenvectors of the normalised graph `D^-1/2 W D^-1/2` of ONE connected piece
/// (`adj` in the piece's own node numbering): umap-learn's spectral layout of that piece. `None` when it cannot
/// be computed.
///
/// Block subspace iteration with the known trivial eigenvector (`sqrt(degree)`) projected out, a few guard
/// vectors beyond the two wanted, and a Rayleigh-Ritz step, run until the two leading values stop changing.
/// (A fixed 300 rounds on three vectors, as before, had not converged when eigenvalues are close, which they
/// are for a trajectory or overlapping populations: the layout then differed from umap-learn's and from seed
/// to seed.)
fn spectral_coords(adj: &[Vec<(u32, f64)>], rng: &mut Rng) -> Option<Vec<[f64; 2]>> {
    let n = adj.len();
    if n < 4 {
        return None;
    }
    let deg: Vec<f64> = adj.iter().map(|a| a.iter().map(|e| e.1).sum()).collect();
    if deg.iter().any(|&d| !(d > 0.0)) {
        return None;
    }
    let isq: Vec<f64> = deg.iter().map(|d| 1.0 / d.sqrt()).collect();
    let trivial: Vec<f64> = {
        let norm = deg.iter().sum::<f64>().sqrt();
        deg.iter().map(|d| d.sqrt() / norm).collect()
    };
    let dotp = |a: &[f64], b: &[f64]| a.iter().zip(b).map(|(x, y)| x * y).sum::<f64>();
    // (M + I) / 2 has the eigenvectors of M with a non-negative spectrum; the trivial direction is removed
    let apply = |v: &[f64]| -> Vec<f64> {
        let mut out: Vec<f64> = (0..n).map(|i| 0.5 * (adj[i].iter().map(|&(j, w)| w * isq[i] * isq[j as usize] * v[j as usize]).sum::<f64>() + v[i])).collect();
        let t = dotp(&out, &trivial);
        out.iter_mut().zip(&trivial).for_each(|(x, y)| *x -= t * y);
        out
    };
    let orthonormalise = |v: &mut Vec<Vec<f64>>| -> bool {
        for a in 0..v.len() {
            for _ in 0..2 {
                for b in 0..a {
                    let d = dotp(&v[a], &v[b]);
                    let vb = v[b].clone();
                    v[a].iter_mut().zip(&vb).for_each(|(x, y)| *x -= d * y);
                }
            }
            let norm = dotp(&v[a], &v[a]).sqrt();
            if !(norm > 1e-200) {
                return false;
            }
            v[a].iter_mut().for_each(|x| *x /= norm);
        }
        true
    };
    let block = 8.min(n - 2);
    let mut v: Vec<Vec<f64>> = (0..block).map(|_| apply(&(0..n).map(|_| rng.next_f64() - 0.5).collect::<Vec<_>>())).collect();
    if !orthonormalise(&mut v) {
        return None;
    }
    let mut last = [f64::NAN; 2];
    for round in 0..4000 {
        v = v.iter().map(|x| apply(x)).collect();
        if !orthonormalise(&mut v) {
            return None;
        }
        if round % 10 != 9 {
            continue;
        }
        // Rayleigh-Ritz: the best eigenvector estimates inside the current block
        let av: Vec<Vec<f64>> = v.iter().map(|x| apply(x)).collect();
        let mut t = vec![0.0; block * block];
        for a in 0..block {
            for b in a..block {
                let x = 0.5 * (dotp(&v[a], &av[b]) + dotp(&v[b], &av[a]));
                t[a * block + b] = x;
                t[b * block + a] = x;
            }
        }
        let (vals, vecs) = crate::linalg::sym_eig(&t, block).ok()?;
        v = (0..block).map(|c| (0..n).map(|i| (0..block).map(|a| vecs[a * block + c] * v[a][i]).sum()).collect()).collect();
        let now = [vals[0], vals[1]];
        if (now[0] - last[0]).abs() <= 1e-10 * now[0].abs() && (now[1] - last[1]).abs() <= 1e-10 * now[1].abs() {
            break;
        }
        last = now;
    }
    let out: Vec<[f64; 2]> = (0..n).map(|i| [v[0][i], v[1][i]]).collect();
    out.iter().all(|p| p[0].is_finite() && p[1].is_finite()).then_some(out)
}

/// Starting layout, as umap-learn makes it. One connected graph: its spectral layout. A graph in several
/// pieces (well-separated populations have no neighbours in common): each piece gets its own spectral layout,
/// and the pieces are placed where their centres lie in the DATA (the two main axes of the centres), each
/// given room in proportion to its distance from the nearest other piece. Without that, pieces started
/// wherever a degenerate eigenvector put them and the arrangement of islands on the map was arbitrary.
/// Finally the largest coordinate is scaled to 10, a little normal noise is added, and each axis is stretched
/// to `[0, 10]`. `None` when no layout can be computed.
fn spectral_init(data: &[f64], d: usize, g: &FuzzyGraph, rng: &mut Rng) -> Option<Vec<f64>> {
    let n = g.n;
    if n < 4 {
        return None;
    }
    // connected pieces
    let mut parent: Vec<usize> = (0..n).collect();
    fn find(p: &mut [usize], mut x: usize) -> usize {
        while p[x] != x {
            p[x] = p[p[x]];
            x = p[x];
        }
        x
    }
    for &(i, j, _) in &g.edges {
        let (a, b) = (find(&mut parent, i as usize), find(&mut parent, j as usize));
        if a != b {
            parent[a] = b;
        }
    }
    let mut piece_of = vec![usize::MAX; n];
    let mut pieces: Vec<Vec<usize>> = Vec::new();
    for i in 0..n {
        let r = find(&mut parent, i);
        if piece_of[r] == usize::MAX {
            piece_of[r] = pieces.len();
            pieces.push(Vec::new());
        }
        let p = piece_of[r];
        piece_of[i] = p;
        pieces[p].push(i);
    }
    let local_layout = |members: &[usize], rng: &mut Rng| -> Vec<[f64; 2]> {
        let mut local = vec![u32::MAX; n];
        members.iter().enumerate().for_each(|(k, &i)| local[i] = k as u32);
        let mut adj: Vec<Vec<(u32, f64)>> = vec![Vec::new(); members.len()];
        for &(i, j, w) in &g.edges {
            if local[i as usize] != u32::MAX && local[j as usize] != u32::MAX {
                adj[local[i as usize] as usize].push((local[j as usize], w));
                adj[local[j as usize] as usize].push((local[i as usize], w));
            }
        }
        // a piece too small for a spectral layout (or a failed one) starts as a small random cloud
        spectral_coords(&adj, rng).unwrap_or_else(|| members.iter().map(|_| [rng.next_f64() - 0.5, rng.next_f64() - 0.5]).collect())
    };
    let mut y = vec![0.0; n * 2];
    if pieces.len() == 1 {
        let all: Vec<usize> = (0..n).collect();
        for (i, p) in local_layout(&all, rng).into_iter().enumerate() {
            y[2 * i] = p[0];
            y[2 * i + 1] = p[1];
        }
    } else {
        // centres of the pieces in the data, projected on their two main axes
        let k = pieces.len();
        let centres: Vec<Vec<f64>> = pieces.iter().map(|m| (0..d).map(|c| m.iter().map(|&i| data[i * d + c]).sum::<f64>() / m.len() as f64).collect()).collect();
        let mean: Vec<f64> = (0..d).map(|c| centres.iter().map(|x| x[c]).sum::<f64>() / k as f64).collect();
        let mut cov = vec![0.0; d * d];
        for x in &centres {
            for a in 0..d {
                for b in 0..d {
                    cov[a * d + b] += (x[a] - mean[a]) * (x[b] - mean[b]);
                }
            }
        }
        let (_, vecs) = crate::linalg::sym_eig(&cov, d).ok()?;
        let axis = |c: usize| -> Vec<f64> { (0..d).map(|a| if c < d { vecs[a * d + c] } else { 0.0 }).collect() };
        let (ax0, ax1) = (axis(0), axis(1));
        let meta: Vec<[f64; 2]> = centres.iter().map(|x| [(0..d).map(|a| (x[a] - mean[a]) * ax0[a]).sum(), (0..d).map(|a| (x[a] - mean[a]) * ax1[a]).sum()]).collect();
        for (p, members) in pieces.iter().enumerate() {
            // room for this piece: half the distance to the nearest other centre on the meta layout
            let nearest = (0..k).filter(|q| *q != p).map(|q| ((meta[p][0] - meta[q][0]).powi(2) + (meta[p][1] - meta[q][1]).powi(2)).sqrt()).fold(f64::INFINITY, f64::min);
            let room = if nearest.is_finite() && nearest > 0.0 { nearest / 2.0 } else { 1.0 };
            let local = local_layout(members, rng);
            let span = local.iter().fold(0.0f64, |m, q| m.max(q[0].abs()).max(q[1].abs())).max(1e-300);
            for (q, &i) in local.iter().zip(members) {
                y[2 * i] = meta[p][0] + q[0] / span * room;
                y[2 * i + 1] = meta[p][1] + q[1] / span * room;
            }
        }
    }
    if y.iter().any(|x| !x.is_finite()) {
        return None;
    }
    let maxabs = y.iter().fold(0.0f64, |m, x| m.max(x.abs()));
    if maxabs == 0.0 {
        return None;
    }
    let mut gauss = || {
        let (u1, u2) = (rng.next_f64().max(1e-300), rng.next_f64());
        (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos()
    };
    for val in y.iter_mut() {
        *val = *val * (10.0 / maxabs) + 1e-4 * gauss();
    }
    for c in 0..2 {
        let (lo, hi) = (0..n).fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), i| (l.min(y[2 * i + c]), h.max(y[2 * i + c])));
        if hi > lo {
            (0..n).for_each(|i| y[2 * i + c] = 10.0 * (y[2 * i + c] - lo) / (hi - lo));
        }
    }
    Some(y)
}

/// Attractive step size for an edge at squared embedding distance `d2` (zero at `d2 = 0`).
pub fn attraction_coeff(d2: f64, a: f64, b: f64) -> f64 {
    if d2 > 0.0 {
        -2.0 * a * b * d2.powf(b - 1.0) / (a * d2.powf(b) + 1.0)
    } else {
        0.0
    }
}

/// Repulsive step size for a negative sample at squared distance `d2`.
pub fn repulsion_coeff(d2: f64, a: f64, b: f64, gamma: f64) -> f64 {
    if d2 > 0.0 {
        2.0 * gamma * b / ((0.001 + d2) * (a * d2.powf(b) + 1.0))
    } else {
        0.0
    }
}

/// UMAP (or densMAP when `params.dens_lambda > 0`) of `data` (`n x d`, row-major); returns `n x 2` coordinates.
pub fn umap(data: &[f64], n: usize, d: usize, params: &UmapParams) -> Result<Vec<f64>, String> {
    layout(data, n, d, params).map(|(y, _)| y)
}

/// [`umap`] plus the local radii of every point in the data and on the map (umap-learn's `output_dens`), for
/// colouring a map by how dense the data really are around each event. Works with densMAP on or off.
///
/// One deliberate difference from umap-learn: the map radius uses squared distances like the data radius (and
/// like the paper's definition), where umap-learn's `rad_emb` averages unsquared map distances.
pub fn umap_with_radii(data: &[f64], n: usize, d: usize, params: &UmapParams) -> Result<UmapOutput, String> {
    let (embedding, kept) = layout(data, n, d, params)?;
    let log_radius_data = log_local_radii(data, d, n, &kept);
    let g = fuzzy_graph(&embedding, n, 2, params.n_neighbors)?;
    let log_radius_map = log_local_radii(&embedding, 2, n, &g.edges);
    Ok(UmapOutput { embedding, log_radius_data, log_radius_map })
}

/// The layout and the data graph's edges that took part in it (those not pruned as too weak to be sampled).
fn layout(data: &[f64], n: usize, d: usize, params: &UmapParams) -> Result<(Vec<f64>, Vec<(u32, u32, f64)>), String> {
    if data.len() != n * d || d == 0 {
        return Err("UMAP input must be a non-empty n x d matrix".into());
    }
    if data.iter().any(|v| !v.is_finite()) {
        return Err("UMAP input contains non-finite values".into());
    }
    if params.n_neighbors >= n {
        return Err(format!("n_neighbors ({}) must be smaller than the number of points ({n})", params.n_neighbors));
    }
    if !(params.dens_lambda >= 0.0 && params.dens_lambda.is_finite()) {
        return Err(format!("densMAP lambda must be 0 (off) or positive (got {})", params.dens_lambda));
    }
    if !(0.0..=1.0).contains(&params.dens_frac) {
        return Err(format!("densMAP fraction of epochs must be between 0 and 1 (got {})", params.dens_frac));
    }
    if !(params.dens_var_shift >= 0.0 && params.dens_var_shift.is_finite()) {
        return Err(format!("densMAP variance shift must be 0 or positive (got {})", params.dens_var_shift));
    }
    let densmap = params.dens_lambda > 0.0;
    let (a, b) = find_ab(params.min_dist, params.spread)?;
    let graph = fuzzy_graph(data, n, d, params.n_neighbors)?;
    // densMAP gets 200 more epochs by default, as in umap-learn: the density term needs time to settle
    let n_epochs = params.n_epochs.unwrap_or((if n <= 10_000 { 500 } else { 200 }) + (if densmap { 200 } else { 0 })).max(1);
    let mut rng = Rng::new(params.seed);
    let mut y = spectral_init(data, d, &graph, &mut rng).unwrap_or_else(|| (0..n * 2).map(|_| (rng.next_f64() - 0.5) * 20.0).collect());

    // drop edges too weak to be sampled even once, then schedule the rest by weight
    let wmax = graph.edges.iter().map(|e| e.2).fold(0.0, f64::max);
    // Every undirected edge is scheduled in BOTH directions, as umap-learn does with its symmetric graph:
    // the head of a directed edge is the point that receives that edge's negative samples. Scheduling one
    // direction only (head = the lower index) repelled low-index points more than high-index ones, so the
    // map drew later events about 10 % denser than earlier ones, which in a pooled map means later samples.
    let directed: Vec<(u32, u32, f64)> = graph.edges.iter().filter(|e| e.2 >= wmax / n_epochs as f64).flat_map(|&(i, j, w)| [(i, j, w), (j, i, w)]).collect();
    let edges: Vec<&(u32, u32, f64)> = directed.iter().collect();
    let eps: Vec<f64> = edges.iter().map(|e| wmax / e.2).collect(); // epochs per sample
    let mut next_pos: Vec<f64> = eps.clone();
    let neg_eps: Vec<f64> = eps.iter().map(|e| e / params.negative_sample_rate as f64).collect();
    let mut next_neg: Vec<f64> = neg_eps.clone();

    // densMAP (Narayan, Berger & Cho 2021, Nat Biotechnol 39:765; supplementary note 2): during the last
    // `dens_frac` of the epochs, add the gradient of lambda * corr(R, r) to each sampled edge's attraction, where
    // R = the data's log local radii (standardised once) and r = the map's log radii, re-measured at the start of
    // every such epoch with the map's own memberships q = 1 / (1 + a d^2b) as weights. Written as umap-learn
    // implements it (layouts.py): an edge is sampled in proportion to its weight mu, so its term is divided by mu
    // to give every edge its proper share of the unweighted sum.
    let dens = if params.dens_lambda > 0.0 {
        let ro = log_local_radii(data, d, n, &directed);
        let mean = ro.iter().sum::<f64>() / n as f64;
        let sd = (ro.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / n as f64).sqrt();
        let big_r: Vec<f64> = ro.iter().map(|v| if sd > 0.0 { (v - mean) / sd } else { 0.0 }).collect();
        let mu_tot: f64 = directed.iter().map(|e| e.2).sum();
        Some((big_r, mu_tot))
    } else {
        None
    };
    let mut re = vec![0.0; if dens.is_some() { n } else { 0 }];
    let mut phi_sum = vec![0.0; re.len()];

    for epoch in 0..n_epochs {
        crate::cancel::here();
        let alpha = params.learning_rate * (1.0 - epoch as f64 / n_epochs as f64);
        // (re_std, re_mean, re_cov) of this epoch when the density term is active
        let dens_now = match &dens {
            Some((big_r, _)) if (epoch + 1) as f64 / n_epochs as f64 > 1.0 - params.dens_frac => {
                re.iter_mut().for_each(|v| *v = 0.0);
                phi_sum.iter_mut().for_each(|v| *v = 0.0);
                for &&(i, j, _) in &edges {
                    let (i, j) = (i as usize, j as usize);
                    let d2 = (y[2 * i] - y[2 * j]).powi(2) + (y[2 * i + 1] - y[2 * j + 1]).powi(2);
                    let phi = 1.0 / (1.0 + a * d2.powf(b));
                    re[i] += phi * d2;
                    re[j] += phi * d2;
                    phi_sum[i] += phi;
                    phi_sum[j] += phi;
                }
                for (r, &p) in re.iter_mut().zip(&phi_sum) {
                    *r = (1e-8 + if p > 0.0 { *r / p } else { 0.0 }).ln();
                }
                let mean = re.iter().sum::<f64>() / n as f64;
                let var = re.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / n as f64;
                let cov = re.iter().zip(big_r).map(|(x, r)| x * r).sum::<f64>() / (n as f64 - 1.0);
                Some(((var + params.dens_var_shift).sqrt(), mean, cov))
            }
            _ => None,
        };
        for (e, &&(i, j, mu)) in edges.iter().enumerate() {
            if next_pos[e] > epoch as f64 {
                continue;
            }
            let (i, j) = (i as usize, j as usize);
            let (dx, dy) = (y[2 * i] - y[2 * j], y[2 * i + 1] - y[2 * j + 1]);
            let d2 = dx * dx + dy * dy;
            let c = attraction_coeff(d2, a, b);
            let (mut gx, mut gy) = (clip(c * dx), clip(c * dy));
            if let (Some((re_std, re_mean, re_cov)), Some((big_r, mu_tot))) = (dens_now, &dens) {
                // coincident ends: d(phi)/d(d2) is unbounded for b < 1 and there is no direction anyway
                if d2 > 0.0 {
                    let phi = 1.0 / (1.0 + a * d2.powf(b));
                    let dphi_term = a * b * d2.powf(b - 1.0) / (1.0 + a * d2.powf(b));
                    let q_ij = phi / phi_sum[j];
                    let q_ji = phi / phi_sum[i];
                    let dr_j = q_ij * ((1.0 - b * (1.0 - phi)) / re[j].exp() + dphi_term);
                    let dr_i = q_ji * ((1.0 - b * (1.0 - phi)) / re[i].exp() + dphi_term);
                    let var = re_std * re_std;
                    let w_j = big_r[j] - re_cov * (re[j] - re_mean) / var;
                    let w_i = big_r[i] - re_cov * (re[i] - re_mean) / var;
                    let g = params.dens_lambda * mu_tot * (w_j * dr_j + w_i * dr_i) / (mu * re_std) / n as f64;
                    gx += clip(2.0 * g * dx);
                    gy += clip(2.0 * g * dy);
                }
            }
            y[2 * i] += gx * alpha;
            y[2 * i + 1] += gy * alpha;
            y[2 * j] -= gx * alpha;
            y[2 * j + 1] -= gy * alpha;
            next_pos[e] += eps[e];
            let n_neg = ((epoch as f64 - next_neg[e]) / neg_eps[e]).floor() + 1.0;
            for _ in 0..(n_neg.max(0.0) as usize) {
                let k = rng.below(n);
                if k == i {
                    continue;
                }
                let (dx, dy) = (y[2 * i] - y[2 * k], y[2 * i + 1] - y[2 * k + 1]);
                let c = repulsion_coeff(dx * dx + dy * dy, a, b, 1.0);
                // coincident points: no direction to push in (umap-learn 0.5 applies no step either)
                let (gx, gy) = if c > 0.0 { (clip(c * dx), clip(c * dy)) } else { (0.0, 0.0) };
                y[2 * i] += gx * alpha;
                y[2 * i + 1] += gy * alpha;
            }
            next_neg[e] += n_neg.max(0.0) * neg_eps[e];
        }
    }
    if y.iter().any(|v| !v.is_finite()) {
        return Err("UMAP diverged (non-finite coordinates)".into());
    }
    let kept: Vec<(u32, u32, f64)> = graph.edges.iter().filter(|e| e.2 >= wmax / n_epochs as f64).copied().collect();
    Ok((y, kept))
}

// ---- placing new points on a finished map (umap-learn's `transform`) ---------------------------------------------

/// New points placed on a finished map.
#[derive(Debug, Clone)]
pub struct Placed {
    /// `n_new x 2`, row-major.
    pub embedding: Vec<f64>,
    /// Per new point: the distance to its nearest reference point, divided by the 99th percentile of the reference
    /// points' own nearest-neighbour distances. Above 1 the point is unlike anything in the map: it is placed among
    /// its nearest reference points all the same (a transform cannot open a new island).
    pub novelty: Vec<f64>,
}

/// The `k` nearest reference points of each query (`(index, distance)`, nearest first), brute force on all cores.
fn knn_query(reference: &[f64], n_ref: usize, query: &[f64], n_q: usize, d: usize, k: usize) -> Vec<Vec<(u32, f64)>> {
    let threads = std::thread::available_parallelism().map_or(1, |p| p.get()).min(16).max(1);
    let chunk = n_q.div_ceil(threads).max(1);
    let mut out: Vec<Vec<(u32, f64)>> = vec![Vec::new(); n_q];
    std::thread::scope(|s| {
        for (t, part) in out.chunks_mut(chunk).enumerate() {
            s.spawn(move || {
                for (o, slot) in part.iter_mut().enumerate() {
                    let q = &query[(t * chunk + o) * d..(t * chunk + o + 1) * d];
                    let mut best: Vec<(u32, f64)> = Vec::with_capacity(k + 1);
                    for j in 0..n_ref {
                        let r = &reference[j * d..(j + 1) * d];
                        let d2: f64 = q.iter().zip(r).map(|(a, b)| (a - b) * (a - b)).sum();
                        if best.len() < k || d2 < best[best.len() - 1].1 {
                            let at = best.partition_point(|e| e.1 <= d2);
                            best.insert(at, (j as u32, d2));
                            best.truncate(k);
                        }
                    }
                    *slot = best.into_iter().map(|(j, d2)| (j, d2.sqrt())).collect();
                }
            });
        }
    });
    out
}

/// Place `query` (`n_q x d`, the same features and transform as the map's data) on a finished map of `reference`
/// (`n_ref x d`) laid out at `ref_embedding` (`n_ref x 2`), the way umap-learn's `transform` does: each new point's
/// `n_neighbors` nearest reference points, memberships `exp(-d / sigma)` with no local-connectivity offset
/// (`local_connectivity - 1 = 0`), a start at the membership-weighted mean of those points' positions, then
/// `n_epochs / 3` epochs (100 for up to 10,000 new points, else 30, when the map's were the default) at a quarter of
/// the learning rate, moving only the new points: the map itself does not change.
pub fn umap_transform(reference: &[f64], n_ref: usize, d: usize, ref_embedding: &[f64], query: &[f64], n_q: usize, params: &UmapParams) -> Result<Placed, String> {
    if reference.len() != n_ref * d || query.len() != n_q * d || ref_embedding.len() != n_ref * 2 || d == 0 {
        return Err("the new events do not match the map's features".into());
    }
    if query.iter().chain(reference).any(|v| !v.is_finite()) {
        return Err("the events contain non-finite values".into());
    }
    let k = params.n_neighbors.min(n_ref.saturating_sub(1)).max(1);
    if n_ref < 2 || n_q == 0 {
        return Err("nothing to place".into());
    }
    let (a, b) = find_ab(params.min_dist, params.spread)?;
    let nb = knn_query(reference, n_ref, query, n_q, d, k);
    // how unusual each new point is: against the reference's own nearest-neighbour distances (a seeded sample of 2000)
    let mut rng = Rng::new(params.seed ^ 0x5EED);
    let probe: Vec<usize> = if n_ref <= 2000 { (0..n_ref).collect() } else { (0..2000).map(|_| rng.below(n_ref)).collect() };
    let probe_data: Vec<f64> = probe.iter().flat_map(|&i| reference[i * d..(i + 1) * d].iter().copied()).collect();
    let own = knn_query(reference, n_ref, &probe_data, probe.len(), d, 2);
    let mut nn: Vec<f64> = own.iter().map(|v| v.iter().find(|e| e.1 > 0.0).map_or(0.0, |e| e.1)).collect();
    nn.sort_by(f64::total_cmp);
    let p99 = nn[((0.99 * (nn.len() - 1) as f64).round() as usize).min(nn.len() - 1)].max(1e-12);
    let novelty: Vec<f64> = nb.iter().map(|v| v[0].1 / p99).collect();
    // memberships (rho = 0) and the starting positions
    let target = (k as f64).log2();
    let mut edges: Vec<(u32, u32, f64)> = Vec::with_capacity(n_q * k);
    let mut y = vec![0.0; n_q * 2];
    for (i, row) in nb.iter().enumerate() {
        let ds: Vec<f64> = row.iter().map(|e| e.1).collect();
        let sigma = sigma_for(&ds, target).max(1e-3 * ds.iter().sum::<f64>() / ds.len() as f64).max(1e-12);
        let w: Vec<f64> = ds.iter().map(|&x| (-x / sigma).exp()).collect();
        let tot: f64 = w.iter().sum();
        for (e, &wi) in row.iter().zip(&w) {
            let j = e.0 as usize;
            let share = if tot > 0.0 { wi / tot } else { 1.0 / w.len() as f64 };
            y[2 * i] += share * ref_embedding[2 * j];
            y[2 * i + 1] += share * ref_embedding[2 * j + 1];
            if wi > 0.0 {
                edges.push((i as u32, e.0, wi));
            }
        }
    }
    let n_epochs = params.n_epochs.map(|e| (e / 3).max(1)).unwrap_or(if n_q <= 10_000 { 100 } else { 30 });
    let wmax = edges.iter().map(|e| e.2).fold(0.0, f64::max);
    edges.retain(|e| e.2 >= wmax / n_epochs as f64);
    let eps: Vec<f64> = edges.iter().map(|e| wmax / e.2).collect();
    let mut next_pos = eps.clone();
    let neg_eps: Vec<f64> = eps.iter().map(|e| e / params.negative_sample_rate as f64).collect();
    let mut next_neg = neg_eps.clone();
    let lr = params.learning_rate / 4.0;
    for epoch in 0..n_epochs {
        crate::cancel::here();
        let alpha = lr * (1.0 - epoch as f64 / n_epochs as f64);
        for (e, &(i, j, _)) in edges.iter().enumerate() {
            if next_pos[e] > epoch as f64 {
                continue;
            }
            let (i, j) = (i as usize, j as usize);
            let (dx, dy) = (y[2 * i] - ref_embedding[2 * j], y[2 * i + 1] - ref_embedding[2 * j + 1]);
            let c = attraction_coeff(dx * dx + dy * dy, a, b);
            y[2 * i] += clip(c * dx) * alpha;
            y[2 * i + 1] += clip(c * dy) * alpha;
            next_pos[e] += eps[e];
            let n_neg = ((epoch as f64 - next_neg[e]) / neg_eps[e]).floor() + 1.0;
            for _ in 0..(n_neg.max(0.0) as usize) {
                let r = rng.below(n_ref);
                let (dx, dy) = (y[2 * i] - ref_embedding[2 * r], y[2 * i + 1] - ref_embedding[2 * r + 1]);
                let c = repulsion_coeff(dx * dx + dy * dy, a, b, 1.0);
                if c > 0.0 {
                    y[2 * i] += clip(c * dx) * alpha;
                    y[2 * i + 1] += clip(c * dy) * alpha;
                }
            }
            next_neg[e] += n_neg.max(0.0) * neg_eps[e];
        }
    }
    if y.iter().any(|v| !v.is_finite()) {
        return Err("placing the events diverged (non-finite coordinates)".into());
    }
    Ok(Placed { embedding: y, novelty })
}

/// `sigma` with `sum_j exp(-d_j / sigma) = target` (no offset), by bisection.
fn sigma_for(dists: &[f64], target: f64) -> f64 {
    let (mut lo, mut hi, mut mid) = (0.0f64, f64::INFINITY, 1.0f64);
    for _ in 0..64 {
        let psum: f64 = dists.iter().map(|&d| (-d / mid).exp()).sum();
        if (psum - target).abs() < 1e-5 {
            break;
        }
        if psum > target {
            hi = mid;
            mid = (lo + hi) / 2.0;
        } else {
            lo = mid;
            mid = if hi.is_infinite() { mid * 2.0 } else { (lo + hi) / 2.0 };
        }
    }
    mid
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How well the map keeps far populations far: Pearson r between centre-to-centre distances in the data
    /// and on the map. Two data sets: eight separate populations, and a chain of overlapping ones (a trajectory).
    fn global_structure(seed: u64, chain: bool) -> f64 {
        let mut rng = Rng::new(700 + seed);
        let mut gauss = move || {
            let (u1, u2) = (rng.next_f64().max(1e-300), rng.next_f64());
            (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos()
        };
        let (k, per, d) = (8usize, 200usize, 10usize);
        let centres: Vec<Vec<f64>> = (0..k)
            .map(|c| (0..d).map(|j| if chain { if j < 2 { 2.2 * c as f64 * if j == 0 { 1.0 } else { (c as f64 * 0.5).sin() } } else { 0.0 } } else if j == c % 3 { 6.0 * (c / 3) as f64 + 3.0 * c as f64 } else { 4.0 * ((c * 7 + j * 3) % 5) as f64 }).collect())
            .collect();
        let n = k * per;
        let x: Vec<f64> = (0..n).flat_map(|i| centres[i % k].clone()).map(|m| m + gauss()).collect();
        let y = umap(&x, n, d, &UmapParams { seed, ..Default::default() }).unwrap();
        let map_centre: Vec<[f64; 2]> = (0..k).map(|c| {
            let m = (0..n).filter(|i| i % k == c).fold([0.0, 0.0], |a, i| [a[0] + y[2 * i], a[1] + y[2 * i + 1]]);
            [m[0] / per as f64, m[1] / per as f64]
        }).collect();
        let (mut hi, mut lo) = (Vec::new(), Vec::new());
        for a in 0..k {
            for b in (a + 1)..k {
                hi.push(centres[a].iter().zip(&centres[b]).map(|(p, q)| (p - q).powi(2)).sum::<f64>().sqrt());
                lo.push(((map_centre[a][0] - map_centre[b][0]).powi(2) + (map_centre[a][1] - map_centre[b][1]).powi(2)).sqrt());
            }
        }
        crate::stats::correlation(&hi, &lo)
    }

    #[test]
    fn the_layout_keeps_far_populations_far_and_does_not_depend_much_on_the_seed() {
        for chain in [false, true] {
            let r: Vec<f64> = (0..5).map(|s| global_structure(s, chain)).collect();
            let mean = r.iter().sum::<f64>() / 5.0;
            let sd = (r.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / 5.0).sqrt();
            eprintln!("UMAP global structure ({}): mean r {mean:.3}, SD over seeds {sd:.3}  {r:.3?}", if chain { "chain" } else { "separate" });
            // measured 2026-11-29: separate 0.644 (SD 0.029), chain 0.862 (SD 0.030). Before the starting layout
            // placed disconnected pieces by their centres and converged: separate 0.012 (SD 0.133), chain 0.806 (0.051).
            let floor = if chain { 0.78 } else { 0.5 };
            assert!(mean > floor && sd < 0.1, "mean r {mean}, SD {sd}");
        }
    }

    #[test]
    fn map_density_does_not_depend_on_the_order_of_the_rows() {
        // Three overlapping populations in random row order: the first and second half of the rows are the
        // same mixture, so they must be packed equally tightly on the map (a pooled map lists sample after
        // sample). With negative samples applied to one end of each edge only, the ratio was about 0.9.
        let mut rng = Rng::new(17);
        let n = 5000;
        let mut gauss = || {
            let (u1, u2) = (rng.next_f64().max(1e-300), rng.next_f64());
            (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos()
        };
        let mut x = Vec::with_capacity(n * 8);
        for i in 0..n {
            let shift = [0.0, 2.5, 5.0][(i * 7919) % 3];
            x.extend((0..8).map(|c| gauss() + if c < 3 { shift } else { 0.0 }));
        }
        let y = umap(&x, n, 8, &UmapParams { seed: 3, ..Default::default() }).unwrap();
        let k = 15;
        let nb = knn(&y, n, 2, k).unwrap();
        let radius = |i: usize| {
            let j = nb[i * k + k - 1] as usize;
            ((y[2 * i] - y[2 * j]).powi(2) + (y[2 * i + 1] - y[2 * j + 1]).powi(2)).sqrt()
        };
        let median = |range: std::ops::Range<usize>| {
            let mut r: Vec<f64> = range.map(radius).collect();
            r.sort_by(f64::total_cmp);
            r[r.len() / 2]
        };
        let ratio = median(n / 2..n) / median(0..n / 2);
        assert!((ratio - 1.0).abs() < 0.04, "second half / first half neighbour radius = {ratio}");
    }

    fn blobs(per: usize, seed: u64) -> (Vec<f64>, Vec<usize>) {
        let centres = [[0.0, 0.0, 0.0, 0.0, 0.0], [8.0, 0.0, 8.0, 0.0, 0.0], [0.0, 8.0, 0.0, 8.0, 0.0]];
        let mut rng = Rng::new(seed);
        let (mut x, mut t) = (Vec::new(), Vec::new());
        for i in 0..per * 3 {
            let c = i % 3;
            for m in 0..5 {
                let (u1, u2) = (rng.next_f64().max(1e-300), rng.next_f64());
                x.push(centres[c][m] + (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos());
            }
            t.push(c);
        }
        (x, t)
    }

    #[test]
    fn ab_fit_is_a_good_fit_and_matches_the_known_defaults() {
        let (a, b) = find_ab(0.1, 1.0).unwrap();
        // umap-learn's documented default fit: a ~ 1.577, b ~ 0.895
        assert!((a - 1.577).abs() < 0.01 && (b - 0.895).abs() < 0.01, "a={a} b={b}");
        // larger min_dist -> flatter core -> larger b
        let (_, b2) = find_ab(0.5, 1.0).unwrap();
        assert!(b2 > b);
        assert!(find_ab(2.0, 1.0).is_err() && find_ab(0.1, 0.0).is_err());
    }

    #[test]
    fn attraction_and_repulsion_are_the_gradients_of_their_cross_entropy_terms() {
        let (a, b) = find_ab(0.1, 1.0).unwrap();
        // attractive loss for a weight-1 edge: -log q(d) with q = 1/(1 + a d^2b); step = -dL/dy_i
        let loss_att = |dx: f64, dy: f64| (1.0 + a * (dx * dx + dy * dy).powf(b)).ln();
        let (dx, dy) = (1.3, -0.7);
        let c = attraction_coeff(dx * dx + dy * dy, a, b);
        let h = 1e-6;
        let fdx = -(loss_att(dx + h, dy) - loss_att(dx - h, dy)) / (2.0 * h);
        let fdy = -(loss_att(dx, dy + h) - loss_att(dx, dy - h)) / (2.0 * h);
        assert!((c * dx - fdx).abs() < 1e-6 && (c * dy - fdy).abs() < 1e-6, "{} vs {fdx}", c * dx);
        // repulsive loss for a weight-0 pair: -log(1 - q); the umap step adds a 0.001 regulariser to d^2,
        // negligible at larger separations
        let loss_rep = |dx: f64, dy: f64| -(1.0 - 1.0 / (1.0 + a * (dx * dx + dy * dy).powf(b))).ln();
        let (dx, dy) = (4.0, 3.0);
        let c = repulsion_coeff(dx * dx + dy * dy, a, b, 1.0);
        let fdx = -(loss_rep(dx + h, dy) - loss_rep(dx - h, dy)) / (2.0 * h);
        assert!((c * dx - fdx).abs() < 1e-3 * fdx.abs().max(1e-3), "{} vs {fdx}", c * dx);
        assert_eq!(attraction_coeff(0.0, a, b), 0.0);
        assert_eq!(repulsion_coeff(0.0, a, b, 1.0), 0.0);
    }

    #[test]
    fn smooth_knn_hits_the_target_and_rho_is_the_nearest_distance() {
        let ds: Vec<f64> = (1..=14).map(|i| i as f64 * 0.3).collect();
        let (rho, sigma) = smooth_knn(&ds, 15f64.log2());
        assert!((rho - 0.3).abs() < 1e-12);
        let psum: f64 = ds.iter().map(|&d| if d - rho > 0.0 { (-(d - rho) / sigma).exp() } else { 1.0 }).sum();
        assert!((psum - 15f64.log2()).abs() < 1e-4, "{psum}");
        // duplicates at distance 0 are ignored for rho
        assert_eq!(smooth_knn(&[0.0, 0.0, 2.0, 3.0], 2.0).0, 2.0);
    }

    #[test]
    fn graph_weights_are_valid_fuzzy_memberships_with_a_union_symmetrisation() {
        let (x, _) = blobs(40, 1);
        let g = fuzzy_graph(&x, 120, 5, 10).unwrap();
        assert!(g.edges.iter().all(|e| e.2 > 0.0 && e.2 <= 1.0 && e.0 < e.1));
        let mut seen = std::collections::HashSet::new();
        assert!(g.edges.iter().all(|e| seen.insert((e.0, e.1))), "no duplicate edges");
        // every point has at least its nearest neighbour at full membership (distance == rho gives weight 1)
        let mut best = vec![0.0f64; 120];
        for e in &g.edges {
            best[e.0 as usize] = best[e.0 as usize].max(e.2);
            best[e.1 as usize] = best[e.1 as usize].max(e.2);
        }
        assert!(best.iter().all(|&b| (b - 1.0).abs() < 1e-12));
        assert!(fuzzy_graph(&x, 120, 5, 1).is_err());
    }

    #[test]
    fn umap_separates_blobs_keeps_neighbourhoods_and_is_reproducible() {
        let (x, truth) = blobs(120, 5);
        let n = 360;
        let p = UmapParams { n_epochs: Some(300), ..Default::default() };
        let y = umap(&x, n, 5, &p).unwrap();
        assert!(y.iter().all(|v| v.is_finite()));
        let trust = crate::embedmetrics::trustworthiness(&x, 5, &y, 2, n, 12).unwrap();
        assert!(trust > 0.95, "trustworthiness {trust}");
        let km = crate::kmeans::kmeans(&y, n, 2, 3, 5, 100, 1).unwrap();
        assert!(crate::cluster::adjusted_rand_index(&km.labels, &truth) > 0.95);
        assert_eq!(y, umap(&x, n, 5, &p).unwrap(), "same seed, same layout");
    }

    #[test]
    fn bad_inputs_are_errors() {
        let (x, _) = blobs(10, 2);
        assert!(umap(&x, 30, 5, &UmapParams { n_neighbors: 30, ..Default::default() }).is_err());
        let mut bad = x.clone();
        bad[0] = f64::INFINITY;
        assert!(umap(&bad, 30, 5, &UmapParams::default()).is_err());
        assert!(umap(&x[..7], 30, 5, &UmapParams::default()).is_err());
    }

    /// umap-learn's transform: new events from known populations land in their own population on the map, the map
    /// does not move, and events unlike anything in it are flagged.
    #[test]
    fn new_events_land_in_their_own_population_and_strangers_are_flagged() {
        let mut r = Rng::new(17);
        let mut g = move || {
            let (u, v) = (r.next_f64().max(1e-300), r.next_f64());
            (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
        };
        let d = 6;
        let centre = |c: usize, j: usize| if j == c { 7.0 } else if j == c + 3 { -5.0 } else { 0.0 };
        let mut make = |n: usize, off: usize| -> (Vec<f64>, Vec<usize>) {
            let lab: Vec<usize> = (0..n).map(|i| (i + off) % 3).collect();
            (lab.iter().flat_map(|&c| (0..d).map(move |j| centre(c, j)).collect::<Vec<_>>()).map(|m| m + g()).collect(), lab)
        };
        let (refd, reflab) = make(900, 0);
        let params = UmapParams { n_epochs: Some(200), ..Default::default() };
        let map = umap(&refd, 900, d, &params).unwrap();
        let (newd, newlab) = make(300, 1);
        // three strangers far from every population
        let mut q = newd.clone();
        for _ in 0..3 {
            q.extend((0..d).map(|j| if j == 0 { 40.0 } else { 25.0 }));
        }
        let p = umap_transform(&refd, 900, d, &map, &q, 303, &params).unwrap();
        // each population's centre on the map
        let cen: Vec<(f64, f64)> = (0..3).map(|c| {
            let idx: Vec<usize> = (0..900).filter(|&i| reflab[i] == c).collect();
            (idx.iter().map(|&i| map[2 * i]).sum::<f64>() / idx.len() as f64, idx.iter().map(|&i| map[2 * i + 1]).sum::<f64>() / idx.len() as f64)
        }).collect();
        let nearest = |x: f64, y: f64| (0..3).min_by(|&a, &b| ((x - cen[a].0).powi(2) + (y - cen[a].1).powi(2)).total_cmp(&((x - cen[b].0).powi(2) + (y - cen[b].1).powi(2)))).unwrap();
        let right = (0..300).filter(|&i| nearest(p.embedding[2 * i], p.embedding[2 * i + 1]) == newlab[i]).count();
        assert!(right >= 294, "{right} of 300 in their own population");
        let usual = (0..300).filter(|&i| p.novelty[i] <= 1.0).count();
        assert!(usual >= 285, "{usual} of 300 ordinary events look ordinary");
        assert!((300..303).all(|i| p.novelty[i] > 3.0), "{:?}", &p.novelty[300..]);
        // seeded
        assert_eq!(umap_transform(&refd, 900, d, &map, &q, 303, &params).unwrap().embedding, p.embedding);
        assert!(umap_transform(&refd, 900, d + 1, &map, &q, 303, &params).is_err());
    }
}
