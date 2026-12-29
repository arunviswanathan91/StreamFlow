//! PHATE map for continuous processes (trajectories, branching differentiation). Written from the paper only: K. R.
//! Moon, D. van Dijk, Z. Wang et al., "Visualizing structure and transitions in high-dimensional biological data",
//! Nature Biotechnology 37:1482-1492, 2019 (author manuscript PMC7073148, Online Methods). The authors' code is under a
//! non-commercial licence and was not opened.
//!
//! What it does, in plain words: a map that keeps both the local neighbourhoods and the long-range progression of a
//! continuous process, so branches of a differentiation tree stay apart and in order. Steps (Online Methods):
//! 1. Alpha-decaying kernel (Eq. 3): `K(x,y) = 1/2 exp(-(|x-y| / eps_k(x))^alpha) + 1/2 exp(-(|x-y| / eps_k(y))^alpha)`,
//!    `eps_k(x)` the distance to the k-th nearest neighbour (self excluded), Euclidean distance. Defaults k = 5,
//!    alpha = 10 ("works well for all the data sets presented").
//! 2. Diffusion operator: `P = D^-1 K` (row normalisation, Eqs. 1-2).
//! 3. Diffusion time t (when not given): the von Neumann entropy `H(t) = -sum eta_i log eta_i`,
//!    `eta_i = |lambda_i|^t / sum_j |lambda_j|^t`, `lambda` the eigenvalues of P (computed from the symmetric conjugate
//!    `D^-1/2 K D^-1/2`), for t = 1..t_max; t is the knee of H(t) found by fitting two straight lines (first value to
//!    the candidate, candidate to the last value) and taking the candidate with the smallest total squared error.
//! 4. Potential distance (Eq. 6): `U = -log(P^t)` row-wise, `V(x,y) = |U_x - U_y|` (Euclidean between rows).
//! 5. Embedding: classical MDS of V as the start, then metric MDS minimising `sum (V_ij - |y_i - y_j|)^2` (Eq. 9),
//!    solved here by SMACOF (Guttman transform; de Leeuw 1977), which never increases that stress.
//! 6. Landmarks for large data (section "Scalability"): PCA of P, k-means into M clusters, `P_NM(i,j) = sum_{c in C_j}
//!    P(i,c)` (Eq. 10), `P_MN(j,i) = sum_{c in C_j} Q(j,c) P(c,i)` with `Q(j,c) = deg(c) / sum_{z in C_j} deg(z)`
//!    (Eq. 11), compressed diffusion `P_MM = P_MN P_NM` (Eq. 12), the landmarks embedded by steps 3-5 with `P_MM`,
//!    and every point placed at `Y = P_NM Y_landmarks` (Eq. 13). The kernel is then kept sparse: entries below
//!    `threshold` (paper: e.g. 1e-4) are set to zero.
//!
//! Choices this module makes where the paper is silent (Supplementary Note 1 could not be read), stated so nobody
//! mistakes them for the paper's: an exact `1e-300` floor inside the log (a zero transition probability would give an
//! infinite potential); natural log in H(t); t tried from 1 to 100; SMACOF to a relative stress change of 1e-6 or 300
//! rounds; H(t) from ALL eigenvalues (Householder + implicit symmetric QR, [`symmetric_eigenvalues`]); the classical
//! MDS axes by Jacobi up to 400 nodes and block Krylov ([`crate::dpt::lanczos_top`]) above; the exact route up to
//! `exact_max` points (default 2000), landmarks above; default 1000 landmarks, found by k-means on the first 20
//! (uncentred) principal components of the rows of P, computed by a randomised range finder (Halko, Martinsson &
//! Tropp 2011), the k-means fitted on a seeded subsample of at most 20 x landmarks events and then applied to all.
//! Neighbours come from [`crate::nndescent::knn_graph`] (exact up to its limit, NN-Descent above).
//!
//! Exact duplicates (common in integer or saturated data): an event with `k` or more copies of itself has a k-th
//! neighbour at distance 0, so no bandwidth. Its bandwidth is then the distance to its k-th nearest *different*
//! position, and [`Phate::zero_bandwidth_points`] says how many events that concerned. Copies get the same place on the
//! map. The landmark route works on the distinct positions, each weighted by its number of copies (the diffusion is
//! the same: copies have identical transition rows), so a large pile of saturated events costs nothing.
//!
//! Memory: dense matrices are only built for up to [`MAX_DENSE`] nodes (about 1.5 GB at that size by count of the matrices, 0.2 GB at the
//! default 2000), above which the landmark route is used whatever `exact_max` says; the landmark route keeps everything
//! per event sparse. Above [`MAX_EVENTS`] events the map is made of a seeded sample of that size, and
//! [`Phate::rows`] says which events are on it.
//!
//! A property worth knowing: when the neighbour graph falls apart into pieces (well separated populations), P^t has
//! exact zeros between pieces, their potential distance is set by the 1e-300 floor (about 690 per coordinate), and the
//! map places whole pieces far apart while the shape inside each piece is compressed. PHATE is meant for continuous
//! processes; on discrete populations this is expected, not an error.

use crate::kmeans::kmeans;
use crate::linalg;
use crate::nndescent::knn_graph;
use std::sync::atomic::AtomicBool;

/// Most nodes for which dense node-by-node matrices are built (the exact route, or the landmarks).
pub const MAX_DENSE: usize = 6000;

/// Most events on one map; above, a seeded sample of this many is mapped.
pub const MAX_EVENTS: usize = 200_000;

#[derive(Debug, Clone, PartialEq)]
pub struct PhateOptions {
    pub k: usize,
    pub alpha: f64,
    /// Diffusion time; `None` = chosen by the von Neumann entropy knee.
    pub t: Option<usize>,
    /// Largest t tried by the knee rule.
    pub t_max: usize,
    pub dims: usize,
    /// Number of landmarks when the landmark route is used.
    pub landmarks: usize,
    /// Above this many points, the landmark route is used.
    pub exact_max: usize,
    /// Kernel entries below this are set to zero on the landmark route.
    pub threshold: f64,
    pub smacof_iter: usize,
    pub smacof_tol: f64,
    pub seed: u64,
}

impl Default for PhateOptions {
    fn default() -> Self {
        PhateOptions { k: 5, alpha: 10.0, t: None, t_max: 100, dims: 2, landmarks: 1000, exact_max: 2000, threshold: 1e-4, smacof_iter: 300, smacof_tol: 1e-6, seed: 1 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhateRoute {
    /// Every point is a node of the diffusion.
    Exact,
    /// The landmark compression of the paper's "Scalability" section.
    Landmarks { landmarks: usize },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Phate {
    /// `rows.len() x dims` coordinates (`n x dims` up to [`MAX_EVENTS`] events).
    pub embedding: Vec<f64>,
    /// The input row of every mapped event, ascending: all of them, or the seeded sample above [`MAX_EVENTS`].
    pub rows: Vec<usize>,
    pub dims: usize,
    /// The diffusion time used.
    pub t: usize,
    /// True when t came from the knee rule.
    pub t_chosen: bool,
    /// `H(t)` for t = 1..t_max when the knee rule ran (empty otherwise).
    pub entropy: Vec<f64>,
    pub route: PhateRoute,
    /// Normalised metric-MDS stress `sum (V - D)^2 / sum V^2` at the end (of the landmarks on the landmark route).
    pub stress: f64,
    pub smacof_iterations: usize,
    /// Landmark (cluster) of every point on the landmark route (empty otherwise).
    pub landmark_of: Vec<usize>,
    /// Different positions among the mapped events (fewer than `rows.len()` when there are exact duplicates).
    pub distinct_points: usize,
    /// Mapped events with `k` or more exact copies, whose bandwidth was taken from the nearest different positions.
    pub zero_bandwidth_points: usize,
}

fn check(x: &[f64], n: usize, d: usize, opt: &PhateOptions) -> Result<(), String> {
    if n < 3 || d == 0 {
        return Err("PHATE needs at least 3 points and one marker".into());
    }
    if x.len() != n * d {
        return Err(format!("the data should hold {n} points x {d} markers = {} values, it holds {}", n * d, x.len()));
    }
    if let Some(i) = x.iter().position(|v| !v.is_finite()) {
        return Err(format!("point {} marker {} is not a finite number", i / d + 1, i % d + 1));
    }
    if opt.k == 0 || opt.k >= n {
        return Err(format!("k must be between 1 and {} (the number of points minus one)", n - 1));
    }
    if !(opt.alpha > 0.0) || opt.dims == 0 || opt.t == Some(0) || opt.t_max < 3 || opt.smacof_iter == 0 {
        return Err("alpha must be positive, dims and t at least 1, t_max at least 3, and SMACOF needs at least 1 round".into());
    }
    if opt.landmarks < opt.dims + 2 {
        return Err("use more landmarks than embedding dimensions plus one".into());
    }
    Ok(())
}

fn dist(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(p, q)| (p - q) * (p - q)).sum::<f64>().sqrt()
}

/// The distinct positions of a data set, in order of first appearance.
struct Distinct {
    /// `positions x d`.
    x: Vec<f64>,
    /// The position of every event.
    of: Vec<usize>,
    /// Events at every position.
    count: Vec<usize>,
}

fn distinct(x: &[f64], n: usize, d: usize) -> Result<Distinct, String> {
    let mut seen: std::collections::HashMap<Vec<u64>, usize> = std::collections::HashMap::with_capacity(n);
    let mut out = Distinct { x: Vec::with_capacity(n * d), of: Vec::with_capacity(n), count: Vec::new() };
    for row in x.chunks_exact(d) {
        // + 0.0 makes -0 and 0 the same position
        let u = *seen.entry(row.iter().map(|v| (v + 0.0).to_bits()).collect()).or_insert(out.count.len());
        if u == out.count.len() {
            out.count.push(0);
            out.x.extend_from_slice(row);
        }
        out.count[u] += 1;
        out.of.push(u);
    }
    if out.count.len() < 3 {
        return Err(format!("the {n} points hold only {} different position(s), the rest are exact duplicates; a map needs at least 3", out.count.len()));
    }
    Ok(out)
}

/// Bandwidth of every distinct position: the distance to the k-th nearest neighbour among all events (self excluded,
/// copies counted), or, where that is 0, to the k-th nearest different position (the farthest if there are fewer).
/// Also the number of events of the second kind. `nn` holds the `kk` nearest positions of each, nearest first.
fn bandwidths(u: &Distinct, d: usize, k: usize, nn: &[u32], kk: usize) -> (Vec<f64>, usize) {
    let mut zero = 0;
    let eps = (0..u.count.len())
        .map(|a| {
            let near = &nn[a * kk..(a + 1) * kk];
            let mut seen = u.count[a] - 1;
            let at = if seen >= k {
                zero += u.count[a];
                k.min(kk) - 1
            } else {
                near.iter()
                    .position(|&b| {
                        seen += u.count[b as usize];
                        seen >= k
                    })
                    .unwrap_or(kk - 1)
            };
            let b = near[at] as usize;
            // positions so close that the squared distance underflows still need a positive bandwidth
            dist(&u.x[a * d..(a + 1) * d], &u.x[b * d..(b + 1) * d]).max(f64::MIN_POSITIVE)
        })
        .collect();
    (eps, zero)
}

fn kernel_value(dxy: f64, ex: f64, ey: f64, alpha: f64) -> f64 {
    0.5 * (-(dxy / ex).powf(alpha)).exp() + 0.5 * (-(dxy / ey).powf(alpha)).exp()
}

/// The dense alpha-decaying kernel (`n x n`).
pub fn kernel(x: &[f64], n: usize, d: usize, k: usize, alpha: f64) -> Result<Vec<f64>, String> {
    Ok(dense_kernel(x, n, d, k, alpha)?.0)
}

/// The kernel, the number of distinct positions and the number of events whose k-NN distance was 0.
fn dense_kernel(x: &[f64], n: usize, d: usize, k: usize, alpha: f64) -> Result<(Vec<f64>, usize, usize), String> {
    let u = distinct(x, n, d)?;
    let m = u.count.len();
    let kk = k.min(m - 1);
    let nn = knn_graph(&u.x, m, d, kk)?;
    let (eps_u, zero) = bandwidths(&u, d, k, &nn, kk);
    let eps: Vec<f64> = u.of.iter().map(|&a| eps_u[a]).collect();
    let mut kmat = vec![0.0; n * n];
    for i in 0..n {
        kmat[i * n + i] = 1.0;
        for j in i + 1..n {
            let v = kernel_value(dist(&x[i * d..(i + 1) * d], &x[j * d..(j + 1) * d]), eps[i], eps[j], alpha);
            kmat[i * n + j] = v;
            kmat[j * n + i] = v;
        }
    }
    Ok((kmat, m, zero))
}

/// Dense symmetric matrices up to this size are decomposed in full (Jacobi); above, only the leading eigenpairs are
/// computed by [`crate::dpt::lanczos_top`].
const FULL_EIG_MAX: usize = 400;

/// Leading eigenvalues of a dense symmetric `m x m` matrix, descending: all of them when `m <= FULL_EIG_MAX`, else the
/// `count` largest.
pub(crate) fn top_eigen(a: &[f64], m: usize, count: usize, seed: u64) -> Result<(Vec<f64>, Vec<Vec<f64>>), String> {
    if m <= FULL_EIG_MAX {
        let (vals, vecs) = linalg::sym_eig(a, m).map_err(|e| e.to_string())?;
        let c = count.min(m);
        let cols = (0..c).map(|j| (0..m).map(|i| vecs[i * m + j]).collect()).collect();
        return Ok((vals, cols));
    }
    let mul = |v: &[f64], out: &mut [f64]| {
        for i in 0..m {
            out[i] = a[i * m..(i + 1) * m].iter().zip(v).map(|(p, q)| p * q).sum();
        }
    };
    crate::dpt::lanczos_top(&mul, m, count.min(m), seed)
}

/// All eigenvalues of a dense symmetric `m x m` matrix, descending: Householder reduction to tridiagonal form, then
/// the implicit symmetric QR algorithm with Wilkinson shifts (Golub & Van Loan, Matrix Computations, 4th ed.,
/// Algorithms 8.3.1 and 8.3.3). O(m^3) with a small constant; eigenvalues only.
pub fn symmetric_eigenvalues(a: &[f64], m: usize) -> Result<Vec<f64>, String> {
    eigenvalues(a, m, None)
}

fn eigenvalues(a: &[f64], m: usize, cancel: Option<&AtomicBool>) -> Result<Vec<f64>, String> {
    if a.len() != m * m {
        return Err(format!("expected a {m} x {m} matrix"));
    }
    let mut a = a.to_vec();
    let (mut diag, mut off) = (vec![0.0; m], vec![0.0; m]);
    // Householder: zero column k below the subdiagonal, A <- H A H
    for k in 0..m.saturating_sub(2) {
        crate::cancel::check(cancel)?;
        let alpha_sq: f64 = (k + 1..m).map(|i| a[i * m + k] * a[i * m + k]).sum();
        if alpha_sq == 0.0 {
            continue;
        }
        let x0 = a[(k + 1) * m + k];
        // alpha = -sign(x0) |x| (sign(0) = +1), so v[0] = x0 - alpha does not cancel
        let alpha = if x0 >= 0.0 { -alpha_sq.sqrt() } else { alpha_sq.sqrt() };
        let mut v: Vec<f64> = (k + 1..m).map(|i| a[i * m + k]).collect();
        v[0] -= alpha;
        let vnorm2: f64 = v.iter().map(|x| x * x).sum();
        if vnorm2 == 0.0 {
            continue;
        }
        let r = m - k - 1;
        // p = A_sub v * 2 / |v|^2, w = p - (p.v / |v|^2) v ; A_sub -= v w' + w v'
        let beta = 2.0 / vnorm2;
        let mut p = vec![0.0; r];
        for i in 0..r {
            p[i] = beta * (0..r).map(|j| a[(k + 1 + i) * m + k + 1 + j] * v[j]).sum::<f64>();
        }
        let kappa = 0.5 * beta * p.iter().zip(&v).map(|(x, y)| x * y).sum::<f64>();
        let w: Vec<f64> = p.iter().zip(&v).map(|(x, y)| x - kappa * y).collect();
        for i in 0..r {
            for j in 0..r {
                a[(k + 1 + i) * m + k + 1 + j] -= v[i] * w[j] + w[i] * v[j];
            }
        }
        a[(k + 1) * m + k] = alpha;
        a[k * m + k + 1] = alpha;
        for i in k + 2..m {
            a[i * m + k] = 0.0;
            a[k * m + i] = 0.0;
        }
    }
    for i in 0..m {
        diag[i] = a[i * m + i];
        if i + 1 < m {
            off[i] = a[(i + 1) * m + i];
        }
    }
    // implicit symmetric QR on (diag, off)
    let mut hi = m;
    let mut sweeps = 0usize;
    while hi > 1 {
        // deflate converged trailing entries
        let tiny = |i: usize, d: &[f64], e: &[f64]| e[i].abs() <= f64::EPSILON * (d[i].abs() + d[i + 1].abs());
        if tiny(hi - 2, &diag, &off) {
            off[hi - 2] = 0.0;
            hi -= 1;
            continue;
        }
        let mut lo = hi - 2;
        while lo > 0 && !tiny(lo - 1, &diag, &off) {
            lo -= 1;
        }
        sweeps += 1;
        if sweeps > 60 * m.max(1) {
            return Err("the symmetric QR iteration did not converge".into());
        }
        // Wilkinson shift from the trailing 2 x 2 block
        let (dn, dn1, en1) = (diag[hi - 1], diag[hi - 2], off[hi - 2]);
        let delta = 0.5 * (dn1 - dn);
        let sgn = if delta >= 0.0 { 1.0 } else { -1.0 };
        let mu = dn - en1 * en1 / (delta + sgn * (delta * delta + en1 * en1).sqrt());
        // Chase the bulge: rotation R on rows/columns (k, k+1), R = [[c, s], [-s, c]], chosen so that R (x, z)' =
        // (r, 0)'. At k = lo, (x, z) is the shifted first column; after that, x is off[k-1] and z the bulge at
        // (k-1, k+1), which the rotation removes. T <- R T R'.
        let (mut x, mut z) = (diag[lo] - mu, off[lo]);
        for k in lo..hi - 1 {
            let r = x.hypot(z);
            let (c, s) = if r == 0.0 { (1.0, 0.0) } else { (x / r, z / r) };
            if k > lo {
                off[k - 1] = r;
            }
            let (a_, b_, d_) = (diag[k], off[k], diag[k + 1]);
            diag[k] = c * c * a_ + 2.0 * c * s * b_ + s * s * d_;
            diag[k + 1] = s * s * a_ - 2.0 * c * s * b_ + c * c * d_;
            off[k] = c * s * (d_ - a_) + (c * c - s * s) * b_;
            if k + 1 < hi - 1 {
                // the new bulge at (k, k+2) and the rotated (k+1, k+2) entry
                x = off[k];
                z = s * off[k + 1];
                off[k + 1] *= c;
            }
        }
    }
    diag.sort_by(|p, q| q.total_cmp(p));
    Ok(diag)
}

/// Eigenvalues of the row-normalised `P = D^-1 K` (via the symmetric conjugate `D^-1/2 K D^-1/2`), all of them.
fn diffusion_eigenvalues(kmat: &[f64], n: usize, cancel: Option<&AtomicBool>) -> Result<Vec<f64>, String> {
    let deg: Vec<f64> = (0..n).map(|i| kmat[i * n..(i + 1) * n].iter().sum()).collect();
    let a: Vec<f64> = (0..n * n).map(|q| kmat[q] / (deg[q / n] * deg[q % n]).sqrt()).collect();
    eigenvalues(&a, n, cancel)
}

/// Eigenvalues of the compressed landmark operator `P_MM` (`m x m`). It is reversible: with `D` the summed kernel
/// degree of every landmark (its stationary distribution, up to a factor), `D P_MM` is symmetric, so the similar matrix
/// `D^1/2 P_MM D^-1/2` is symmetric and has the same eigenvalues. (`(P + P') / 2` is not similar to `P`: its
/// eigenvalues are others, the largest above 1.)
fn compressed_eigenvalues(p_mm: &[f64], degree: &[f64], m: usize, cancel: Option<&AtomicBool>) -> Result<Vec<f64>, String> {
    let r: Vec<f64> = degree.iter().map(|v| v.sqrt()).collect();
    let s: Vec<f64> = (0..m * m).map(|q| r[q / m] * p_mm[q] / r[q % m]).collect();
    eigenvalues(&s, m, cancel)
}

/// Von Neumann entropy of `P^t` for t = 1..t_max from the eigenvalues of P.
pub fn von_neumann_entropy(eigenvalues: &[f64], t_max: usize) -> Vec<f64> {
    (1..=t_max)
        .map(|t| {
            let p: Vec<f64> = eigenvalues.iter().map(|l| l.abs().powi(t as i32)).collect();
            let s: f64 = p.iter().sum();
            -p.iter().filter(|v| **v > 0.0).map(|v| v / s * (v / s).ln()).sum::<f64>()
        })
        .collect()
}

/// Knee of a curve by two straight lines (first point to the candidate, candidate to the last point): the candidate
/// with the smallest total squared error. `y[i]` belongs to `x = i + 1`; returns that `x`.
pub fn knee(y: &[f64]) -> usize {
    let m = y.len();
    if m < 3 {
        return 1;
    }
    let line_err = |a: usize, b: usize| -> f64 {
        let (xa, xb) = (a as f64, b as f64);
        (a..=b).map(|i| {
            let f = y[a] + (y[b] - y[a]) * (i as f64 - xa) / (xb - xa);
            (y[i] - f) * (y[i] - f)
        }).sum()
    };
    let best = (1..m - 1).fold((1, f64::INFINITY), |(bi, be), c| {
        let e = line_err(0, c) + line_err(c, m - 1);
        if e < be { (c, e) } else { (bi, be) }
    });
    best.0 + 1
}

/// `M^t` for a dense row-stochastic `m x m` matrix by repeated squaring.
/// Stops early, with a meaningless result, once `cancel` is set (the caller checks).
fn mat_pow(p: &[f64], m: usize, t: usize, cancel: Option<&AtomicBool>) -> Vec<f64> {
    let mut result: Vec<f64> = (0..m * m).map(|q| if q / m == q % m { 1.0 } else { 0.0 }).collect();
    let mut base = p.to_vec();
    let mut e = t;
    while e > 0 && crate::cancel::check(cancel).is_ok() {
        if e & 1 == 1 {
            result = linalg::matmul(&result, &base, m, m, m);
        }
        e >>= 1;
        if e > 0 {
            base = linalg::matmul(&base, &base, m, m, m);
        }
    }
    result
}

/// Potential distances between the rows of `P^t` (`m x m`).
fn potential_distances(pt: &[f64], m: usize) -> Vec<f64> {
    let u: Vec<f64> = pt.iter().map(|v| -(v.max(1e-300)).ln()).collect();
    let mut v = vec![0.0; m * m];
    for i in 0..m {
        for j in i + 1..m {
            let dd = dist(&u[i * m..(i + 1) * m], &u[j * m..(j + 1) * m]);
            v[i * m + j] = dd;
            v[j * m + i] = dd;
        }
    }
    v
}

/// Potential distances `V_t` of a dense row-stochastic `m x m` operator `p` (Eq. 6), `m x m`.
pub fn potential(p: &[f64], m: usize, t: usize) -> Vec<f64> {
    potential_distances(&mat_pow(p, m, t, None), m)
}

/// The row-normalised diffusion operator of a kernel (`n x n`).
pub fn diffusion_operator(kmat: &[f64], n: usize) -> Vec<f64> {
    let deg: Vec<f64> = (0..n).map(|i| kmat[i * n..(i + 1) * n].iter().sum()).collect();
    (0..n * n).map(|q| kmat[q] / deg[q / n]).collect()
}

/// Classical MDS of a distance matrix into `dims` dimensions.
pub fn classical_mds(v: &[f64], m: usize, dims: usize) -> Result<Vec<f64>, String> {
    let sq: Vec<f64> = v.iter().map(|x| x * x).collect();
    let rmean: Vec<f64> = (0..m).map(|i| sq[i * m..(i + 1) * m].iter().sum::<f64>() / m as f64).collect();
    let all = rmean.iter().sum::<f64>() / m as f64;
    let b: Vec<f64> = (0..m * m).map(|q| -0.5 * (sq[q] - rmean[q / m] - rmean[q % m] + all)).collect();
    let (vals, vecs) = top_eigen(&b, m, dims, 7)?;
    let mut y = vec![0.0; m * dims];
    for c in 0..dims.min(m).min(vecs.len()) {
        let s = vals[c].max(0.0).sqrt();
        for i in 0..m {
            y[i * dims + c] = s * vecs[c][i];
        }
    }
    Ok(y)
}

/// SMACOF for metric MDS from `y0`; returns the coordinates, the normalised stress and the rounds used.
pub fn smacof(v: &[f64], m: usize, dims: usize, y0: &[f64], max_iter: usize, tol: f64) -> (Vec<f64>, f64, usize) {
    smacof_until(v, m, dims, y0, max_iter, tol, None)
}

/// [`smacof`], ending with the current round once `cancel` is set (the caller checks).
fn smacof_until(v: &[f64], m: usize, dims: usize, y0: &[f64], max_iter: usize, tol: f64, cancel: Option<&AtomicBool>) -> (Vec<f64>, f64, usize) {
    let total: f64 = v.iter().map(|x| x * x).sum::<f64>().max(f64::MIN_POSITIVE);
    let stress = |y: &[f64]| -> f64 {
        let mut s = 0.0;
        for i in 0..m {
            for j in i + 1..m {
                let dd = dist(&y[i * dims..(i + 1) * dims], &y[j * dims..(j + 1) * dims]);
                s += 2.0 * (v[i * m + j] - dd) * (v[i * m + j] - dd);
            }
        }
        s / total
    };
    let mut y = y0.to_vec();
    let mut s = stress(&y);
    let mut rounds = 0;
    for it in 1..=max_iter {
        rounds = it;
        // Guttman transform: y_new = (1/m) B(y) y
        let mut ny = vec![0.0; m * dims];
        for i in 0..m {
            let mut diag = 0.0;
            for j in 0..m {
                if i == j {
                    continue;
                }
                let dd = dist(&y[i * dims..(i + 1) * dims], &y[j * dims..(j + 1) * dims]);
                let bij = if dd > 0.0 { -v[i * m + j] / dd } else { 0.0 };
                diag -= bij;
                for c in 0..dims {
                    ny[i * dims + c] += bij * y[j * dims + c];
                }
            }
            for c in 0..dims {
                ny[i * dims + c] = (ny[i * dims + c] + diag * y[i * dims + c]) / m as f64;
            }
        }
        let ns = stress(&ny);
        y = ny;
        let done = s - ns <= tol * s;
        s = ns;
        if done || crate::cancel::check(cancel).is_err() {
            break;
        }
    }
    (y, s, rounds)
}

/// Steps 3-5 on a dense row-stochastic `m x m` operator; `eigen` the eigenvalues for the entropy rule.
fn embed_operator(p: &[f64], m: usize, eigen: &dyn Fn() -> Result<Vec<f64>, String>, opt: &PhateOptions, cancel: Option<&AtomicBool>) -> Result<(Vec<f64>, usize, bool, Vec<f64>, f64, usize), String> {
    let (t, chosen, entropy) = match opt.t {
        Some(t) => (t, false, Vec::new()),
        None => {
            let h = von_neumann_entropy(&eigen()?, opt.t_max);
            (knee(&h), true, h)
        }
    };
    let pt = mat_pow(p, m, t, cancel);
    crate::cancel::check(cancel)?;
    let v = potential_distances(&pt, m);
    drop(pt);
    crate::cancel::check(cancel)?;
    let y0 = classical_mds(&v, m, opt.dims)?;
    crate::cancel::check(cancel)?;
    let (y, stress, rounds) = smacof_until(&v, m, opt.dims, &y0, opt.smacof_iter, opt.smacof_tol, cancel);
    crate::cancel::check(cancel)?;
    Ok((y, t, chosen, entropy, stress, rounds))
}

/// The PHATE map of `x` (`n x d`).
pub fn phate(x: &[f64], n: usize, d: usize, opt: &PhateOptions) -> Result<Phate, String> {
    phate_cancellable(x, n, d, opt, None)
}

/// [`phate`], stopping with [`crate::cancel::CANCELLED`] once `cancel` is set. The flag is looked at between the steps
/// and inside the long loops (eigenvalues, matrix powers, SMACOF rounds), not inside the neighbour search or k-means.
pub fn phate_cancellable(x: &[f64], n: usize, d: usize, opt: &PhateOptions, cancel: Option<&AtomicBool>) -> Result<Phate, String> {
    check(x, n, d, opt)?;
    if n > MAX_EVENTS {
        let rows = crate::rng::Rng::new(opt.seed ^ 0x5EED).choose_sorted(n, MAX_EVENTS);
        let sample: Vec<f64> = rows.iter().flat_map(|&i| x[i * d..(i + 1) * d].iter().copied()).collect();
        return Ok(Phate { rows, ..landmark_phate(&sample, MAX_EVENTS, d, opt, cancel)? });
    }
    if n <= opt.exact_max.max(opt.landmarks).min(MAX_DENSE) {
        let (kmat, distinct_points, zero_bandwidth_points) = dense_kernel(x, n, d, opt.k, opt.alpha)?;
        let p = diffusion_operator(&kmat, n);
        let (embedding, t, t_chosen, entropy, stress, smacof_iterations) = embed_operator(&p, n, &|| diffusion_eigenvalues(&kmat, n, cancel), opt, cancel)?;
        return Ok(Phate {
            embedding,
            rows: (0..n).collect(),
            dims: opt.dims,
            t,
            t_chosen,
            entropy,
            route: PhateRoute::Exact,
            stress,
            smacof_iterations,
            landmark_of: Vec::new(),
            distinct_points,
            zero_bandwidth_points,
        });
    }
    landmark_phate(x, n, d, opt, cancel)
}

/// Scores of the rows of the sparse row-stochastic `P` (rows given as `(column, kernel value)` lists over the distinct
/// positions, `deg` the weighted row sums, `root` the square root of every position's number of copies: a column that
/// stands for `w` equal columns weighs `sqrt(w)`) on its `c` leading principal directions (uncentred), by a randomised range finder: `Y = (P P')^2 P G` for a
/// Gaussian `n x (c + 10)` matrix `G`, orthonormalised, then the small SVD of `Q' P`. Returns `n x c`.
fn randomized_row_pca(rows: &[Vec<(usize, f64)>], deg: &[f64], root: &[f64], n: usize, c: usize, seed: u64) -> Vec<f64> {
    let l = (c + 10).min(n);
    let mut r = crate::rng::Rng::new(seed ^ 0x77);
    let mut gauss = || {
        let u = r.next_f64().max(1e-300);
        (-2.0 * u.ln()).sqrt() * (std::f64::consts::TAU * r.next_f64()).cos()
    };
    // P v and P' v for an n x l block (row-major n x l)
    let p_mul = |v: &[f64]| -> Vec<f64> {
        let mut out = vec![0.0; n * l];
        for i in 0..n {
            for &(j, w) in &rows[i] {
                let a = w * root[j] / deg[i];
                for q in 0..l {
                    out[i * l + q] += a * v[j * l + q];
                }
            }
        }
        out
    };
    let pt_mul = |v: &[f64]| -> Vec<f64> {
        let mut out = vec![0.0; n * l];
        for i in 0..n {
            for &(j, w) in &rows[i] {
                let a = w * root[j] / deg[i];
                for q in 0..l {
                    out[j * l + q] += a * v[i * l + q];
                }
            }
        }
        out
    };
    let orthonormalise = |y: &mut Vec<f64>| {
        for q in 0..l {
            for _ in 0..2 {
                for p in 0..q {
                    let dot: f64 = (0..n).map(|i| y[i * l + q] * y[i * l + p]).sum();
                    for i in 0..n {
                        y[i * l + q] -= dot * y[i * l + p];
                    }
                }
            }
            let norm = (0..n).map(|i| y[i * l + q] * y[i * l + q]).sum::<f64>().sqrt();
            for i in 0..n {
                y[i * l + q] = if norm > 0.0 { y[i * l + q] / norm } else { 0.0 };
            }
        }
    };
    let g: Vec<f64> = (0..n * l).map(|_| gauss()).collect();
    let mut y = p_mul(&g);
    orthonormalise(&mut y);
    for _ in 0..2 {
        y = pt_mul(&y);
        orthonormalise(&mut y);
        y = p_mul(&y);
        orthonormalise(&mut y);
    }
    // B = Q' P (l x n); B B' = Q' P P' Q (l x l); the row scores of P on its top directions are Q U S
    let z = pt_mul(&y); // P' Q, n x l : columns are rows of B
    let mut bbt = vec![0.0; l * l];
    for a in 0..l {
        for b in a..l {
            let s: f64 = (0..n).map(|i| z[i * l + a] * z[i * l + b]).sum();
            bbt[a * l + b] = s;
            bbt[b * l + a] = s;
        }
    }
    let (vals, vecs) = linalg::sym_eig(&bbt, l).expect("the main directions of the cells could not be found");
    let mut out = vec![0.0; n * c];
    for i in 0..n {
        for k in 0..c {
            let s = vals[k].max(0.0).sqrt();
            out[i * c + k] = s * (0..l).map(|q| y[i * l + q] * vecs[q * l + k]).sum::<f64>();
        }
    }
    out
}

/// The sparse kernel rows compressed onto `m` landmarks (Eqs. 10-12): the sparse rows of `P_NM`, the dense `P_MM` and
/// the summed degree of every landmark. `w` is the number of copies of every position.
///
/// `P_MN` is not formed: `P_MM(a, b) = sum_i w_i deg_i P_NM(i, a) P_NM(i, b) / D_a`, because the kernel is symmetric.
#[allow(clippy::type_complexity)]
fn compress(rows: &[Vec<(usize, f64)>], deg: &[f64], w: &[f64], lab: &[usize], m: usize) -> (Vec<Vec<(usize, f64)>>, Vec<f64>, Vec<f64>) {
    let mut cdeg = vec![0.0; m];
    let mut p_mm = vec![0.0; m * m];
    let mut p_nm = Vec::with_capacity(rows.len());
    for (i, row) in rows.iter().enumerate() {
        cdeg[lab[i]] += w[i] * deg[i];
        let mut to: Vec<(usize, f64)> = Vec::new();
        for &(j, v) in row {
            let p = v * w[j] / deg[i];
            match to.iter_mut().find(|e| e.0 == lab[j]) {
                Some(e) => e.1 += p,
                None => to.push((lab[j], p)),
            }
        }
        for &(a, pa) in &to {
            for &(b, pb) in &to {
                p_mm[a * m + b] += w[i] * deg[i] * pa * pb;
            }
        }
        p_nm.push(to);
    }
    for a in 0..m {
        for b in 0..m {
            p_mm[a * m + b] /= cdeg[a];
        }
    }
    (p_nm, p_mm, cdeg)
}

/// The landmark route (paper section "Scalability of PHATE"), on the distinct positions weighted by their copies.
fn landmark_phate(x: &[f64], n: usize, d: usize, opt: &PhateOptions, cancel: Option<&AtomicBool>) -> Result<Phate, String> {
    let diag = std::env::var("SF_PHATE_TIMING").is_ok();
    let clock = std::time::Instant::now();
    let lap = |what: &str| -> Result<(), String> {
        if diag {
            eprintln!("phate landmark route: {what} at {:.1} s", clock.elapsed().as_secs_f64());
        }
        crate::cancel::check(cancel)
    };
    lap("start")?;
    let pts = distinct(x, n, d)?;
    let nu = pts.count.len();
    let w: Vec<f64> = pts.count.iter().map(|&c| c as f64).collect();
    let m = opt.landmarks.min(MAX_DENSE).min(nu);
    let kk = (4 * opt.k).max(20).min(nu - 1);
    let nn = knn_graph(&pts.x, nu, d, kk)?;
    let (eps, zero_bandwidth_points) = bandwidths(&pts, d, opt.k, &nn, kk);
    lap("neighbours and bandwidths")?;
    // the kernel is negligible beyond the distance where both halves fall below the threshold:
    // exp(-(r/eps)^alpha) < threshold  <=>  r > eps (ln(1/threshold))^(1/alpha)
    let reach = (1.0 / opt.threshold.max(1e-300)).ln().powf(1.0 / opt.alpha);
    // sparse kernel rows: self, the kk neighbours, and symmetric entries
    let mut rows: Vec<Vec<(usize, f64)>> = (0..nu).map(|i| vec![(i, 1.0)]).collect();
    for i in 0..nu {
        for q in 0..kk {
            let j = nn[i * kk + q] as usize;
            let dij = dist(&pts.x[i * d..(i + 1) * d], &pts.x[j * d..(j + 1) * d]);
            if dij > reach * eps[i].max(eps[j]) {
                continue;
            }
            let v = kernel_value(dij, eps[i], eps[j], opt.alpha);
            if v >= opt.threshold {
                rows[i].push((j, v));
                rows[j].push((i, v));
            }
        }
    }
    drop(nn);
    for r in rows.iter_mut() {
        r.sort_by_key(|e| e.0);
        r.dedup_by_key(|e| e.0);
    }
    let deg: Vec<f64> = rows.iter().map(|r| r.iter().map(|e| e.1 * w[e.0]).sum()).collect();
    lap("sparse kernel")?;
    // landmarks: the leading principal components of the rows of P (the paper's PCA of the diffusion operator), by a
    // randomised range finder with two power iterations (Halko, Martinsson & Tropp, SIAM Review 53:217, 2011)
    let comps = 20.min(nu - 1);
    let root: Vec<f64> = w.iter().map(|c| c.sqrt()).collect();
    let feats = randomized_row_pca(&rows, &deg, &root, nu, comps, opt.seed);
    lap("principal components of P")?;
    // k-means into M clusters, fitted on a seeded subsample of at most 20 M positions, then every one goes to its
    // nearest centre (the full k-means on 100,000 events x 1000 centres took minutes for the same clusters)
    let fit_n = nu.min(20 * m);
    let fit_rows: Vec<usize> = if fit_n < nu { crate::rng::Rng::new(opt.seed ^ 0x1A2B).choose_sorted(nu, fit_n) } else { (0..nu).collect() };
    let sub: Vec<f64> = fit_rows.iter().flat_map(|&i| feats[i * comps..(i + 1) * comps].to_vec()).collect();
    let km = kmeans(&sub, fit_n, comps, m, 1, 100, opt.seed)?;
    lap("k-means")?;
    let labels = nearest_centre(&feats, nu, comps, &km.centers);
    drop(feats);
    lap("landmarks")?;
    let mut size = vec![0usize; m];
    for &l in &labels {
        size[l] += 1;
    }
    let used: Vec<usize> = (0..m).filter(|&c| size[c] > 0).collect();
    let mut remap = vec![usize::MAX; m];
    for (new, &c) in used.iter().enumerate() {
        remap[c] = new;
    }
    let ml = used.len();
    let lab: Vec<usize> = labels.iter().map(|&l| remap[l]).collect();
    let (p_nm, p_mm, cdeg) = compress(&rows, &deg, &w, &lab, ml);
    drop(rows);
    lap("compressed operator")?;
    let (yl, t, t_chosen, entropy, stress, smacof_iterations) = embed_operator(&p_mm, ml, &|| compressed_eigenvalues(&p_mm, &cdeg, ml, cancel), opt, cancel)?;
    lap("landmark embedding")?;
    let mut embedding = vec![0.0; n * opt.dims];
    for (i, &u) in pts.of.iter().enumerate() {
        for &(a, p) in &p_nm[u] {
            for c in 0..opt.dims {
                embedding[i * opt.dims + c] += p * yl[a * opt.dims + c];
            }
        }
    }
    Ok(Phate {
        embedding,
        rows: (0..n).collect(),
        dims: opt.dims,
        t,
        t_chosen,
        entropy,
        route: PhateRoute::Landmarks { landmarks: ml },
        stress,
        smacof_iterations,
        landmark_of: pts.of.iter().map(|&u| lab[u]).collect(),
        distinct_points: nu,
        zero_bandwidth_points,
    })
}

/// Each row's nearest centre (squared Euclidean distance; the lower index on a tie). `centers` is `c x d`.
fn nearest_centre(x: &[f64], n: usize, d: usize, centers: &[f64]) -> Vec<usize> {
    let far = |i: usize, m: usize| x[i * d..(i + 1) * d].iter().zip(&centers[m * d..(m + 1) * d]).map(|(a, b)| (a - b) * (a - b)).sum::<f64>();
    (0..n)
        .map(|i| (0..centers.len() / d.max(1)).fold((0, f64::INFINITY), |b, m| Some(far(i, m)).filter(|&v| v < b.1).map_or(b, |v| (m, v))).0)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    fn normal(r: &mut Rng) -> f64 {
        let u = r.next_f64().max(1e-300);
        (-2.0 * u.ln()).sqrt() * (std::f64::consts::TAU * r.next_f64()).cos()
    }

    /// The paper's artificial tree, scaled down: a trunk progressing in dimensions 0-3, then two branches from its end
    /// progressing in dimensions 4-7 and 8-11, each 'per' points linearly spaced to 10, 20 noise dimensions, Gaussian
    /// noise SD `noise`. Returns data and the branch (0 trunk, 1, 2) and position along it.
    fn tree(per: usize, noise: f64, seed: u64) -> (Vec<f64>, Vec<usize>, Vec<f64>, usize) {
        let mut r = Rng::new(seed);
        let d = 32;
        let (mut x, mut br, mut pos) = (Vec::new(), Vec::new(), Vec::new());
        for b in 0..3 {
            for s in 0..per {
                let f = 10.0 * s as f64 / (per - 1) as f64;
                let mut p = vec![0.0; d];
                for j in 0..4 {
                    p[j] = if b == 0 { f } else { 10.0 };
                }
                if b > 0 {
                    for j in 0..4 {
                        p[4 * b + j] = f;
                    }
                }
                for v in &mut p {
                    *v += noise * normal(&mut r);
                }
                x.extend(p);
                br.push(b);
                pos.push(f);
            }
        }
        (x, br, pos, d)
    }

    /// Fraction of points whose nearest embedded neighbour is on the same branch, and the rank correlation of position
    /// with the coordinate along each branch's main direction.
    fn branch_purity(y: &[f64], dims: usize, br: &[usize]) -> f64 {
        let n = br.len();
        let mut same = 0;
        for i in 0..n {
            let j = (0..n).filter(|&j| j != i).min_by(|&a, &b| dist(&y[i * dims..(i + 1) * dims], &y[a * dims..(a + 1) * dims]).total_cmp(&dist(&y[i * dims..(i + 1) * dims], &y[b * dims..(b + 1) * dims]))).unwrap();
            same += usize::from(br[i] == br[j]);
        }
        same as f64 / n as f64
    }

    fn mean_point(y: &[f64], dims: usize, rows: impl Iterator<Item = usize>) -> Vec<f64> {
        let mut s = vec![0.0; dims];
        let mut c = 0.0;
        for i in rows {
            for k in 0..dims {
                s[k] += y[i * dims + k];
            }
            c += 1.0;
        }
        s.iter().map(|v| v / c).collect()
    }

    #[test]
    fn a_branching_tree_keeps_its_branches() {
        let (x, br, pos, d) = tree(150, 0.5, 1);
        let n = br.len();
        let res = phate(&x, n, d, &PhateOptions::default()).unwrap();
        assert_eq!(res.route, PhateRoute::Exact);
        assert!(res.t_chosen && res.t >= 2 && res.t < 100, "t {}", res.t);
        let purity = branch_purity(&res.embedding, 2, &br);
        assert!(purity > 0.95, "nearest neighbours on the same branch: {purity}");
        // the two branch tips are far apart and both far from the trunk's start
        let (brr, posr) = (&br, &pos);
        let tip = |b: usize| mean_point(&res.embedding, 2, (0..n).filter(move |&i| brr[i] == b && posr[i] > 8.0));
        let root = mean_point(&res.embedding, 2, (0..n).filter(|&i| br[i] == 0 && pos[i] < 2.0));
        let fork = mean_point(&res.embedding, 2, (0..n).filter(|&i| br[i] == 0 && pos[i] > 8.0));
        let (t1, t2) = (tip(1), tip(2));
        let span = dist(&root, &fork);
        let start = |b: usize| mean_point(&res.embedding, 2, (0..n).filter(move |&i| brr[i] == b && posr[i] < 2.0));
        eprintln!("t {} stress {:.4}; root {root:.3?} fork {fork:.3?} tip1 {t1:.3?} tip2 {t2:.3?} start1 {:.3?} start2 {:.3?}", res.t, res.stress, start(1), start(2));
        assert!(dist(&t1, &t2) > 0.8 * span, "tips {:.3} apart, trunk {span:.3}", dist(&t1, &t2));
        // each branch begins where the trunk ends (not at its start)
        for b in 1..3 {
            let s = start(b);
            assert!(dist(&s, &fork) < 0.25 * span && dist(&s, &root) > 0.75 * span, "branch {b} starts at {s:.3?}, fork {fork:.3?}, root {root:.3?}");
        }
    }

    #[test]
    fn the_landmark_route_keeps_the_branches_too() {
        let (x, br, _, d) = tree(400, 0.5, 2);
        let n = br.len();
        let res = phate(&x, n, d, &PhateOptions { exact_max: 500, landmarks: 150, ..Default::default() }).unwrap();
        assert!(matches!(res.route, PhateRoute::Landmarks { landmarks } if landmarks > 100), "{:?}", res.route);
        let purity = branch_purity(&res.embedding, 2, &br);
        assert!(purity > 0.9, "nearest neighbours on the same branch: {purity}");
    }

    #[test]
    fn entropy_knee_and_mds_pieces() {
        // knee of a curve that falls then flattens: a line from (1, 10) to (5, 2), then flat to 20
        let y: Vec<f64> = (1..=20).map(|t| if t <= 5 { 10.0 - 2.0 * (t - 1) as f64 } else { 2.0 }).collect();
        assert_eq!(knee(&y), 5);
        // the entropy decreases with t for a stochastic operator's eigenvalues
        let h = von_neumann_entropy(&[1.0, 0.9, 0.5, 0.2], 10);
        assert!(h.windows(2).all(|w| w[1] <= w[0] + 1e-15));
        // classical MDS recovers a planar configuration exactly (up to rotation): distances preserved
        let pts = [0.0, 0.0, 3.0, 0.0, 0.0, 4.0, 3.0, 4.0, 1.0, 1.0];
        let m = 5;
        let v: Vec<f64> = (0..m * m).map(|q| dist(&pts[(q / m) * 2..(q / m) * 2 + 2], &pts[(q % m) * 2..(q % m) * 2 + 2])).collect();
        let y = classical_mds(&v, m, 2).unwrap();
        for i in 0..m {
            for j in 0..m {
                assert!((dist(&y[i * 2..i * 2 + 2], &y[j * 2..j * 2 + 2]) - v[i * m + j]).abs() < 1e-9);
            }
        }
        // SMACOF from there stays at zero stress; from a poor start it lowers the stress
        let (_, s, _) = smacof(&v, m, 2, &y, 50, 1e-9);
        assert!(s < 1e-15);
        let bad = [1.0, 1.0, 1.1, 0.9, 0.9, 1.2, 1.0, 1.3, 1.2, 1.0];
        let (_, s2, _) = smacof(&v, m, 2, &bad, 500, 1e-12);
        assert!(s2 < 1e-6, "{s2}");
    }

    #[test]
    fn eigenvalues_by_tridiagonal_qr_match_jacobi() {
        let mut r = Rng::new(11);
        for &m in &[1usize, 2, 3, 7, 40, 150] {
            let g: Vec<f64> = (0..m * m).map(|_| normal(&mut r)).collect();
            let a: Vec<f64> = (0..m * m).map(|q| g[q] + g[(q % m) * m + q / m]).collect();
            let want = linalg::sym_eig(&a, m).unwrap().0;
            let got = symmetric_eigenvalues(&a, m).unwrap();
            let scale = 1.0 + want.iter().fold(0.0f64, |s, v| s.max(v.abs()));
            for (x, y) in got.iter().zip(&want) {
                assert!((x - y).abs() < 1e-11 * scale, "m {m}: {x} vs {y}");
            }
        }
        // repeated eigenvalues (a block-diagonal matrix of identical blocks) and a diagonal matrix
        let mut blk = vec![0.0; 36];
        for b in 0..3 {
            blk[(2 * b) * 6 + 2 * b] = 2.0;
            blk[(2 * b + 1) * 6 + 2 * b + 1] = 2.0;
            blk[(2 * b) * 6 + 2 * b + 1] = 1.0;
            blk[(2 * b + 1) * 6 + 2 * b] = 1.0;
        }
        let ev = symmetric_eigenvalues(&blk, 6).unwrap();
        for (x, y) in ev.iter().zip([3.0, 3.0, 3.0, 1.0, 1.0, 1.0]) {
            assert!((x - y).abs() < 1e-12, "{ev:?}");
        }
    }

    #[test]
    fn the_landmark_entropy_uses_the_eigenvalues_of_the_operator_itself() {
        // the compressed operator is not symmetric; its eigenvalues are checked through what does not depend on any
        // symmetrisation: the largest is 1 (rows sum to 1), their sum is trace(P), the sum of squares trace(P P)
        let (x, br, _, d) = tree(100, 0.5, 5);
        let n = br.len();
        let kmat = kernel(&x, n, d, 5, 10.0).unwrap();
        let rows: Vec<Vec<(usize, f64)>> = (0..n).map(|i| (0..n).filter(|&j| kmat[i * n + j] >= 1e-4).map(|j| (j, kmat[i * n + j])).collect()).collect();
        let deg: Vec<f64> = rows.iter().map(|r| r.iter().map(|e| e.1).sum()).collect();
        // landmarks of very different sizes: 1, 2, 3, ... events
        let mut lab = Vec::new();
        while lab.len() < n {
            let c = lab.last().map_or(0, |l| l + 1);
            lab.extend(std::iter::repeat_n(c, (c + 1).min(n - lab.len())));
        }
        let m = lab[n - 1] + 1;
        let (_, p, cdeg) = compress(&rows, &deg, &vec![1.0; n], &lab, m);
        for a in 0..m {
            assert!((p[a * m..(a + 1) * m].iter().sum::<f64>() - 1.0).abs() < 1e-12);
        }
        let ev = compressed_eigenvalues(&p, &cdeg, m, None).unwrap();
        let trace: f64 = (0..m).map(|a| p[a * m + a]).sum();
        let trace2: f64 = (0..m * m).map(|q| p[q] * p[(q % m) * m + q / m]).sum();
        assert!((ev[0] - 1.0).abs() < 1e-10, "largest eigenvalue {}", ev[0]);
        assert!((ev.iter().sum::<f64>() - trace).abs() < 1e-10);
        assert!((ev.iter().map(|l| l * l).sum::<f64>() - trace2).abs() < 1e-10);
    }

    #[test]
    fn duplicates_are_mapped_together_and_reported() {
        // six and more identical events (k = 5): the k-NN distance is 0 there. Both routes must place them, together
        let (x, br, _, d) = tree(300, 0.5, 6);
        let mut y = x.clone();
        y.extend(x[..d].repeat(7)); // event 0 eight times in all
        y.extend(x[400 * d..401 * d].repeat(2)); // event 400 three times: still has a k-NN distance
        let n = br.len() + 9;
        let same = |p: &Phate, a: usize, b: usize| dist(&p.embedding[a * 2..a * 2 + 2], &p.embedding[b * 2..b * 2 + 2]);
        for o in [PhateOptions::default(), PhateOptions { exact_max: 500, landmarks: 150, ..Default::default() }] {
            let r = phate(&y, n, d, &o).unwrap();
            assert_eq!((r.distinct_points, r.zero_bandwidth_points), (br.len(), 8), "{:?}", r.route);
            assert!(r.embedding.iter().all(|v| v.is_finite()));
            assert!(same(&r, 0, 900) < 1e-6 && same(&r, 0, 906) < 1e-6 && same(&r, 400, 908) < 1e-6);
            let purity = branch_purity(&r.embedding[..br.len() * 2], 2, &br);
            assert!(purity > 0.9, "{:?}: {purity}", r.route);
        }
        // integer readings in two markers (most events are copies) and a pile of 2000 saturated events
        let mut r = Rng::new(9);
        let mut z: Vec<f64> = (0..4000).flat_map(|i| [(i as f64 / 100.0 + normal(&mut r)).round(), (10.0 + 2.0 * normal(&mut r)).round()]).collect();
        z.extend([60.0, 20.0].repeat(2000));
        let m = phate(&z, 6000, 2, &PhateOptions::default()).unwrap();
        assert!(m.embedding.iter().all(|v| v.is_finite()));
        assert!(m.zero_bandwidth_points >= 2000 && m.distinct_points < 1000, "{} {}", m.zero_bandwidth_points, m.distinct_points);
    }

    #[test]
    fn copies_change_nothing_but_the_weights_on_the_landmark_route() {
        // the weighted operator over distinct positions must equal the plain one over all events
        let (x, _, _, d) = tree(20, 0.5, 8);
        let mut y = x.clone();
        y.extend(x[3 * d..4 * d].repeat(2));
        let n = y.len() / d;
        let kmat = kernel(&y, n, d, 5, 10.0).unwrap();
        let full: Vec<Vec<(usize, f64)>> = (0..n).map(|i| (0..n).map(|j| (j, kmat[i * n + j])).collect()).collect();
        let deg: Vec<f64> = full.iter().map(|r| r.iter().map(|e| e.1).sum()).collect();
        let lab: Vec<usize> = (0..n).map(|i| if i < 60 { i / 6 } else { 0 }).collect();
        let (_, want, dw) = compress(&full, &deg, &vec![1.0; n], &lab, 10);
        let mut w = vec![1.0; 60];
        w[3] = 3.0;
        let part: Vec<Vec<(usize, f64)>> = full[..60].iter().map(|r| r[..60].to_vec()).collect();
        let (_, got, dg) = compress(&part, &deg[..60], &w, &lab[..60], 10);
        for (a, b) in got.iter().chain(&dg).zip(want.iter().chain(&dw)) {
            assert!((a - b).abs() < 1e-12 * (1.0 + b.abs()), "{a} vs {b}");
        }
    }

    #[test]
    fn dense_matrices_are_capped() {
        // asking for the exact route on 6001 points must not build a 6001 x 6001 matrix
        let mut r = Rng::new(3);
        let n = MAX_DENSE + 1;
        let x: Vec<f64> = (0..n * 3).map(|q| (q / 3) as f64 / 500.0 + 0.2 * normal(&mut r)).collect();
        let res = phate(&x, n, 3, &PhateOptions { exact_max: usize::MAX, landmarks: 100, ..Default::default() }).unwrap();
        assert!(matches!(res.route, PhateRoute::Landmarks { .. }));
        assert_eq!(res.rows.len(), n);
    }

    #[test]
    #[ignore = "about a minute"]
    fn above_the_event_limit_a_seeded_sample_is_mapped() {
        let mut r = Rng::new(3);
        let n = MAX_EVENTS + 1000;
        let x: Vec<f64> = (0..n * 3).map(|q| (q / 3) as f64 / 5000.0 + 0.2 * normal(&mut r)).collect();
        let res = phate(&x, n, 3, &PhateOptions { landmarks: 100, ..Default::default() }).unwrap();
        assert_eq!((res.rows.len(), res.embedding.len()), (MAX_EVENTS, MAX_EVENTS * 2));
        assert!(res.rows.windows(2).all(|p| p[0] < p[1]) && *res.rows.last().unwrap() < n);
    }

    #[test]
    fn it_stops_when_asked() {
        let (x, br, _, d) = tree(100, 0.5, 3);
        let flag = AtomicBool::new(true);
        for exact_max in [2000, 100] {
            let o = PhateOptions { exact_max, landmarks: 50, ..Default::default() };
            assert_eq!(phate_cancellable(&x, br.len(), d, &o, Some(&flag)).unwrap_err(), crate::cancel::CANCELLED);
        }
    }

    #[test]
    fn a_fixed_t_and_the_same_seed_give_the_same_map() {
        let (x, br, _, d) = tree(60, 0.5, 3);
        let n = br.len();
        let o = PhateOptions { t: Some(10), ..Default::default() };
        let a = phate(&x, n, d, &o).unwrap();
        assert!(!a.t_chosen && a.t == 10 && a.entropy.is_empty());
        assert_eq!(a, phate(&x, n, d, &o).unwrap());
    }

    #[test]
    fn bad_input_is_an_error_not_a_panic() {
        let o = PhateOptions::default();
        assert!(phate(&[1.0, 2.0], 2, 1, &o).is_err());
        assert!(phate(&[1.0; 9], 4, 2, &o).unwrap_err().contains("should hold"));
        assert!(phate(&[1.0, 2.0, f64::NAN, 4.0, 5.0, 6.0, 7.0], 7, 1, &o).unwrap_err().contains("point 3"));
        assert!(phate(&[1.0, 2.0, 3.0, 4.0], 4, 1, &o).unwrap_err().contains("k must be"));
        assert!(phate(&[1.0; 20], 20, 1, &PhateOptions { k: 3, ..o.clone() }).unwrap_err().contains("duplicates"));
        assert!(phate(&[1.0; 20], 20, 1, &PhateOptions { alpha: 0.0, ..o.clone() }).is_err());
        assert!(phate(&[1.0; 20], 20, 1, &PhateOptions { t: Some(0), ..o.clone() }).is_err());
        assert!(phate(&[1.0; 20], 20, 1, &PhateOptions { landmarks: 2, ..o }).is_err());
    }
}
