//! PaCMAP (Wang, Huang, Rudin & Shaposhnik 2021, "Understanding how dimension reduction tools work: an
//! empirical approach to deciphering t-SNE, UMAP, TriMAP, and PaCMAP for data visualization", JMLR
//! 22(201):1-73) and its local refinement LocalMAP (Wang, Sun, Huang, Rudin & Shaposhnik 2025, "Dimension
//! reduction with locally adjusted graphs", AAAI 39(20), arXiv 2412.15426).
//!
//! PaCMAP lays the map out from three kinds of point pairs, each with its own simple loss on
//! `d~ = 1 + ||y_i - y_j||^2`:
//!
//! * **neighbour pairs** (`n_neighbors` per point), loss `d~ / (10 + d~)`: chosen among the `n_neighbors + 50`
//!   nearest points by the *scaled* distance `d_ij^2 / (sigma_i sigma_j)`, `sigma_i` = mean distance to the
//!   4th-6th neighbours, so a point in a sparse region is not starved of neighbours (the scaling is t-SNE's
//!   adaptive bandwidth reduced to one number per point);
//! * **mid-near pairs** (`MN_ratio * n_neighbors`), loss `d~ / (10000 + d~)`: for each, six random points are
//!   drawn and the second closest is kept - a pair that is "near-ish" at the scale of the whole data set. With a
//!   large weight early on these pull the global arrangement into place before local detail forms;
//! * **further pairs** (`FP_ratio * n_neighbors`), loss `1 / (1 + d~)`: random non-neighbours, pushed apart.
//!
//! The weights follow the paper's three phases (iterations 0-99: neighbours 2, mid-near 1000 falling linearly
//! to 3, further 1; 100-199: 3, 3, 1; 200-449: 1, 0, 1) and the map is optimised with Adam (lr 1, beta 0.9 /
//! 0.999) from the first two principal components of the data scaled by 0.01. Everything here follows the
//! authors' reference implementation (Apache-2.0, github.com/YingfanWang/PaCMAP), rewritten in Rust; the
//! deliberate differences are listed on [`pacmap`].
//!
//! LocalMAP keeps all of that, and in the third phase (a) re-draws each point's further pairs every 10
//! iterations among points that are *close on the current map* (within `low_dist_thres`), so clusters that were
//! wrongly placed side by side are actively pushed apart, and (b) scales each neighbour pair's attraction by
//! `(low_dist_thres / 2) / sqrt(d~)`, which weakens the pull of neighbour pairs that the map has already
//! stretched far apart (most likely false neighbours across a cluster boundary).
//!
//! Seeded and deterministic: one [`Rng`] stream draws every random pair in a fixed order (single-threaded), and
//! the parallel parts - the exact nearest-neighbour search and the gradient, computed point by point from each
//! point's own partners - give bit-identical results whatever the number of threads.

use crate::graphcluster::knn;
use crate::rng::Rng;

#[derive(Debug, Clone)]
pub struct PacmapParams {
    /// Neighbour pairs per point. `None` = the reference rule: 10 up to 10,000 points, else
    /// `round(10 + 15 (log10 n - 4))` (more neighbours keep a large map connected).
    pub n_neighbors: Option<usize>,
    /// Mid-near pairs per neighbour pair (paper: 0.5).
    pub mn_ratio: f64,
    /// Further pairs per neighbour pair (paper: 2.0).
    pub fp_ratio: f64,
    /// Iterations in the three phases (paper: 100, 100, 250).
    pub num_iters: (usize, usize, usize),
    /// Adam learning rate (paper: 1.0).
    pub learning_rate: f64,
    pub seed: u64,
    /// `Some(low_dist_thres)` turns PaCMAP into LocalMAP (reference default 10.0); `None` = plain PaCMAP.
    pub local_adjust: Option<f64>,
}

impl Default for PacmapParams {
    fn default() -> Self {
        PacmapParams { n_neighbors: None, mn_ratio: 0.5, fp_ratio: 2.0, num_iters: (100, 100, 250), learning_rate: 1.0, seed: 42, local_adjust: None }
    }
}

impl PacmapParams {
    /// LocalMAP with the reference default threshold (10 map units).
    pub fn localmap() -> Self {
        PacmapParams { local_adjust: Some(10.0), ..Default::default() }
    }
}

/// The pairs PaCMAP optimises: `(i, j)` with `i` the point the pair was drawn for.
#[derive(Debug, Clone, PartialEq)]
pub struct PacmapPairs {
    pub neighbors: Vec<(u32, u32)>,
    pub mid_near: Vec<(u32, u32)>,
    pub further: Vec<(u32, u32)>,
}

/// Python's `round` (half to even), so pair counts match the reference for ratios such as 0.5 * 13.
fn py_round(x: f64) -> usize {
    x.round_ties_even().max(0.0) as usize
}

/// Neighbour, mid-near and further pair counts for `n` points (the reference's `decide_num_pairs`).
pub fn pair_counts(n: usize, params: &PacmapParams) -> Result<(usize, usize, usize), String> {
    if !(params.mn_ratio >= 0.0 && params.fp_ratio > 0.0) || !params.mn_ratio.is_finite() || !params.fp_ratio.is_finite() {
        return Err(format!("need MN_ratio >= 0 and FP_ratio > 0 (got {}, {})", params.mn_ratio, params.fp_ratio));
    }
    let nn0 = params.n_neighbors.unwrap_or_else(|| if n <= 10_000 { 10 } else { py_round(10.0 + 15.0 * ((n as f64).log10() - 4.0)) });
    let mut nn = nn0.min(n.saturating_sub(1));
    let mut n_mn = py_round(nn0 as f64 * params.mn_ratio).min(n.saturating_sub(1));
    let mut n_fp = py_round(nn0 as f64 * params.fp_ratio).min(n.saturating_sub(1 + nn));
    if nn + n_mn + n_fp >= n {
        // too few points for the requested pairs: share them out in the requested proportions
        let unit = n as f64 / (1.0 + params.mn_ratio + params.fp_ratio);
        nn = unit as usize;
        n_mn = (unit * params.mn_ratio) as usize;
        n_fp = (unit * params.fp_ratio) as usize;
    }
    if nn < 1 {
        return Err(format!("too few points ({n}) for even one neighbour pair per point"));
    }
    if n_fp < 1 {
        return Err(format!("too few points ({n}) for even one further pair per point"));
    }
    Ok((nn, n_mn, n_fp))
}

/// `count` distinct indices in `0..n`, none equal to `me` or in `reject` (the reference's `sample_FP`). The
/// caller guarantees there are enough candidates.
fn sample_excluding(rng: &mut Rng, count: usize, n: usize, reject: &[u32], me: usize) -> Vec<u32> {
    let mut out: Vec<u32> = Vec::with_capacity(count);
    while out.len() < count {
        let j = rng.below(n);
        if j == me || out.contains(&(j as u32)) || reject.contains(&(j as u32)) {
            continue;
        }
        out.push(j as u32);
    }
    out
}

fn sq_dist(x: &[f64], d: usize, i: usize, j: usize) -> f64 {
    let (a, b) = (&x[i * d..(i + 1) * d], &x[j * d..(j + 1) * d]);
    a.iter().zip(b).map(|(p, q)| (p - q) * (p - q)).sum()
}

/// Draw all three pair sets for `x` (`n x d`).
pub fn sample_pairs(x: &[f64], n: usize, d: usize, n_nb: usize, n_mn: usize, n_fp: usize, rng: &mut Rng) -> Result<PacmapPairs, String> {
    // Candidates: the n_neighbors + 50 nearest points, re-ranked by the scaled distance.
    let extra = (n_nb + 50).min(n - 1);
    let nb = knn(x, n, d, extra)?;
    let dist: Vec<f64> = (0..n).flat_map(|i| nb[i * extra..(i + 1) * extra].iter().map(move |&j| (i, j as usize))).map(|(i, j)| sq_dist(x, d, i, j).sqrt()).collect();
    // sigma_i: mean distance to the 4th-6th nearest (fewer when there are fewer candidates)
    let sig: Vec<f64> = (0..n)
        .map(|i| {
            let row = &dist[i * extra..(i + 1) * extra];
            let part = &row[3.min(extra)..6.min(extra)];
            let s = if part.is_empty() { row[extra - 1] } else { part.iter().sum::<f64>() / part.len() as f64 };
            s.max(1e-10)
        })
        .collect();
    let mut neighbors = Vec::with_capacity(n * n_nb);
    let mut order: Vec<usize> = Vec::with_capacity(extra);
    for i in 0..n {
        let row = &nb[i * extra..(i + 1) * extra];
        let scaled: Vec<f64> = (0..extra).map(|t| dist[i * extra + t].powi(2) / sig[i] / sig[row[t] as usize]).collect();
        order.clear();
        order.extend(0..extra);
        // stable: equal scaled distances keep the nearest-first order of the candidates
        order.sort_by(|&a, &b| scaled[a].total_cmp(&scaled[b]));
        neighbors.extend(order[..n_nb].iter().map(|&t| (i as u32, row[t])));
    }
    // Mid-near: of six random points (not self, not already a mid-near partner) keep the second closest.
    let mut mid_near = Vec::with_capacity(n * n_mn);
    for i in 0..n {
        let mut picked: Vec<u32> = Vec::with_capacity(n_mn);
        for _ in 0..n_mn {
            let avail = n - 1 - picked.len();
            let draw = 6.min(avail);
            if draw == 0 {
                break;
            }
            let cand = sample_excluding(rng, draw, n, &picked, i);
            let mut by_dist: Vec<(f64, u32)> = cand.iter().map(|&j| (sq_dist(x, d, i, j as usize), j)).collect();
            by_dist.sort_by(|a, b| a.0.total_cmp(&b.0));
            let p = by_dist[1.min(by_dist.len() - 1)].1;
            picked.push(p);
            mid_near.push((i as u32, p));
        }
    }
    // Further: random points that are neither self nor a neighbour pair partner.
    let mut further = Vec::with_capacity(n * n_fp);
    for i in 0..n {
        let reject: Vec<u32> = neighbors[i * n_nb..(i + 1) * n_nb].iter().map(|p| p.1).collect();
        further.extend(sample_excluding(rng, n_fp, n, &reject, i).into_iter().map(|j| (i as u32, j)));
    }
    Ok(PacmapPairs { neighbors, mid_near, further })
}

/// The reference's preprocessing for low-dimensional data: shift by the overall minimum, divide by the overall
/// maximum (one scale for all channels, so their relative spread is kept), then centre each column. Being a
/// single affine map, it changes no neighbour ranking; it only sets the scale of the starting layout.
fn normalise(data: &[f64], n: usize, d: usize) -> Result<Vec<f64>, String> {
    let lo = data.iter().cloned().fold(f64::INFINITY, f64::min);
    let hi = data.iter().cloned().fold(f64::NEG_INFINITY, f64::max) - lo;
    if !(hi > 0.0) {
        return Err("PaCMAP input has every value equal; there is nothing to lay out".into());
    }
    let mut x: Vec<f64> = data.iter().map(|v| (v - lo) / hi).collect();
    for c in 0..d {
        let m = (0..n).map(|i| x[i * d + c]).sum::<f64>() / n as f64;
        (0..n).for_each(|i| x[i * d + c] -= m);
    }
    Ok(x)
}

/// Starting layout: 0.01 x the scores on the first two principal components of the (centred) normalised data,
/// as the reference does. Computed exactly from the `d x d` covariance (cytometry has tens of channels, so this
/// is cheap and needs no randomised solver); each axis' sign is fixed so its largest loading is positive.
pub fn pca_init(x: &[f64], n: usize, d: usize, rng: &mut Rng) -> Result<Vec<f64>, String> {
    let mut cov = vec![0.0; d * d];
    for i in 0..n {
        let r = &x[i * d..(i + 1) * d];
        for a in 0..d {
            for b in a..d {
                cov[a * d + b] += r[a] * r[b];
            }
        }
    }
    for a in 0..d {
        for b in 0..a {
            cov[a * d + b] = cov[b * d + a];
        }
    }
    let (_, vecs) = crate::linalg::sym_eig(&cov, d).map_err(|e| format!("PCA for the PaCMAP start failed: {e}"))?;
    let mut y = vec![0.0; n * 2];
    for c in 0..2.min(d) {
        let mut v: Vec<f64> = (0..d).map(|a| vecs[a * d + c]).collect();
        let big = v.iter().cloned().fold(0.0f64, |m, w| if w.abs() > m.abs() { w } else { m });
        if big < 0.0 {
            v.iter_mut().for_each(|w| *w = -*w);
        }
        for i in 0..n {
            y[2 * i + c] = 0.01 * (0..d).map(|a| x[i * d + a] * v[a]).sum::<f64>();
        }
    }
    // A flat axis (one channel, or rank-one data) would never move: every gradient along it is zero. Give it the
    // reference's random start instead (N(0, 1) x 1e-4).
    for c in 0..2 {
        let m = (0..n).map(|i| y[2 * i + c]).sum::<f64>() / n as f64;
        let var = (0..n).map(|i| (y[2 * i + c] - m).powi(2)).sum::<f64>() / n as f64;
        if !(var > 1e-24) {
            for i in 0..n {
                let (u1, u2) = (rng.next_f64().max(1e-300), rng.next_f64());
                y[2 * i + c] = 1e-4 * (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos();
            }
        }
    }
    Ok(y)
}

/// The weights `(neighbour, mid-near, further)` at iteration `itr` (the paper's three phases).
pub fn phase_weights(itr: usize, num_iters: (usize, usize, usize)) -> (f64, f64, f64) {
    let (p1, p2, _) = num_iters;
    if itr < p1 {
        let t = itr as f64 / p1 as f64;
        (2.0, (1.0 - t) * 1000.0 + t * 3.0, 1.0)
    } else if itr < p1 + p2 {
        (3.0, 3.0, 1.0)
    } else {
        (1.0, 0.0, 1.0)
    }
}

/// For every point, the partners of all pairs it belongs to (as either end), in pair order. Every pair term
/// moves both of its ends by equal and opposite amounts along `y_i - y_j`, so a point's gradient is a sum over
/// its partners alone; computing it point by point lets the points be shared out over threads without any two
/// threads writing the same value, and gives the same sums in the same order whatever the thread count.
struct Partners {
    start: Vec<usize>,
    other: Vec<u32>,
}

fn partners(pairs: &[(u32, u32)], n: usize) -> Partners {
    let mut start = vec![0usize; n + 1];
    for &(i, j) in pairs {
        start[i as usize + 1] += 1;
        start[j as usize + 1] += 1;
    }
    for p in 0..n {
        start[p + 1] += start[p];
    }
    let mut fill = start.clone();
    let mut other = vec![0u32; start[n]];
    for &(i, j) in pairs {
        other[fill[i as usize]] = j;
        fill[i as usize] += 1;
        other[fill[j as usize]] = i;
        fill[j as usize] += 1;
    }
    Partners { start, other }
}

/// Gradient (and loss share) of point `p`: each pair counts half its loss to each end.
#[inline]
fn point_gradient(p: usize, y: &[f64], adj: [&Partners; 3], w: (f64, f64, f64), nn_recip: Option<f64>) -> (f64, f64, f64) {
    let (w_nb, w_mn, w_fp) = w;
    let (yx, yy) = (y[2 * p], y[2 * p + 1]);
    let (mut gx, mut gy, mut loss) = (0.0, 0.0, 0.0);
    for &q in &adj[0].other[adj[0].start[p]..adj[0].start[p + 1]] {
        let (dx, dy) = (yx - y[2 * q as usize], yy - y[2 * q as usize + 1]);
        let dt = 1.0 + dx * dx + dy * dy;
        loss += w_nb * dt / (10.0 + dt);
        // d/dy_i of d~/(10 + d~) = 10/(10 + d~)^2 * 2 (y_i - y_j)
        let mut c = w_nb * 20.0 / ((10.0 + dt) * (10.0 + dt));
        if let Some(r) = nn_recip {
            c *= r / dt.sqrt();
        }
        gx += c * dx;
        gy += c * dy;
    }
    if w_mn != 0.0 {
        for &q in &adj[1].other[adj[1].start[p]..adj[1].start[p + 1]] {
            let (dx, dy) = (yx - y[2 * q as usize], yy - y[2 * q as usize + 1]);
            let dt = 1.0 + dx * dx + dy * dy;
            loss += w_mn * dt / (10000.0 + dt);
            let c = w_mn * 20000.0 / ((10000.0 + dt) * (10000.0 + dt));
            gx += c * dx;
            gy += c * dy;
        }
    }
    for &q in &adj[2].other[adj[2].start[p]..adj[2].start[p + 1]] {
        let (dx, dy) = (yx - y[2 * q as usize], yy - y[2 * q as usize + 1]);
        let dt = 1.0 + dx * dx + dy * dy;
        loss += w_fp / (1.0 + dt);
        // d/dy_i of 1/(1 + d~) = -2 (y_i - y_j) / (1 + d~)^2: the gradient points inwards, descent pushes apart
        let c = w_fp * 2.0 / ((1.0 + dt) * (1.0 + dt));
        gx -= c * dx;
        gy -= c * dy;
    }
    (gx, gy, 0.5 * loss)
}

/// Gradient over all points into `grad` (`n x 2`), split over threads in contiguous blocks; returns the loss.
fn gradient_with(y: &[f64], adj: [&Partners; 3], w: (f64, f64, f64), nn_recip: Option<f64>, grad: &mut [f64], loss_pt: &mut [f64]) -> f64 {
    let n = loss_pt.len();
    // small maps are not worth the thread start-up; the result does not depend on this choice
    let threads = if n < 4000 { 1 } else { std::thread::available_parallelism().map_or(1, |p| p.get()).min(16) };
    let chunk = n.div_ceil(threads).max(1);
    std::thread::scope(|s| {
        for (t, (g, l)) in grad.chunks_mut(2 * chunk).zip(loss_pt.chunks_mut(chunk)).enumerate() {
            s.spawn(move || {
                for (k, lv) in l.iter_mut().enumerate() {
                    let (gx, gy, lo) = point_gradient(t * chunk + k, y, adj, w, nn_recip);
                    g[2 * k] = gx;
                    g[2 * k + 1] = gy;
                    *lv = lo;
                }
            });
        }
    });
    loss_pt.iter().sum()
}

/// Gradient of the PaCMAP loss (written into `grad`, `n x 2`); returns the loss. `nn_recip` = LocalMAP's
/// `low_dist_thres / 2`, which scales each neighbour pair's pull by `nn_recip / sqrt(d~)`.
pub fn gradient(y: &[f64], pairs: &PacmapPairs, w: (f64, f64, f64), nn_recip: Option<f64>, grad: &mut [f64]) -> f64 {
    let n = y.len() / 2;
    let adj = [partners(&pairs.neighbors, n), partners(&pairs.mid_near, n), partners(&pairs.further, n)];
    let mut loss_pt = vec![0.0; n];
    gradient_with(y, [&adj[0], &adj[1], &adj[2]], w, nn_recip, grad, &mut loss_pt)
}

/// LocalMAP's re-draw of point `i`'s further pairs among points within `thres` of it on the current map (not
/// itself, not a neighbour pair partner, not drawn twice). A slot with no such point found in 100 draws keeps its
/// previous partner.
fn resample_further_nearby(y: &[f64], pairs: &mut PacmapPairs, n: usize, n_nb: usize, n_fp: usize, thres: f64, rng: &mut Rng) {
    let t2 = thres * thres;
    for i in 0..n {
        let reject: Vec<u32> = pairs.neighbors[i * n_nb..(i + 1) * n_nb].iter().map(|p| p.1).collect();
        let mut chosen: Vec<u32> = Vec::with_capacity(n_fp);
        for slot in 0..n_fp {
            let mut found = None;
            for _ in 0..100 {
                let j = rng.below(n);
                if j == i || chosen.contains(&(j as u32)) || reject.contains(&(j as u32)) {
                    continue;
                }
                let (dx, dy) = (y[2 * i] - y[2 * j], y[2 * i + 1] - y[2 * j + 1]);
                if dx * dx + dy * dy <= t2 {
                    found = Some(j as u32);
                    break;
                }
            }
            let p = found.unwrap_or(pairs.further[i * n_fp + slot].1);
            chosen.push(p);
            pairs.further[i * n_fp + slot].1 = p;
        }
    }
}

/// PaCMAP (or LocalMAP, see [`PacmapParams::local_adjust`]) of `data` (`n x d`, row-major) into 2-D; returns
/// `n x 2` coordinates, row-major.
///
/// Deviations from the reference implementation, all deliberate:
/// * exact nearest neighbours (the reference uses an approximate index: Annoy or FAISS); data with more than 100
///   channels is not first reduced to 100 principal components (cytometry panels are well below that);
/// * the starting PCA is computed exactly from the covariance matrix instead of by scikit-learn's solver;
/// * double precision throughout (the reference works in float32);
/// * random pairs come from one seeded stream drawn point by point, so a seed gives the same map on every
///   machine (the reference's draws depend on its thread schedule unless `random_state` is set);
/// * LocalMAP's nearby re-draw gives up after 100 draws per slot; the reference's loop skips its attempt counter
///   on rejections for distance, so for a point with no near candidates it can run until a neighbour happens to
///   be drawn.
pub fn pacmap(data: &[f64], n: usize, d: usize, params: &PacmapParams) -> Result<Vec<f64>, String> {
    if data.len() != n * d || d == 0 {
        return Err("PaCMAP input must be a non-empty n x d matrix".into());
    }
    if data.iter().any(|v| !v.is_finite()) {
        return Err("PaCMAP input contains non-finite values".into());
    }
    if n < 8 {
        return Err(format!("PaCMAP needs at least 8 points (got {n})"));
    }
    if !(params.learning_rate > 0.0) || !params.learning_rate.is_finite() {
        return Err(format!("learning rate must be positive (got {})", params.learning_rate));
    }
    if let Some(t) = params.local_adjust {
        if !(t > 0.0) || !t.is_finite() {
            return Err(format!("LocalMAP distance threshold must be positive (got {t})"));
        }
    }
    let (n_nb, n_mn, n_fp) = pair_counts(n, params)?;
    let x = normalise(data, n, d)?;
    let mut rng = Rng::new(params.seed);
    let mut pairs = sample_pairs(&x, n, d, n_nb, n_mn, n_fp, &mut rng)?;
    let mut y = pca_init(&x, n, d, &mut rng)?;

    let (b1, b2) = (0.9f64, 0.999f64);
    let mut m = vec![0.0; n * 2];
    let mut v = vec![0.0; n * 2];
    let mut grad = vec![0.0; n * 2];
    let mut loss_pt = vec![0.0; n];
    let adj_nb = partners(&pairs.neighbors, n);
    let adj_mn = partners(&pairs.mid_near, n);
    let mut adj_fp = partners(&pairs.further, n);
    let (p1, p2, p3) = params.num_iters;
    for itr in 0..p1 + p2 + p3 {
        crate::cancel::here();
        let w = phase_weights(itr, params.num_iters);
        // LocalMAP changes the neighbour pull from the iteration after the second phase ends (reference: itr > p1 + p2)
        let local = params.local_adjust.filter(|_| itr > p1 + p2);
        gradient_with(&y, [&adj_nb, &adj_mn, &adj_fp], w, local.map(|t| t / 2.0), &mut grad, &mut loss_pt);
        let lr_t = params.learning_rate * (1.0 - b2.powi(itr as i32 + 1)).sqrt() / (1.0 - b1.powi(itr as i32 + 1));
        for k in 0..n * 2 {
            m[k] += (1.0 - b1) * (grad[k] - m[k]);
            v[k] += (1.0 - b2) * (grad[k] * grad[k] - v[k]);
            y[k] -= lr_t * m[k] / (v[k].sqrt() + 1e-7);
        }
        if let Some(t) = local {
            if itr % 10 == 0 {
                resample_further_nearby(&y, &mut pairs, n, n_nb, n_fp, t, &mut rng);
                adj_fp = partners(&pairs.further, n);
            }
        }
    }
    if y.iter().any(|c| !c.is_finite()) {
        return Err("PaCMAP diverged (non-finite coordinates)".into());
    }
    Ok(y)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gauss(rng: &mut Rng) -> f64 {
        let (u1, u2) = (rng.next_f64().max(1e-300), rng.next_f64());
        (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos()
    }

    /// Gaussian blobs: `sizes[c]` points around `centres[c]` with spread `sds[c]`.
    fn blobs(centres: &[Vec<f64>], sizes: &[usize], sds: &[f64], seed: u64) -> (Vec<f64>, Vec<usize>) {
        let mut rng = Rng::new(seed);
        let (mut x, mut lab) = (Vec::new(), Vec::new());
        // interleave the blobs so no test passes because of row order
        let total: usize = sizes.iter().sum();
        let mut left = sizes.to_vec();
        let mut c = 0;
        while lab.len() < total {
            if left[c] > 0 {
                left[c] -= 1;
                x.extend(centres[c].iter().map(|m| m + sds[c] * gauss(&mut rng)));
                lab.push(c);
            }
            c = (c + 1) % sizes.len();
        }
        (x, lab)
    }

    /// Share of points whose 10 nearest map neighbours mostly carry their own label.
    fn knn_label_agreement(y: &[f64], lab: &[usize]) -> f64 {
        let n = lab.len();
        let k = 10;
        let nb = knn(y, n, 2, k).unwrap();
        let ok = (0..n).filter(|&i| nb[i * k..(i + 1) * k].iter().filter(|&&j| lab[j as usize] == lab[i]).count() * 2 > k).count();
        ok as f64 / n as f64
    }

    #[test]
    fn pair_counts_follow_the_reference_rules() {
        let p = PacmapParams::default();
        assert_eq!(pair_counts(5000, &p).unwrap(), (10, 5, 20));
        // large n: round(10 + 15 (log10 n - 4)); 20,000 -> 14.5 -> 15 neighbours, round(7.5) = 8 (half to even), 30
        assert_eq!(pair_counts(20_000, &p).unwrap(), (15, 8, 30));
        assert_eq!(pair_counts(1_000_000, &p).unwrap(), (40, 20, 80));
        // n_neighbors 13 -> 6.5 rounds to 6, as Python's round does
        assert_eq!(pair_counts(5000, &PacmapParams { n_neighbors: Some(13), ..Default::default() }).unwrap(), (13, 6, 26));
        // too few points: shared out in proportion 1 : 0.5 : 2
        assert_eq!(pair_counts(20, &p).unwrap(), (5, 2, 11));
    }

    #[test]
    fn weights_follow_the_three_phases() {
        let it = (100, 100, 250);
        assert_eq!(phase_weights(0, it), (2.0, 1000.0, 1.0));
        assert!((phase_weights(50, it).1 - 501.5).abs() < 1e-12);
        assert_eq!(phase_weights(100, it), (3.0, 3.0, 1.0));
        assert_eq!(phase_weights(199, it), (3.0, 3.0, 1.0));
        assert_eq!(phase_weights(200, it), (1.0, 0.0, 1.0));
    }

    #[test]
    fn gradient_matches_finite_differences_of_the_loss() {
        let mut rng = Rng::new(3);
        let n = 12;
        let y: Vec<f64> = (0..n * 2).map(|_| 3.0 * gauss(&mut rng)).collect();
        let pairs = PacmapPairs { neighbors: vec![(0, 1), (2, 3), (4, 0)], mid_near: vec![(5, 6), (0, 7)], further: vec![(8, 9), (10, 11), (0, 3)] };
        for recip in [None, Some(5.0)] {
            let w = (1.7, 300.0, 1.3);
            let mut g = vec![0.0; n * 2];
            gradient(&y, &pairs, w, recip, &mut g);
            if recip.is_some() {
                // LocalMAP's neighbour term is a reweighted pull, not the gradient of a loss: check it directly
                let (dx, dy) = (y[0] - y[2], y[1] - y[3]);
                let dt = 1.0 + dx * dx + dy * dy;
                let c = 1.7 * 20.0 / (10.0 + dt).powi(2) * 5.0 / dt.sqrt();
                let mut g2 = vec![0.0; n * 2];
                gradient(&y, &PacmapPairs { neighbors: vec![(0, 1)], mid_near: vec![], further: vec![] }, w, recip, &mut g2);
                assert!((g2[0] - c * dx).abs() < 1e-12 && (g2[3] + c * dy).abs() < 1e-12);
                continue;
            }
            let mut scratch = vec![0.0; n * 2];
            let h = 1e-6;
            for k in 0..n * 2 {
                let (mut yp, mut ym) = (y.clone(), y.clone());
                yp[k] += h;
                ym[k] -= h;
                let fd = (gradient(&yp, &pairs, w, None, &mut scratch) - gradient(&ym, &pairs, w, None, &mut scratch)) / (2.0 * h);
                assert!((fd - g[k]).abs() < 1e-6 * fd.abs().max(1.0), "coordinate {k}: {fd} vs {}", g[k]);
            }
        }
    }

    #[test]
    fn the_threaded_point_by_point_gradient_equals_the_pairwise_sum() {
        // 6000 points: above the threshold where the gradient is shared out over threads
        let mut rng = Rng::new(8);
        let n = 6000;
        let y: Vec<f64> = (0..n * 2).map(|_| 5.0 * gauss(&mut rng)).collect();
        let mut draw = |m: usize| -> Vec<(u32, u32)> { (0..m).map(|t| ((t % n) as u32, ((t % n + 1 + rng.below(n - 1)) % n) as u32)).collect() };
        let pairs = PacmapPairs { neighbors: draw(n * 10), mid_near: draw(n * 5), further: draw(n * 20) };
        let w = (2.0, 400.0, 1.0);
        for recip in [None, Some(5.0)] {
            let mut g = vec![0.0; n * 2];
            let loss = gradient(&y, &pairs, w, recip, &mut g);
            let mut g2 = vec![0.0; n * 2];
            assert_eq!(loss, gradient(&y, &pairs, w, recip, &mut g2));
            assert_eq!(g, g2, "repeatable");
            // the plain pair-by-pair accumulation
            let mut want = vec![0.0; n * 2];
            let mut want_loss = 0.0;
            for (kind, list) in [&pairs.neighbors, &pairs.mid_near, &pairs.further].into_iter().enumerate() {
                for &(i, j) in list {
                    let (i, j) = (i as usize, j as usize);
                    let (dx, dy) = (y[2 * i] - y[2 * j], y[2 * i + 1] - y[2 * j + 1]);
                    let dt = 1.0 + dx * dx + dy * dy;
                    let c = match kind {
                        0 => {
                            want_loss += w.0 * dt / (10.0 + dt);
                            w.0 * 20.0 / (10.0 + dt).powi(2) * recip.map_or(1.0, |r| r / dt.sqrt())
                        }
                        1 => {
                            want_loss += w.1 * dt / (10000.0 + dt);
                            w.1 * 20000.0 / (10000.0 + dt).powi(2)
                        }
                        _ => {
                            want_loss += w.2 / (1.0 + dt);
                            -w.2 * 2.0 / (1.0 + dt).powi(2)
                        }
                    };
                    want[2 * i] += c * dx;
                    want[2 * i + 1] += c * dy;
                    want[2 * j] -= c * dx;
                    want[2 * j + 1] -= c * dy;
                }
            }
            let err = g.iter().zip(&want).map(|(a, b)| (a - b).abs() / b.abs().max(1e-3)).fold(0.0, f64::max);
            assert!(err < 1e-10, "max relative gradient error {err}");
            assert!((loss - want_loss).abs() < 1e-9 * want_loss, "{loss} vs {want_loss}");
        }
    }

    #[test]
    fn neighbour_pairs_use_the_scaled_distance_and_further_pairs_avoid_neighbours() {
        let (x, _) = blobs(&[vec![0.0; 4], vec![6.0, 0.0, 0.0, 0.0]], &[150, 150], &[0.3, 2.0], 9);
        let n = 300;
        let xn = normalise(&x, n, 4).unwrap();
        let mut rng = Rng::new(1);
        let p = sample_pairs(&xn, n, 4, 10, 5, 20, &mut rng).unwrap();
        assert_eq!((p.neighbors.len(), p.mid_near.len(), p.further.len()), (3000, 1500, 6000));
        for i in 0..n {
            let nbs: Vec<u32> = p.neighbors[i * 10..(i + 1) * 10].iter().map(|q| q.1).collect();
            assert!(nbs.iter().all(|&j| j as usize != i));
            let fps: Vec<u32> = p.further[i * 20..(i + 1) * 20].iter().map(|q| q.1).collect();
            assert!(fps.iter().all(|&j| j as usize != i && !nbs.contains(&j)), "further pair inside the neighbours of {i}");
            let mut u = fps.clone();
            u.sort();
            u.dedup();
            assert_eq!(u.len(), 20, "further pairs of {i} are distinct");
            let mns: Vec<u32> = p.mid_near[i * 5..(i + 1) * 5].iter().map(|q| q.1).collect();
            assert!(mns.iter().all(|&j| j as usize != i));
        }
        // a mid-near partner is the 2nd closest of 6 random points: on average far closer than a random point
        let mean = |v: &[(u32, u32)]| v.iter().map(|&(i, j)| sq_dist(&xn, 4, i as usize, j as usize)).sum::<f64>() / v.len() as f64;
        assert!(mean(&p.mid_near) < 0.7 * mean(&p.further), "{} vs {}", mean(&p.mid_near), mean(&p.further));
    }

    #[test]
    fn blobs_of_different_sizes_stay_separate_and_neighbourhoods_are_kept() {
        let d = 10;
        let centres: Vec<Vec<f64>> = (0..5).map(|c| (0..d).map(|j| if j == c { 12.0 } else if j == (c + 3) % d { 6.0 } else { 0.0 }).collect()).collect();
        let sizes = [60, 150, 300, 450, 600];
        let (x, lab) = blobs(&centres, &sizes, &[1.0, 0.6, 1.5, 1.0, 2.0], 11);
        let n = lab.len();
        let y = pacmap(&x, n, d, &PacmapParams::default()).unwrap();
        let q = crate::embedmetrics::map_quality(&x, d, &y, n, None, 1).unwrap();
        let agree = knn_label_agreement(&y, &lab);
        eprintln!("PaCMAP blobs: trustworthiness {:.4}, continuity {:.4}, 15-NN preservation {:.3}, label agreement {agree:.4}", q.trustworthiness, q.continuity, q.preservation);
        assert!(q.trustworthiness >= 0.9, "trustworthiness {}", q.trustworthiness);
        assert!(agree >= 0.95, "label agreement {agree}");
        assert_eq!(y, pacmap(&x, n, d, &PacmapParams::default()).unwrap(), "same seed, same map");
        assert_ne!(y, pacmap(&x, n, d, &PacmapParams { seed: 7, ..Default::default() }).unwrap(), "the seed is used");
    }

    /// Order of the blob centres along the first principal axis of the map.
    fn order_on_map(y: &[f64], lab: &[usize], k: usize) -> Vec<usize> {
        let mut c = vec![[0.0f64; 2]; k];
        let mut cnt = vec![0usize; k];
        for (i, &l) in lab.iter().enumerate() {
            c[l][0] += y[2 * i];
            c[l][1] += y[2 * i + 1];
            cnt[l] += 1;
        }
        c.iter_mut().zip(&cnt).for_each(|(p, &m)| {
            p[0] /= m as f64;
            p[1] /= m as f64;
        });
        let mean = [c.iter().map(|p| p[0]).sum::<f64>() / k as f64, c.iter().map(|p| p[1]).sum::<f64>() / k as f64];
        let (mut sxx, mut sxy, mut syy) = (0.0, 0.0, 0.0);
        for p in &c {
            let (a, b) = (p[0] - mean[0], p[1] - mean[1]);
            sxx += a * a;
            sxy += a * b;
            syy += b * b;
        }
        // leading eigenvector of the 2 x 2 scatter matrix
        let theta = 0.5 * (2.0 * sxy).atan2(sxx - syy);
        let (ux, uy) = (theta.cos(), theta.sin());
        let mut idx: Vec<usize> = (0..k).collect();
        idx.sort_by(|&a, &b| (c[a][0] * ux + c[a][1] * uy).total_cmp(&(c[b][0] * ux + c[b][1] * uy)));
        idx
    }

    #[test]
    fn blobs_on_a_line_keep_their_order_on_the_map() {
        // Five blobs at equal steps along one random direction of a 20-D space: PaCMAP's mid-near pairs are meant
        // to keep this global arrangement, so the map must list them in order along its main axis.
        let d = 20;
        let mut rng = Rng::new(5);
        let mut dir: Vec<f64> = (0..d).map(|_| gauss(&mut rng)).collect();
        let norm = dir.iter().map(|v| v * v).sum::<f64>().sqrt();
        dir.iter_mut().for_each(|v| *v /= norm);
        let centres: Vec<Vec<f64>> = (0..5).map(|t| dir.iter().map(|v| v * 10.0 * t as f64).collect()).collect();
        let (x, lab) = blobs(&centres, &[200, 300, 200, 300, 200], &[1.0; 5], 21);
        let n = lab.len();
        for seed in [1u64, 2, 3] {
            for params in [PacmapParams { seed, ..Default::default() }, PacmapParams { seed, ..PacmapParams::localmap() }] {
                let y = pacmap(&x, n, d, &params).unwrap();
                let order = order_on_map(&y, &lab, 5);
                let fwd = order == vec![0, 1, 2, 3, 4];
                let back = order == vec![4, 3, 2, 1, 0];
                eprintln!("seed {seed} local {:?}: order on the map {order:?}", params.local_adjust);
                assert!(fwd || back, "seed {seed}, local {:?}: order {order:?}", params.local_adjust);
            }
        }
    }

    #[test]
    fn localmap_separates_blobs_and_is_reproducible() {
        let d = 8;
        let centres: Vec<Vec<f64>> = (0..4).map(|c| (0..d).map(|j| if j == c { 7.0 } else { 0.0 }).collect()).collect();
        let (x, lab) = blobs(&centres, &[200, 300, 400, 500], &[1.0; 4], 4);
        let n = lab.len();
        let p = PacmapParams::localmap();
        let y = pacmap(&x, n, d, &p).unwrap();
        let q = crate::embedmetrics::map_quality(&x, d, &y, n, None, 1).unwrap();
        let agree = knn_label_agreement(&y, &lab);
        eprintln!("LocalMAP blobs: trustworthiness {:.4}, label agreement {agree:.4}", q.trustworthiness);
        assert!(q.trustworthiness >= 0.9 && agree >= 0.95);
        assert_eq!(y, pacmap(&x, n, d, &p).unwrap());
    }

    #[test]
    fn bad_inputs_are_errors() {
        let x = vec![1.0; 40];
        assert!(pacmap(&x, 20, 2, &PacmapParams::default()).is_err(), "constant data");
        let mut y: Vec<f64> = (0..40).map(|v| v as f64).collect();
        assert!(pacmap(&y[..39], 20, 2, &PacmapParams::default()).is_err());
        assert!(pacmap(&y[..10], 5, 2, &PacmapParams::default()).is_err(), "too few points");
        y[3] = f64::NAN;
        assert!(pacmap(&y, 20, 2, &PacmapParams::default()).is_err());
        let z: Vec<f64> = (0..40).map(|v| (v as f64 * 0.37).sin()).collect();
        assert!(pacmap(&z, 20, 2, &PacmapParams { local_adjust: Some(-1.0), ..Default::default() }).is_err());
        // one channel still gives a 2-D map (the flat axis starts from small noise)
        let w: Vec<f64> = (0..60).map(|v| (v as f64 * 0.37).sin() + if v % 2 == 0 { 5.0 } else { 0.0 }).collect();
        let m = pacmap(&w, 60, 1, &PacmapParams::default()).unwrap();
        assert!(m.iter().all(|c| c.is_finite()));
    }

    /// 20,000 points x 20 channels, the size of a typical map run: run with
    /// `cargo test -p sf-core --release pacmap_runtime -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn pacmap_runtime_20k_by_20() {
        let d = 20;
        let centres: Vec<Vec<f64>> = (0..10).map(|c| (0..d).map(|j| if j == c || j == c + 10 { 6.0 } else { 0.0 }).collect()).collect();
        let (x, lab) = blobs(&centres, &[2000; 10], &[1.0; 10], 8);
        let n = lab.len();
        let t = std::time::Instant::now();
        let y = pacmap(&x, n, d, &PacmapParams::default()).unwrap();
        let secs = t.elapsed().as_secs_f64();
        let agree = knn_label_agreement(&y, &lab);
        eprintln!("PaCMAP 20k x 20: {secs:.2} s, label agreement {agree:.4}");
        let t = std::time::Instant::now();
        pacmap(&x, n, d, &PacmapParams::localmap()).unwrap();
        eprintln!("LocalMAP 20k x 20: {:.2} s", t.elapsed().as_secs_f64());
        assert!(secs < 30.0, "{secs} s");
    }
}
