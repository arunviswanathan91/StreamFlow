//! Optimal transport: distances between distributions of events, and the maps between them.
//!
//! Clean-room implementation from the published mathematics (no code taken from POT, CytOpT, optimalFlow or any
//! other library). References per function; the general one is Peyré & Cuturi, "Computational Optimal Transport",
//! Foundations and Trends in Machine Learning 11 (2019) - cited below as PC19.
//!
//! Conventions shared by every function here:
//!
//! * Point clouds are row-major `&[f64]` with `d` values per point; weights are optional (uniform when `None`),
//!   must be finite and not negative, and are normalised to total mass 1 except in [`unbalanced_sinkhorn`], whose
//!   whole point is that mass is not conserved.
//! * Costs between point clouds are the **squared** Euclidean distance, so entropic values approach W2² as
//!   `eps -> 0` and are comparable with [`gaussian_w2_squared`].
//! * Entropic problems are regularised against the product of the marginals, `eps * KL(P | a ⊗ b)` (the convention
//!   of Feydy et al. 2019), and solved in the log domain so a small `eps` never underflows the Gibbs kernel.
//! * Every function returns `Err` with a plain-English message for empty input, non-finite values, mismatched
//!   lengths or a bad parameter; nothing here panics on user data.
//! * Randomness (sliced Wasserstein directions) comes from [`crate::rng::Rng`] with a caller-given seed.
//!
//! Memory: the entropic solvers hold the `n x m` cost matrix and its transpose (and the plan when it is returned),
//! so they are meant for clouds of up to a few thousand points; subsample larger populations first.

use crate::linalg::sym_eig;
use crate::rng::Rng;

// ---- input checks ----------------------------------------------------------------------------------------

fn check_finite(what: &str, v: &[f64]) -> Result<(), String> {
    if v.is_empty() {
        return Err(format!("{what} is empty"));
    }
    if let Some(i) = v.iter().position(|x| !x.is_finite()) {
        return Err(format!("{what} has a value that is not a finite number (position {i}: {})", v[i]));
    }
    Ok(())
}

/// Validated weights, not normalised. `None` means one unit of mass per value.
fn raw_weights(what: &str, w: Option<&[f64]>, n: usize) -> Result<Vec<f64>, String> {
    let Some(w) = w else { return Ok(vec![1.0; n]) };
    if w.len() != n {
        return Err(format!("{what} has {} weights for {n} values", w.len()));
    }
    let mut total = 0.0;
    for (i, &x) in w.iter().enumerate() {
        if !x.is_finite() || x < 0.0 {
            return Err(format!("{what}: weight {i} is {x}; weights must be finite and not negative"));
        }
        total += x;
    }
    if !(total > 0.0 && total.is_finite()) {
        return Err(format!("{what}: the weights add up to {total}; at least one must be positive"));
    }
    Ok(w.to_vec())
}

/// Validated weights normalised to total mass 1.
fn prob_weights(what: &str, w: Option<&[f64]>, n: usize) -> Result<Vec<f64>, String> {
    let mut w = raw_weights(what, w, n)?;
    let total: f64 = w.iter().sum();
    w.iter_mut().for_each(|x| *x /= total);
    Ok(w)
}

fn check_eps(eps: f64) -> Result<(), String> {
    if !(eps.is_finite() && eps > 0.0) {
        return Err(format!("the entropic regularisation eps must be a positive finite number, got {eps}"));
    }
    Ok(())
}

fn check_tol(tol: f64, max_iter: usize) -> Result<(), String> {
    if !(tol.is_finite() && tol >= 0.0) {
        return Err(format!("the tolerance must be a finite number of at least 0, got {tol}"));
    }
    if max_iter == 0 {
        return Err("max_iter must be at least 1".into());
    }
    Ok(())
}

fn check_p(p: f64) -> Result<(), String> {
    // below 1 the "distance" is not a metric and the quantile formula is no longer the optimal coupling's cost
    if !(p.is_finite() && p >= 1.0) {
        return Err(format!("the Wasserstein order p must be a finite number of at least 1, got {p}"));
    }
    Ok(())
}

/// Number of `d`-dimensional points in a row-major cloud, after checking it.
fn cloud_len(what: &str, pts: &[f64], d: usize) -> Result<usize, String> {
    if d == 0 {
        return Err("the dimension d must be at least 1".into());
    }
    check_finite(what, pts)?;
    if pts.len() % d != 0 {
        return Err(format!("{what} has {} values, which is not a whole number of {d}-dimensional points", pts.len()));
    }
    Ok(pts.len() / d)
}

fn check_cost(cost: &[f64], n: usize, m: usize) -> Result<(), String> {
    if cost.len() != n * m {
        return Err(format!("the cost matrix has {} entries, but {n} x {m} = {} are needed (row-major)", cost.len(), n * m));
    }
    check_finite("the cost matrix", cost)
}

#[inline]
fn pow_abs(x: f64, p: f64) -> f64 {
    let x = x.abs();
    if p == 1.0 {
        x
    } else if p == 2.0 {
        x * x
    } else {
        x.powf(p)
    }
}

// ---- 1-D exact distances ---------------------------------------------------------------------------------

/// Sorted values with cumulative weights normalised so the last is exactly 1 (a step CDF / quantile function).
/// Takes the raw (unnormalised) weights and divides once at the end: for unit weights the levels are then the
/// correctly rounded `k/n`, so a quantile level that falls exactly on a step (e.g. 0.05 with 20 values) resolves to
/// the lower value as the left-continuous inverse requires, instead of depending on accumulated `1/n` rounding.
fn sorted_cum(vals: &[f64], w: &[f64]) -> (Vec<f64>, Vec<f64>) {
    let mut idx: Vec<usize> = (0..vals.len()).collect();
    idx.sort_by(|&i, &j| vals[i].total_cmp(&vals[j]));
    let xs: Vec<f64> = idx.iter().map(|&i| vals[i]).collect();
    let mut acc = 0.0;
    let mut cw: Vec<f64> = idx.iter().map(|&i| {
        acc += w[i];
        acc
    }).collect();
    let last = acc;
    cw.iter_mut().for_each(|c| *c /= last);
    // pinned so both quantile walks end together whatever the rounding of the running sums
    *cw.last_mut().unwrap() = 1.0;
    (xs, cw)
}

/// `W_p^p` between two step quantile functions: integrate `|F^-1(t) - G^-1(t)|^p` over `t` in [0, 1], exactly, on the
/// union of both functions' breakpoints.
fn wp_pow_sorted(us: &[f64], cu: &[f64], vs: &[f64], cv: &[f64], p: f64) -> f64 {
    let (mut i, mut j, mut t, mut s) = (0usize, 0usize, 0.0f64, 0.0f64);
    while i < us.len() && j < vs.len() {
        let next = cu[i].min(cv[j]);
        s += (next - t) * pow_abs(us[i] - vs[j], p);
        t = next;
        if cu[i] <= next {
            i += 1;
        }
        if cv[j] <= next {
            j += 1;
        }
    }
    s
}

/// Exact p-Wasserstein distance between two weighted 1-D samples, `W_p = (∫_0^1 |F^-1(t) - G^-1(t)|^p dt)^(1/p)`.
///
/// In one dimension the monotone (quantile) coupling is optimal for every convex cost (PC19 Remark 2.30; Villani,
/// "Topics in Optimal Transportation" 2003, Thm 2.18), so this is the exact optimum, not an approximation. For
/// `p = 1` it equals `∫|F(x) - G(x)| dx` and agrees with `scipy.stats.wasserstein_distance`. Weights are
/// normalised to mass 1. `p` must be at least 1.
pub fn wasserstein_1d(u: &[f64], uw: Option<&[f64]>, v: &[f64], vw: Option<&[f64]>, p: f64) -> Result<f64, String> {
    check_p(p)?;
    check_finite("the first sample", u)?;
    check_finite("the second sample", v)?;
    let (wu, wv) = (raw_weights("the first sample", uw, u.len())?, raw_weights("the second sample", vw, v.len())?);
    let (us, cu) = sorted_cum(u, &wu);
    let (vs, cv) = sorted_cum(v, &wv);
    Ok(wp_pow_sorted(&us, &cu, &vs, &cv, p).powf(1.0 / p))
}

/// Energy distance between two weighted 1-D samples (Székely & Rizzo, "Energy statistics", J. Stat. Planning and
/// Inference 143, 2013): `sqrt(2 E|X-Y| - E|X-X'| - E|Y-Y'|)`, computed as `sqrt(2) * ||F - G||_L2` on the merged
/// sorted values, as `scipy.stats.energy_distance` does.
pub fn energy_distance_1d(u: &[f64], uw: Option<&[f64]>, v: &[f64], vw: Option<&[f64]>) -> Result<f64, String> {
    check_finite("the first sample", u)?;
    check_finite("the second sample", v)?;
    let (wu, wv) = (raw_weights("the first sample", uw, u.len())?, raw_weights("the second sample", vw, v.len())?);
    let (us, cu) = sorted_cum(u, &wu);
    let (vs, cv) = sorted_cum(v, &wv);
    let mut all: Vec<f64> = us.iter().chain(&vs).copied().collect();
    all.sort_by(|a, b| a.total_cmp(b));
    let (mut i, mut j, mut fu, mut fv, mut s) = (0usize, 0usize, 0.0f64, 0.0f64, 0.0f64);
    for k in 0..all.len() - 1 {
        let z = all[k];
        while i < us.len() && us[i] <= z {
            fu = cu[i];
            i += 1;
        }
        while j < vs.len() && vs[j] <= z {
            fv = cv[j];
            j += 1;
        }
        s += (all[k + 1] - z) * (fu - fv) * (fu - fv);
    }
    Ok((2.0 * s).sqrt())
}

// ---- log-domain kernels ----------------------------------------------------------------------------------

fn threads_for(work: usize, rows: usize) -> usize {
    // below ~65k kernel entries a thread costs more to start than it saves
    if work < 1 << 16 {
        return 1;
    }
    std::thread::available_parallelism().map_or(1, |t| t.get()).min(16).min(rows).max(1)
}

/// `out[i] = -eps * log Σ_j exp(logw[j] + (pot[j] - cost[i, j]) / eps)`: the soft-min (c-transform) at the heart of
/// log-domain Sinkhorn (PC19 §4.4, Remark 4.23). Shifted by the row maximum, so it never overflows or underflows.
fn softmin(cost: &[f64], rows: usize, cols: usize, pot: &[f64], logw: &[f64], eps: f64, out: &mut [f64]) {
    let inv = 1.0 / eps;
    let h: Vec<f64> = pot.iter().zip(logw).map(|(p, l)| l + p * inv).collect();
    let row = |i: usize| -> f64 {
        let c = &cost[i * cols..(i + 1) * cols];
        let mut mx = f64::NEG_INFINITY;
        for (cj, hj) in c.iter().zip(&h) {
            let t = hj - cj * inv;
            if t > mx {
                mx = t;
            }
        }
        if mx == f64::NEG_INFINITY {
            return f64::INFINITY;
        }
        let s: f64 = c.iter().zip(&h).map(|(cj, hj)| (hj - cj * inv - mx).exp()).sum();
        -eps * (mx + s.ln())
    };
    let threads = threads_for(rows * cols, rows);
    if threads <= 1 {
        out.iter_mut().enumerate().for_each(|(i, o)| *o = row(i));
        return;
    }
    let chunk = rows.div_ceil(threads);
    std::thread::scope(|s| {
        for (ci, oc) in out.chunks_mut(chunk).enumerate() {
            let row = &row;
            s.spawn(move || oc.iter_mut().enumerate().for_each(|(k, o)| *o = row(ci * chunk + k)));
        }
    });
}

fn transpose(c: &[f64], n: usize, m: usize) -> Vec<f64> {
    let mut t = vec![0.0; n * m];
    for i in 0..n {
        for j in 0..m {
            t[j * n + i] = c[i * m + j];
        }
    }
    t
}

fn ln_all(w: &[f64]) -> Vec<f64> {
    w.iter().map(|&x| if x > 0.0 { x.ln() } else { f64::NEG_INFINITY }).collect()
}

/// Squared Euclidean cost matrix `C[i, j] = ||x_i - y_j||²` (row-major, `n x m`) between two `d`-dimensional clouds.
pub fn sq_euclidean_cost(x: &[f64], y: &[f64], d: usize) -> Result<Vec<f64>, String> {
    let n = cloud_len("the first point cloud", x, d)?;
    let m = cloud_len("the second point cloud", y, d)?;
    let mut c = vec![0.0; n * m];
    for i in 0..n {
        let xi = &x[i * d..(i + 1) * d];
        for j in 0..m {
            c[i * m + j] = xi.iter().zip(&y[j * d..(j + 1) * d]).map(|(a, b)| (a - b) * (a - b)).sum();
        }
    }
    Ok(c)
}

// ---- balanced entropic OT --------------------------------------------------------------------------------

/// Result of [`sinkhorn`]. The plan is `P[i, j] = a_i b_j exp((f_i + g_j - C[i, j]) / eps)`; its column sums equal
/// `b` (to rounding) and `marginal_error` measures how far its row sums are from `a`.
#[derive(Debug, Clone)]
pub struct SinkhornResult {
    /// Transport plan, row-major `n x m`, total mass 1.
    pub plan: Vec<f64>,
    /// Transport cost of the plan, `<P, C>`.
    pub cost: f64,
    /// Entropic objective `<P, C> + eps * KL(P | a ⊗ b)` (the `OT_eps` used by [`sinkhorn_divergence`]).
    pub objective: f64,
    /// Dual potential on the rows (source).
    pub dual_f: Vec<f64>,
    /// Dual potential on the columns (target).
    pub dual_g: Vec<f64>,
    pub iterations: usize,
    /// Whether the row marginal error fell to `tol` within `max_iter` iterations.
    pub converged: bool,
    /// `Σ_i |(P 1)_i - a_i| + Σ_j |(Pᵀ 1)_j - b_j|`.
    pub marginal_error: f64,
}

struct Potentials {
    f: Vec<f64>,
    g: Vec<f64>,
    iterations: usize,
    converged: bool,
}

/// Alternating soft-min updates until the row marginal is within `tol` (L1). On return `g` is always the exact
/// update for `f`, so the plan's column marginal is exact.
fn balanced_potentials(a: &[f64], b: &[f64], cost: &[f64], ct: &[f64], eps: f64, max_iter: usize, tol: f64) -> Potentials {
    let (n, m) = (a.len(), b.len());
    let (la, lb) = (ln_all(a), ln_all(b));
    let mut g = vec![0.0; m];
    let mut f = vec![0.0; n];
    let mut fnew = vec![0.0; n];
    softmin(cost, n, m, &g, &lb, eps, &mut f);
    let (mut iterations, mut converged) = (0, false);
    while iterations < max_iter {
        iterations += 1;
        softmin(ct, m, n, &f, &la, eps, &mut g);
        softmin(cost, n, m, &g, &lb, eps, &mut fnew);
        // row sum i of the current plan is a_i exp((f_i - fnew_i) / eps), so this is the L1 row error for free
        let err: f64 = (0..n).filter(|&i| a[i] > 0.0).map(|i| a[i] * ((f[i] - fnew[i]) / eps).exp_m1().abs()).sum();
        if err <= tol {
            converged = true;
            break;
        }
        std::mem::swap(&mut f, &mut fnew);
    }
    if !converged {
        softmin(ct, m, n, &f, &la, eps, &mut g);
    }
    Potentials { f, g, iterations, converged }
}

fn plan_from(a: &[f64], b: &[f64], cost: &[f64], f: &[f64], g: &[f64], eps: f64) -> Vec<f64> {
    let (n, m) = (a.len(), b.len());
    let mut p = vec![0.0; n * m];
    for i in 0..n {
        if a[i] <= 0.0 {
            continue;
        }
        for j in 0..m {
            if b[j] > 0.0 {
                p[i * m + j] = a[i] * b[j] * ((f[i] + g[j] - cost[i * m + j]) / eps).exp();
            }
        }
    }
    p
}

fn row_col_sums(p: &[f64], n: usize, m: usize) -> (Vec<f64>, Vec<f64>) {
    let mut r = vec![0.0; n];
    let mut c = vec![0.0; m];
    for i in 0..n {
        for j in 0..m {
            r[i] += p[i * m + j];
            c[j] += p[i * m + j];
        }
    }
    (r, c)
}

/// Entropic optimal transport between histograms `a` (n) and `b` (m) for the cost `C` (`n x m`, row-major), by
/// log-domain stabilised Sinkhorn iterations.
///
/// Solves `min_P <P, C> + eps * KL(P | a ⊗ b)` over couplings of `a` and `b` (Cuturi, "Sinkhorn distances", NeurIPS
/// 2013; log-domain form PC19 §4.4). Weights are normalised to mass 1; zero weights are allowed. Iterates until the
/// L1 row marginal error is at most `tol` or `max_iter` alternating updates have run; `converged` says which.
/// As `eps -> 0` the cost tends to the exact OT cost, with `<P_eps, C> - OT_0 <= eps * ln(n m)` (PC19 Prop. 4.1);
/// smaller `eps` needs more iterations (roughly in proportion to `max C / eps`). The alternating updates also crawl
/// when the two sides nearly coincide and contain isolated points (the extreme case is `OT_eps(a, a)`, which
/// [`sinkhorn_divergence`] therefore solves with a symmetric update instead); `converged = false` reports it.
pub fn sinkhorn(a: &[f64], b: &[f64], cost: &[f64], eps: f64, max_iter: usize, tol: f64) -> Result<SinkhornResult, String> {
    check_eps(eps)?;
    check_tol(tol, max_iter)?;
    if a.is_empty() || b.is_empty() {
        return Err("both histograms need at least one entry".into());
    }
    let (a, b) = (prob_weights("the source histogram a", Some(a), a.len())?, prob_weights("the target histogram b", Some(b), b.len())?);
    let (n, m) = (a.len(), b.len());
    check_cost(cost, n, m)?;
    let ct = transpose(cost, n, m);
    let pot = balanced_potentials(&a, &b, cost, &ct, eps, max_iter, tol);
    let plan = plan_from(&a, &b, cost, &pot.f, &pot.g, eps);
    let (r, c) = row_col_sums(&plan, n, m);
    let mass: f64 = r.iter().sum();
    let cost_val: f64 = plan.iter().zip(cost).map(|(p, c)| p * c).sum();
    // eps KL(P | a⊗b) = Σ P (f_i + g_j - C_ij) - eps (mass - 1), because log(P / ab) = (f + g - C) / eps on the support
    let fr: f64 = pot.f.iter().zip(&r).filter(|&(_, &ri)| ri > 0.0).map(|(f, ri)| f * ri).sum();
    let gc: f64 = pot.g.iter().zip(&c).filter(|&(_, &cj)| cj > 0.0).map(|(g, cj)| g * cj).sum();
    let objective = fr + gc - eps * (mass - 1.0);
    let marginal_error = r.iter().zip(&a).map(|(x, y)| (x - y).abs()).sum::<f64>() + c.iter().zip(&b).map(|(x, y)| (x - y).abs()).sum::<f64>();
    Ok(SinkhornResult { plan, cost: cost_val, objective, dual_f: pot.f, dual_g: pot.g, iterations: pot.iterations, converged: pot.converged, marginal_error })
}

/// `OT_eps(a, a)` for a symmetric cost, by the averaged fixed point `f <- ½ (f + T_a f)` (Knight, "The Sinkhorn-Knopp
/// algorithm: convergence and applications", SIAM J. Matrix Anal. Appl. 30, 2008; Feydy et al. 2019 §3). The plain
/// alternating updates crawl on this problem whenever a few points sit far from the rest: each near-isolated group
/// leaves an almost-free `f + c, g - c` mode that decays very slowly. Returns `(objective, converged, iterations)`.
fn symmetric_ot(a: &[f64], cost: &[f64], eps: f64, max_iter: usize, tol: f64) -> (f64, bool, usize) {
    let n = a.len();
    let la = ln_all(a);
    let mut f = vec![0.0; n];
    let mut t = vec![0.0; n];
    softmin(cost, n, n, &f, &la, eps, &mut t);
    let (mut iterations, mut converged) = (0, false);
    while iterations < max_iter {
        // row sum i of the plan built from (f, f) is a_i exp((f_i - t_i) / eps), as in `balanced_potentials`
        let err: f64 = (0..n).filter(|&i| a[i] > 0.0).map(|i| a[i] * ((f[i] - t[i]) / eps).exp_m1().abs()).sum();
        if err <= tol {
            converged = true;
            break;
        }
        iterations += 1;
        f.iter_mut().zip(&t).for_each(|(fi, ti)| *fi = 0.5 * (*fi + ti));
        softmin(cost, n, n, &f, &la, eps, &mut t);
    }
    // objective = Σ P_ij (f_i + f_j) - eps (mass - 1) = 2 Σ_i f_i r_i - eps (mass - 1), the plan being symmetric
    let (mut fr, mut mass) = (0.0, 0.0);
    for i in 0..n {
        if a[i] <= 0.0 {
            continue;
        }
        let ri: f64 = (0..n).filter(|&j| a[j] > 0.0).map(|j| a[i] * a[j] * ((f[i] + f[j] - cost[i * n + j]) / eps).exp()).sum();
        fr += f[i] * ri;
        mass += ri;
    }
    (2.0 * fr - eps * (mass - 1.0), converged, iterations)
}

/// Result of [`sinkhorn_divergence`].
#[derive(Debug, Clone)]
pub struct DivergenceResult {
    /// `S_eps = OT_eps(x, y) - (OT_eps(x, x) + OT_eps(y, y)) / 2`.
    pub divergence: f64,
    pub ot_xy: f64,
    pub ot_xx: f64,
    pub ot_yy: f64,
    /// True only if all three Sinkhorn problems converged.
    pub converged: bool,
}

/// Debiased Sinkhorn divergence between two weighted `d`-dimensional point clouds under the squared Euclidean cost.
///
/// `S_eps(α, β) = OT_eps(α, β) - ½ OT_eps(α, α) - ½ OT_eps(β, β)` with `OT_eps` the entropic objective of
/// [`sinkhorn`] (Genevay, Peyré & Cuturi, "Learning generative models with Sinkhorn divergences", AISTATS 2018;
/// Feydy et al., "Interpolating between optimal transport and MMD using Sinkhorn divergences", AISTATS 2019). The
/// bias of `OT_eps` cancels: `S_eps(α, α) = 0`, `S_eps >= 0`, and `S_eps -> W2²` as `eps -> 0`. A pure translation by
/// `t` gives exactly `|t|²` at every `eps`. The two symmetric terms use the averaged symmetric Sinkhorn update
/// (Feydy et al. 2019 §3), which converges far faster on them than the alternating one.
pub fn sinkhorn_divergence(x: &[f64], xw: Option<&[f64]>, y: &[f64], yw: Option<&[f64]>, d: usize, eps: f64, max_iter: usize, tol: f64) -> Result<DivergenceResult, String> {
    check_eps(eps)?;
    check_tol(tol, max_iter)?;
    let n = cloud_len("the first point cloud", x, d)?;
    let m = cloud_len("the second point cloud", y, d)?;
    let (a, b) = (prob_weights("the first point cloud", xw, n)?, prob_weights("the second point cloud", yw, m)?);
    let xy = sinkhorn(&a, &b, &sq_euclidean_cost(x, y, d)?, eps, max_iter, tol)?;
    let (xx, cx, _) = symmetric_ot(&a, &sq_euclidean_cost(x, x, d)?, eps, max_iter, tol);
    let (yy, cy, _) = symmetric_ot(&b, &sq_euclidean_cost(y, y, d)?, eps, max_iter, tol);
    Ok(DivergenceResult { divergence: xy.objective - 0.5 * (xx + yy), ot_xy: xy.objective, ot_xx: xx, ot_yy: yy, converged: xy.converged && cx && cy })
}

// ---- unbalanced entropic OT ------------------------------------------------------------------------------

/// Result of [`unbalanced_sinkhorn`]. The plan is `P[i, j] = a_i b_j exp((f_i + g_j - C[i, j]) / eps)`.
#[derive(Debug, Clone)]
pub struct UnbalancedResult {
    /// Transport plan, row-major `n x m`; its marginals only approximate `a` and `b`.
    pub plan: Vec<f64>,
    /// `<P, C>`.
    pub cost: f64,
    /// `<P, C> + eps KL(P | a ⊗ b) + rho KL(P 1 | a) + rho KL(Pᵀ 1 | b)` (generalised KL, `p log(p/q) - p + q`).
    pub objective: f64,
    pub dual_f: Vec<f64>,
    pub dual_g: Vec<f64>,
    /// Total mass of the plan (between 0 and the smaller of the two input masses, roughly).
    pub transported_mass: f64,
    pub iterations: usize,
    /// Whether the largest change of either potential fell to `tol` within `max_iter` iterations.
    pub converged: bool,
}

fn gen_kl(p: &[f64], q: &[f64]) -> f64 {
    p.iter().zip(q).map(|(&pi, &qi)| if pi > 0.0 { pi * (pi / qi).ln() - pi + qi } else { qi }).sum()
}

/// Unbalanced entropic optimal transport: the marginal constraints are replaced by KL penalties of strength `rho`.
///
/// Solves `min_P <P, C> + eps KL(P | a ⊗ b) + rho KL(P 1 | a) + rho KL(Pᵀ 1 | b)` with the scaling algorithm of
/// Chizat, Peyré, Schmitzer & Vialard, "Scaling algorithms for unbalanced optimal transport problems", Math. Comp.
/// 87 (2018), in log domain: each soft-min update is damped by `tau = rho / (rho + eps)` (the proximal step of the
/// KL penalty). `rho = f64::INFINITY` is the balanced problem. Masses are **not** normalised: two populations of
/// different size are compared as they are, and mass that would be expensive to move is created or destroyed
/// instead. Stops when neither potential moves by more than `tol` (in cost units) in an iteration.
pub fn unbalanced_sinkhorn(a: &[f64], b: &[f64], cost: &[f64], eps: f64, rho: f64, max_iter: usize, tol: f64) -> Result<UnbalancedResult, String> {
    check_eps(eps)?;
    check_tol(tol, max_iter)?;
    if rho.is_nan() || rho <= 0.0 {
        return Err(format!("the marginal penalty rho must be positive (or infinite for balanced transport), got {rho}"));
    }
    if a.is_empty() || b.is_empty() {
        return Err("both histograms need at least one entry".into());
    }
    let (a, b) = (raw_weights("the source histogram a", Some(a), a.len())?, raw_weights("the target histogram b", Some(b), b.len())?);
    let (n, m) = (a.len(), b.len());
    check_cost(cost, n, m)?;
    let ct = transpose(cost, n, m);
    let (la, lb) = (ln_all(&a), ln_all(&b));
    let tau = if rho.is_infinite() { 1.0 } else { rho / (rho + eps) };
    let (mut f, mut g) = (vec![0.0; n], vec![0.0; m]);
    let (mut fnew, mut gnew) = (vec![0.0; n], vec![0.0; m]);
    let (mut iterations, mut converged) = (0, false);
    while iterations < max_iter {
        iterations += 1;
        softmin(cost, n, m, &g, &lb, eps, &mut fnew);
        fnew.iter_mut().for_each(|v| *v *= tau);
        softmin(&ct, m, n, &fnew, &la, eps, &mut gnew);
        gnew.iter_mut().for_each(|v| *v *= tau);
        let delta = f.iter().zip(&fnew).chain(g.iter().zip(&gnew)).map(|(x, y)| (x - y).abs()).fold(0.0f64, f64::max);
        std::mem::swap(&mut f, &mut fnew);
        std::mem::swap(&mut g, &mut gnew);
        if delta <= tol {
            converged = true;
            break;
        }
    }
    let plan = plan_from(&a, &b, cost, &f, &g, eps);
    let (r, c) = row_col_sums(&plan, n, m);
    let mass: f64 = r.iter().sum();
    let (ma, mb) = (a.iter().sum::<f64>(), b.iter().sum::<f64>());
    let cost_val: f64 = plan.iter().zip(cost).map(|(p, c)| p * c).sum();
    let mut ent = 0.0;
    for i in 0..n {
        for j in 0..m {
            let p = plan[i * m + j];
            if p > 0.0 {
                ent += p * (f[i] + g[j] - cost[i * m + j]);
            }
        }
    }
    let mut objective = cost_val + ent - eps * mass + eps * ma * mb;
    if rho.is_finite() {
        objective += rho * (gen_kl(&r, &a) + gen_kl(&c, &b));
    }
    Ok(UnbalancedResult { plan, cost: cost_val, objective, dual_f: f, dual_g: g, transported_mass: mass, iterations, converged })
}

// ---- sliced Wasserstein ----------------------------------------------------------------------------------

/// `count` random unit directions in `d` dimensions (row-major), uniform on the sphere: normalised Gaussian
/// vectors (Box-Muller) from the seeded generator, so the same seed always gives the same directions.
pub fn random_directions(d: usize, count: usize, seed: u64) -> Vec<f64> {
    let mut rng = Rng::new(seed);
    let mut out = Vec::with_capacity(d * count);
    while out.len() < d * count {
        let v: Vec<f64> = (0..d).map(|_| {
            let (u1, u2) = (1.0 - rng.next_f64(), rng.next_f64());
            (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos()
        }).collect();
        let norm = v.iter().map(|x| x * x).sum::<f64>().sqrt();
        if norm > 1e-12 {
            out.extend(v.iter().map(|x| x / norm));
        }
    }
    out
}

/// Sliced p-Wasserstein distance along the given directions (row-major, `d` values each; normalised here):
/// `SW_p = (mean_θ W_p^p(θ·X, θ·Y))^(1/p)`, each 1-D term exact as in [`wasserstein_1d`].
///
/// Rabin, Peyré, Delon & Bernot, "Wasserstein barycenter and its application to texture mixing", SSVM 2011;
/// Bonneel, Rabin, Peyré & Pfister, "Sliced and Radon Wasserstein barycenters of measures", JMIV 51 (2015).
pub fn sliced_wasserstein_directions(x: &[f64], xw: Option<&[f64]>, y: &[f64], yw: Option<&[f64]>, d: usize, dirs: &[f64], p: f64) -> Result<f64, String> {
    check_p(p)?;
    let n = cloud_len("the first point cloud", x, d)?;
    let m = cloud_len("the second point cloud", y, d)?;
    let (a, b) = (raw_weights("the first point cloud", xw, n)?, raw_weights("the second point cloud", yw, m)?);
    let k = cloud_len("the directions", dirs, d)?;
    let mut units = dirs.to_vec();
    for (i, u) in units.chunks_mut(d).enumerate() {
        let norm = u.iter().map(|v| v * v).sum::<f64>().sqrt();
        if norm <= 0.0 {
            return Err(format!("direction {i} is the zero vector"));
        }
        u.iter_mut().for_each(|v| *v /= norm);
    }
    let one = |t: &[f64]| -> f64 {
        let px: Vec<f64> = x.chunks(d).map(|r| r.iter().zip(t).map(|(a, b)| a * b).sum()).collect();
        let py: Vec<f64> = y.chunks(d).map(|r| r.iter().zip(t).map(|(a, b)| a * b).sum()).collect();
        let (us, cu) = sorted_cum(&px, &a);
        let (vs, cv) = sorted_cum(&py, &b);
        wp_pow_sorted(&us, &cu, &vs, &cv, p)
    };
    let threads = threads_for(k * (n + m) * 8, k);
    let mut terms = vec![0.0; k];
    if threads <= 1 {
        terms.iter_mut().enumerate().for_each(|(i, o)| *o = one(&units[i * d..(i + 1) * d]));
    } else {
        let chunk = k.div_ceil(threads);
        std::thread::scope(|s| {
            for (ci, oc) in terms.chunks_mut(chunk).enumerate() {
                let (one, units) = (&one, &units);
                s.spawn(move || oc.iter_mut().enumerate().for_each(|(q, o)| {
                    let i = ci * chunk + q;
                    *o = one(&units[i * d..(i + 1) * d]);
                }));
            }
        });
    }
    // summed in direction order whatever the thread split, so the result is bit-for-bit reproducible
    Ok((terms.iter().sum::<f64>() / k as f64).powf(1.0 / p))
}

/// Sliced p-Wasserstein distance over `n_proj` seeded random directions (see [`sliced_wasserstein_directions`] and
/// [`random_directions`]). The Monte-Carlo error shrinks like `1/sqrt(n_proj)`; a few hundred directions are usually
/// enough to rank samples.
pub fn sliced_wasserstein(x: &[f64], xw: Option<&[f64]>, y: &[f64], yw: Option<&[f64]>, d: usize, n_proj: usize, p: f64, seed: u64) -> Result<f64, String> {
    if n_proj == 0 {
        return Err("at least one projection is needed".into());
    }
    if d == 0 {
        return Err("the dimension d must be at least 1".into());
    }
    sliced_wasserstein_directions(x, xw, y, yw, d, &random_directions(d, n_proj, seed), p)
}

// ---- Gaussians -------------------------------------------------------------------------------------------

fn check_cov(what: &str, s: &[f64], d: usize) -> Result<(Vec<f64>, Vec<f64>), String> {
    if s.len() != d * d {
        return Err(format!("{what} has {} entries, but a {d} x {d} matrix needs {}", s.len(), d * d));
    }
    check_finite(what, s)?;
    let scale = s.iter().fold(0.0f64, |m, v| m.max(v.abs()));
    for i in 0..d {
        for j in i + 1..d {
            if (s[i * d + j] - s[j * d + i]).abs() > 1e-9 * scale.max(1e-300) {
                return Err(format!("{what} is not symmetric (entries ({i},{j}) and ({j},{i}) differ)"));
            }
        }
    }
    let (vals, vecs) = sym_eig(s, d).map_err(|e| format!("{what}: {e}"))?;
    let worst = vals.iter().fold(f64::INFINITY, |m, &v| m.min(v));
    if worst < -1e-10 * scale.max(1e-300) {
        return Err(format!("{what} is not positive semi-definite (eigenvalue {worst:e}); it cannot be a covariance"));
    }
    Ok((vals, vecs))
}

/// Squared 2-Wasserstein distance between Gaussians `N(m1, S1)` and `N(m2, S2)` in closed form:
/// `||m1 - m2||² + tr(S1 + S2 - 2 (S2^½ S1 S2^½)^½)`.
///
/// Dowson & Landau, J. Multivariate Anal. 12 (1982); Olkin & Pukelsheim, Linear Algebra Appl. 48 (1982); Givens &
/// Shortt, Michigan Math. J. 31 (1984); PC19 Remark 2.31. Covariances are `d x d` row-major, symmetric and positive
/// semi-definite (eigenvalues down to -1e-10 x scale are treated as rounding and clipped to 0). Matrix square roots
/// come from the Jacobi eigen-decomposition in [`crate::linalg::sym_eig`]; only the trace of the outer root is
/// needed, which is the sum of square roots of the eigenvalues.
pub fn gaussian_w2_squared(m1: &[f64], s1: &[f64], m2: &[f64], s2: &[f64], d: usize) -> Result<f64, String> {
    if d == 0 {
        return Err("the dimension d must be at least 1".into());
    }
    if m1.len() != d || m2.len() != d {
        return Err(format!("the means need {d} values each, got {} and {}", m1.len(), m2.len()));
    }
    check_finite("the first mean", m1)?;
    check_finite("the second mean", m2)?;
    check_cov("the first covariance", s1, d)?;
    let (vals2, vecs2) = check_cov("the second covariance", s2, d)?;
    // R = S2^½ = V diag(sqrt λ) Vᵀ, eigenvector k in column k of vecs2
    let mut r = vec![0.0; d * d];
    for i in 0..d {
        for j in 0..d {
            r[i * d + j] = (0..d).map(|k| vecs2[i * d + k] * vals2[k].max(0.0).sqrt() * vecs2[j * d + k]).sum();
        }
    }
    let mut rs = vec![0.0; d * d];
    for i in 0..d {
        for j in 0..d {
            rs[i * d + j] = (0..d).map(|k| r[i * d + k] * s1[k * d + j]).sum();
        }
    }
    let mut mm = vec![0.0; d * d];
    for i in 0..d {
        for j in 0..d {
            mm[i * d + j] = (0..d).map(|k| rs[i * d + k] * r[k * d + j]).sum();
        }
    }
    // exact symmetry so Jacobi sees a symmetric matrix despite rounding in the products
    for i in 0..d {
        for j in i + 1..d {
            let v = 0.5 * (mm[i * d + j] + mm[j * d + i]);
            mm[i * d + j] = v;
            mm[j * d + i] = v;
        }
    }
    let (mvals, _) = sym_eig(&mm, d).map_err(|e| e.to_string())?;
    let tr_root: f64 = mvals.iter().map(|v| v.max(0.0).sqrt()).sum();
    let tr1: f64 = (0..d).map(|i| s1[i * d + i]).sum();
    let tr2: f64 = (0..d).map(|i| s2[i * d + i]).sum();
    let mean2: f64 = m1.iter().zip(m2).map(|(a, b)| (a - b) * (a - b)).sum();
    Ok((mean2 + tr1 + tr2 - 2.0 * tr_root).max(0.0))
}

// ---- barycenters -----------------------------------------------------------------------------------------

/// 2-Wasserstein barycenter of weighted 1-D samples, returned as `n_grid` equally weighted values: the barycenter's
/// quantile function at the mid-levels `t_k = (k + ½) / n_grid`, which is `Σ_s λ_s F_s^-1(t_k)`.
///
/// In 1-D the barycenter's quantile function is the λ-average of the inputs' quantile functions (Agueh & Carlier,
/// "Barycenters in the Wasserstein space", SIAM J. Math. Anal. 43, 2011, §6.1; PC19 Remark 9.6). `F^-1(t)` is the
/// left-continuous inverse `inf{x : F(x) >= t}`. `lambdas` (default uniform) are normalised to sum 1.
pub fn barycenter_1d(samples: &[(&[f64], Option<&[f64]>)], lambdas: Option<&[f64]>, n_grid: usize) -> Result<Vec<f64>, String> {
    if samples.is_empty() {
        return Err("no samples to average".into());
    }
    if n_grid == 0 {
        return Err("the quantile grid needs at least one point".into());
    }
    let lam = prob_weights("the barycenter weights", lambdas, samples.len())?;
    let mut out = vec![0.0; n_grid];
    for (s, (vals, w)) in samples.iter().enumerate() {
        let what = format!("sample {s}");
        check_finite(&what, vals)?;
        let w = raw_weights(&what, *w, vals.len())?;
        let (xs, cw) = sorted_cum(vals, &w);
        for (k, o) in out.iter_mut().enumerate() {
            let t = (k as f64 + 0.5) / n_grid as f64;
            let idx = cw.partition_point(|&c| c < t).min(xs.len() - 1);
            *o += lam[s] * xs[idx];
        }
    }
    Ok(out)
}

/// Result of [`entropic_barycenter`].
#[derive(Debug, Clone)]
pub struct BarycenterResult {
    /// Barycenter histogram on the shared grid, normalised to mass 1.
    pub hist: Vec<f64>,
    pub iterations: usize,
    pub converged: bool,
    /// L1 change of the (unnormalised) barycenter in the last iteration.
    pub change: f64,
}

/// Fixed-support entropic Wasserstein barycenter of histograms on a shared grid of `n` bins, with `cost` the
/// `n x n` ground cost between bins (row-major).
///
/// Iterative Bregman projections of Benamou, Carlier, Cuturi, Nenna & Peyré, "Iterative Bregman projections for
/// regularized transportation problems", SIAM J. Sci. Comput. 37 (2015), Prop. 1 (also PC19 Remark 9.7), run in the
/// log domain. The entropy here is the plain one (Gibbs kernel `exp(-C/eps)`), as in the paper. Each input is
/// normalised to mass 1; `lambdas` (default uniform) are normalised to sum 1. Stops when the barycenter's L1
/// change in one iteration is at most `tol`.
pub fn entropic_barycenter(hists: &[&[f64]], lambdas: Option<&[f64]>, cost: &[f64], eps: f64, max_iter: usize, tol: f64) -> Result<BarycenterResult, String> {
    check_eps(eps)?;
    check_tol(tol, max_iter)?;
    if hists.is_empty() {
        return Err("no histograms to average".into());
    }
    let n = hists[0].len();
    if n == 0 {
        return Err("the histograms are empty".into());
    }
    let lam = prob_weights("the barycenter weights", lambdas, hists.len())?;
    let mut logp = Vec::with_capacity(hists.len());
    for (k, h) in hists.iter().enumerate() {
        if h.len() != n {
            return Err(format!("histogram {k} has {} bins but histogram 0 has {n}; they must share one grid", h.len()));
        }
        logp.push(ln_all(&prob_weights(&format!("histogram {k}"), Some(h), n)?));
    }
    check_cost(cost, n, n)?;
    let ct = transpose(cost, n, n);
    let zeros = vec![0.0; n];
    let kk = hists.len();
    let mut g = vec![vec![0.0; n]; kk];
    let mut f = vec![vec![0.0; n]; kk];
    let mut lk = vec![vec![0.0; n]; kk];
    let mut tmp = vec![0.0; n];
    let mut bary = vec![0.0; n];
    let (mut iterations, mut converged, mut change) = (0, false, f64::INFINITY);
    while iterations < max_iter {
        iterations += 1;
        // u-step: f_k = eps log p_k + softmin_j(C - g_k), so the plan's rows are p_k
        for k in 0..kk {
            softmin(cost, n, n, &g[k], &zeros, eps, &mut tmp);
            for i in 0..n {
                f[k][i] = eps * logp[k][i] + tmp[i];
            }
            // log (Kᵀ u_k)_j
            softmin(&ct, n, n, &f[k], &zeros, eps, &mut tmp);
            for j in 0..n {
                lk[k][j] = -tmp[j] / eps;
            }
        }
        // barycenter = geometric mean of the Kᵀ u_k, then the v-step makes every plan's columns equal it
        let mut next = vec![0.0; n];
        let mut lb = vec![0.0; n];
        for j in 0..n {
            lb[j] = (0..kk).filter(|&k| lam[k] > 0.0).map(|k| lam[k] * lk[k][j]).sum();
            next[j] = lb[j].exp();
        }
        for k in 0..kk {
            for j in 0..n {
                g[k][j] = eps * (lb[j] - lk[k][j]);
            }
        }
        change = next.iter().zip(&bary).map(|(a, b)| (a - b).abs()).sum();
        bary = next;
        if change <= tol {
            converged = true;
            break;
        }
    }
    let total: f64 = bary.iter().sum();
    if !(total > 0.0 && total.is_finite()) {
        return Err(format!("the barycenter iteration broke down (total mass {total}); try a larger eps"));
    }
    Ok(BarycenterResult { hist: bary.iter().map(|v| v / total).collect(), iterations, converged, change })
}

// ---- linearized OT ---------------------------------------------------------------------------------------

/// Linearized optimal transport (LOT) embedding of a sample against a fixed reference cloud.
///
/// Computes the entropic plan `P` from the reference `R` (`n_r` points, weights `a`) to the sample (weights `b`)
/// under the squared Euclidean cost, the barycentric projection `T(r_i) = Σ_j P_ij s_j / a_i`, and returns
/// `(T(r_i) - r_i) * sqrt(a_i)` for every reference point, flattened (`n_r * d` values). The Euclidean distance
/// between two samples' embeddings approximates their W2 distance, and is exact for translations of one another
/// (Wang, Slepčev, Basu, Ozolek & Rohde, "A linear optimal transportation framework for quantifying and visualizing
/// variations in sets of images", IJCV 101, 2013; Moosmüller & Cloninger, "Linear optimal transport embedding:
/// provable Wasserstein classification for certain rigid transformations and perturbations", Inf. Inference 12,
/// 2023 - the basis of FlowLOT-style sample embeddings for cytometry).
///
/// `eps` is in squared data units; around 1e-3 to 1e-2 of the data's total variance keeps the map sharp while
/// converging quickly. Errors if Sinkhorn has not converged (L1 marginal error 1e-9) in 20000 iterations, so an
/// embedding is never silently built on an unfinished plan; raise `eps` in that case. Entropic only: the exact
/// (eps = 0) plan is not offered.
pub fn lot_embedding(reference: &[f64], ref_w: Option<&[f64]>, d: usize, sample: &[f64], sample_w: Option<&[f64]>, eps: f64) -> Result<Vec<f64>, String> {
    check_eps(eps)?;
    let n = cloud_len("the reference cloud", reference, d)?;
    let m = cloud_len("the sample", sample, d)?;
    let (a, b) = (prob_weights("the reference cloud", ref_w, n)?, prob_weights("the sample", sample_w, m)?);
    let cost = sq_euclidean_cost(reference, sample, d)?;
    let ct = transpose(&cost, n, m);
    const MAX_ITER: usize = 20_000;
    let pot = balanced_potentials(&a, &b, &cost, &ct, eps, MAX_ITER, 1e-9);
    if !pot.converged {
        return Err(format!("the transport plan did not converge in {MAX_ITER} iterations at eps = {eps}; use a larger eps"));
    }
    let mut out = vec![0.0; n * d];
    for i in 0..n {
        if a[i] <= 0.0 {
            continue;
        }
        let mut t = vec![0.0; d];
        for j in 0..m {
            if b[j] > 0.0 {
                let p = a[i] * b[j] * ((pot.f[i] + pot.g[j] - cost[i * m + j]) / eps).exp();
                for (tk, sk) in t.iter_mut().zip(&sample[j * d..(j + 1) * d]) {
                    *tk += p * sk;
                }
            }
        }
        let sa = a[i].sqrt();
        for k in 0..d {
            out[i * d + k] = (t[k] / a[i] - reference[i * d + k]) * sa;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cloud(n: usize, d: usize, seed: u64, scale: f64) -> Vec<f64> {
        let mut r = Rng::new(seed);
        (0..n * d).map(|_| scale * (r.next_f64() - 0.5)).collect()
    }

    fn dist(a: &[f64], b: &[f64]) -> f64 {
        a.iter().zip(b).map(|(x, y)| (x - y) * (x - y)).sum::<f64>().sqrt()
    }

    #[test]
    fn one_d_distances_are_symmetric_zero_on_identity_and_shift_by_the_translation() {
        let u = cloud(37, 1, 1, 4.0);
        let v = cloud(23, 1, 2, 3.0);
        let w: Vec<f64> = (0..37).map(|i| 1.0 + (i % 5) as f64).collect();
        for p in [1.0, 2.0, 3.0] {
            let ab = wasserstein_1d(&u, Some(&w), &v, None, p).unwrap();
            let ba = wasserstein_1d(&v, None, &u, Some(&w), p).unwrap();
            assert!((ab - ba).abs() < 1e-14 && ab > 0.0, "p={p}: {ab} vs {ba}");
            assert!(wasserstein_1d(&u, Some(&w), &u, Some(&w), p).unwrap() < 1e-15);
            // translating a distribution moves every quantile by the shift, so W_p = |shift| for every p
            let shifted: Vec<f64> = u.iter().map(|x| x + 1.75).collect();
            assert!((wasserstein_1d(&u, Some(&w), &shifted, Some(&w), p).unwrap() - 1.75).abs() < 1e-12);
        }
        assert!(energy_distance_1d(&u, Some(&w), &u, Some(&w)).unwrap() < 1e-15);
        assert!((energy_distance_1d(&u, None, &v, None).unwrap() - energy_distance_1d(&v, None, &u, None).unwrap()).abs() < 1e-14);
        // two point masses: W_p = distance, energy = sqrt(2 * 1 * distance)
        assert!((wasserstein_1d(&[0.0], None, &[3.0], None, 2.0).unwrap() - 3.0).abs() < 1e-15);
        assert!((energy_distance_1d(&[0.0], None, &[3.0], None).unwrap() - 6f64.sqrt()).abs() < 1e-14);
    }

    #[test]
    fn sinkhorn_meets_its_marginals_and_its_divergence_is_zero_on_identity_and_the_squared_shift_on_translation() {
        let (n, m, d) = (12, 9, 2);
        let x = cloud(n, d, 3, 2.0);
        let y = cloud(m, d, 4, 2.0);
        let a: Vec<f64> = (0..n).map(|i| 1.0 + i as f64).collect();
        let b = vec![1.0; m];
        let c = sq_euclidean_cost(&x, &y, d).unwrap();
        let r = sinkhorn(&a, &b, &c, 0.05, 10_000, 1e-12).unwrap();
        assert!(r.converged && r.marginal_error < 1e-11, "{} after {}", r.marginal_error, r.iterations);
        assert!(r.objective >= r.cost - 1e-12, "the KL term is never negative");
        let div = sinkhorn_divergence(&x, None, &x, None, d, 0.1, 10_000, 1e-12).unwrap();
        assert!(div.divergence.abs() < 1e-10 && div.converged, "{div:?}");
        let t = [0.7, -0.4];
        let y2: Vec<f64> = x.chunks(d).flat_map(|p| [p[0] + t[0], p[1] + t[1]]).collect();
        let w: Vec<f64> = (0..n).map(|i| 0.5 + (i % 3) as f64).collect();
        let div = sinkhorn_divergence(&x, Some(&w), &y2, Some(&w), d, 0.1, 10_000, 1e-13).unwrap();
        assert!((div.divergence - (0.49 + 0.16)).abs() < 1e-9, "{div:?}");
        let pos = sinkhorn_divergence(&x, None, &y, None, d, 0.1, 10_000, 1e-12).unwrap();
        assert!(pos.divergence > 0.0);
    }

    #[test]
    fn unbalanced_with_a_huge_penalty_is_balanced_and_unequal_masses_are_not_forced_to_match() {
        let (n, m) = (7, 8);
        let x = cloud(n, 1, 5, 3.0);
        let y = cloud(m, 1, 6, 3.0);
        let c = sq_euclidean_cost(&x, &y, 1).unwrap();
        let (a, b) = (vec![1.0 / n as f64; n], vec![1.0 / m as f64; m]);
        let bal = sinkhorn(&a, &b, &c, 0.2, 10_000, 1e-13).unwrap();
        let unb = unbalanced_sinkhorn(&a, &b, &c, 0.2, f64::INFINITY, 10_000, 1e-14).unwrap();
        assert!(unb.converged && dist(&bal.plan, &unb.plan) < 1e-10);
        let big = unbalanced_sinkhorn(&a, &b, &c, 0.2, 1e7, 100_000, 1e-13).unwrap();
        assert!(dist(&bal.plan, &big.plan) < 1e-6, "{}", dist(&bal.plan, &big.plan));
        // twice the mass on one side: the plan settles in between instead of matching either
        let a2: Vec<f64> = a.iter().map(|v| 2.0 * v).collect();
        let r = unbalanced_sinkhorn(&a2, &b, &c, 0.2, 1.0, 10_000, 1e-12).unwrap();
        assert!(r.converged && r.transported_mass > 1.0 && r.transported_mass < 2.0, "{}", r.transported_mass);
    }

    #[test]
    fn sliced_is_reproducible_matches_the_one_d_distance_on_an_axis_and_estimates_a_translation() {
        let d = 3;
        let x = cloud(200, d, 7, 2.0);
        let y = cloud(150, d, 8, 2.0);
        let s1 = sliced_wasserstein(&x, None, &y, None, d, 64, 2.0, 11).unwrap();
        assert_eq!(s1, sliced_wasserstein(&x, None, &y, None, d, 64, 2.0, 11).unwrap());
        assert!(sliced_wasserstein(&x, None, &x, None, d, 16, 2.0, 1).unwrap() < 1e-15);
        let xs: Vec<f64> = x.chunks(d).map(|p| p[0]).collect();
        let ys: Vec<f64> = y.chunks(d).map(|p| p[0]).collect();
        let axis = sliced_wasserstein_directions(&x, None, &y, None, d, &[2.0, 0.0, 0.0], 1.0).unwrap();
        assert!((axis - wasserstein_1d(&xs, None, &ys, None, 1.0).unwrap()).abs() < 1e-14);
        // a translation t projects to θ·t on every slice, and E[(θ·t)²] = |t|²/d over uniform directions
        let t = [1.0, 2.0, -2.0];
        let xt: Vec<f64> = x.chunks(d).flat_map(|p| [p[0] + t[0], p[1] + t[1], p[2] + t[2]]).collect();
        let sw = sliced_wasserstein(&x, None, &xt, None, d, 4000, 2.0, 3).unwrap();
        assert!((sw * sw - 9.0 / 3.0).abs() < 0.1, "SW2² {} vs 3", sw * sw);
    }

    #[test]
    fn gaussian_w2_reduces_to_the_known_special_cases() {
        let s = [2.0, 0.3, 0.1, 0.3, 1.0, -0.2, 0.1, -0.2, 0.5];
        let (m1, m2) = ([0.0, 1.0, 2.0], [1.0, -1.0, 2.5]);
        let w = gaussian_w2_squared(&m1, &s, &m2, &s, 3).unwrap();
        assert!((w - (1.0 + 4.0 + 0.25)).abs() < 1e-12, "equal covariances leave only the mean term: {w}");
        assert!(gaussian_w2_squared(&m1, &s, &m1, &s, 3).unwrap() < 1e-12);
        // 1-D: (m1 - m2)² + (σ1 - σ2)²; commuting diagonal covariances: sum over axes
        assert!((gaussian_w2_squared(&[1.0], &[4.0], &[-1.0], &[9.0], 1).unwrap() - (4.0 + 1.0)).abs() < 1e-12);
        let w = gaussian_w2_squared(&[0.0, 0.0], &[1.0, 0.0, 0.0, 4.0], &[0.0, 0.0], &[9.0, 0.0, 0.0, 1.0], 2).unwrap();
        assert!((w - (4.0 + 1.0)).abs() < 1e-12);
        let a = [1.0, 0.2, 0.2, 2.0];
        let b = [3.0, -0.5, -0.5, 0.7];
        let (x, y) = (gaussian_w2_squared(&[0.0, 0.0], &a, &[0.0, 0.0], &b, 2).unwrap(), gaussian_w2_squared(&[0.0, 0.0], &b, &[0.0, 0.0], &a, 2).unwrap());
        assert!((x - y).abs() < 1e-12, "symmetric: {x} vs {y}");
        assert!(gaussian_w2_squared(&[0.0, 0.0], &[1.0, 2.0, 2.0, 1.0], &[0.0, 0.0], &a, 2).is_err(), "indefinite");
        assert!(gaussian_w2_squared(&[0.0, 0.0], &[1.0, 0.5, 0.0, 1.0], &[0.0, 0.0], &a, 2).is_err(), "asymmetric");
    }

    #[test]
    fn barycenters_of_translates_sit_halfway_and_the_entropic_one_is_a_symmetric_histogram() {
        let u = cloud(40, 1, 9, 2.0);
        let v: Vec<f64> = u.iter().map(|x| x + 3.0).collect();
        let bar = barycenter_1d(&[(&u, None), (&v, None)], None, 40).unwrap();
        let mut us = u.clone();
        us.sort_by(|a, b| a.total_cmp(b));
        for (b, x) in bar.iter().zip(&us) {
            assert!((b - (x + 1.5)).abs() < 1e-12);
        }
        let skew = barycenter_1d(&[(&u, None), (&v, None)], Some(&[3.0, 1.0]), 40).unwrap();
        assert!((skew[0] - (us[0] + 0.75)).abs() < 1e-12);
        let n = 30;
        let grid: Vec<f64> = (0..n).map(|i| i as f64 / (n - 1) as f64).collect();
        let c = sq_euclidean_cost(&grid, &grid, 1).unwrap();
        let h1: Vec<f64> = grid.iter().map(|x| (-(x - 0.25) * (x - 0.25) / 0.005).exp()).collect();
        let h2: Vec<f64> = grid.iter().map(|x| (-(x - 0.75) * (x - 0.75) / 0.005).exp()).collect();
        let r = entropic_barycenter(&[&h1, &h2], None, &c, 0.002, 20_000, 1e-12).unwrap();
        assert!(r.converged && (r.hist.iter().sum::<f64>() - 1.0).abs() < 1e-12);
        let mean: f64 = r.hist.iter().zip(&grid).map(|(h, x)| h * x).sum();
        assert!((mean - 0.5).abs() < 1e-6, "displacement interpolation of two bumps peaks in the middle: mean {mean}");
        let peak = r.hist.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).unwrap().0;
        assert!(peak == 14 || peak == 15, "peak at bin {peak}");
    }

    #[test]
    fn lot_embedding_distance_is_the_translation_between_translated_samples() {
        let d = 2;
        let r = cloud(40, d, 12, 2.0);
        let s = cloud(60, d, 13, 2.0);
        let (t1, t2) = ([0.5, 0.2], [-0.3, 1.0]);
        let s1: Vec<f64> = s.chunks(d).flat_map(|p| [p[0] + t1[0], p[1] + t1[1]]).collect();
        let s2: Vec<f64> = s.chunks(d).flat_map(|p| [p[0] + t2[0], p[1] + t2[1]]).collect();
        let (e1, e2) = (lot_embedding(&r, None, d, &s1, None, 0.01).unwrap(), lot_embedding(&r, None, d, &s2, None, 0.01).unwrap());
        assert_eq!(e1.len(), 40 * d);
        let want = dist(&t1, &t2);
        assert!((dist(&e1, &e2) - want).abs() < 1e-6, "{} vs {want}", dist(&e1, &e2));
        // and it is close to W2 between two genuinely different samples (an upper-bound-type approximation)
        let other = cloud(60, d, 14, 3.0);
        let e3 = lot_embedding(&r, None, d, &other, None, 0.01).unwrap();
        let w2 = sinkhorn_divergence(&s, None, &other, None, d, 0.01, 20_000, 1e-10).unwrap().divergence.sqrt();
        let lot = dist(&lot_embedding(&r, None, d, &s, None, 0.01).unwrap(), &e3);
        assert!((lot - w2).abs() < 0.35 * w2, "LOT {lot} vs W2 {w2}");
    }

    #[test]
    fn bad_input_is_an_error_not_a_panic() {
        let c = vec![0.0, 1.0, 1.0, 0.0];
        assert!(wasserstein_1d(&[], None, &[1.0], None, 1.0).is_err());
        assert!(wasserstein_1d(&[f64::NAN], None, &[1.0], None, 1.0).is_err());
        assert!(wasserstein_1d(&[1.0], None, &[1.0], None, 0.5).is_err());
        assert!(wasserstein_1d(&[1.0, 2.0], Some(&[1.0]), &[1.0], None, 1.0).is_err());
        assert!(wasserstein_1d(&[1.0, 2.0], Some(&[0.0, 0.0]), &[1.0], None, 1.0).is_err());
        assert!(wasserstein_1d(&[1.0, 2.0], Some(&[-1.0, 2.0]), &[1.0], None, 1.0).is_err());
        assert!(sinkhorn(&[0.5, 0.5], &[0.5, 0.5], &c, 0.0, 10, 1e-9).is_err());
        assert!(sinkhorn(&[0.5, 0.5], &[0.5, 0.5], &c, f64::NAN, 10, 1e-9).is_err());
        assert!(sinkhorn(&[0.5, 0.5], &[0.5, 0.5, 0.0], &c, 0.1, 10, 1e-9).is_err());
        assert!(sinkhorn(&[], &[1.0], &[], 0.1, 10, 1e-9).is_err());
        assert!(unbalanced_sinkhorn(&[0.5, 0.5], &[0.5, 0.5], &c, 0.1, -1.0, 10, 1e-9).is_err());
        assert!(sinkhorn_divergence(&[1.0, 2.0, 3.0], None, &[1.0, 2.0], None, 2, 0.1, 10, 1e-9).is_err());
        assert!(sliced_wasserstein(&[1.0], None, &[2.0], None, 1, 0, 2.0, 1).is_err());
        assert!(sliced_wasserstein_directions(&[1.0, 1.0], None, &[2.0, 0.0], None, 2, &[0.0, 0.0], 2.0).is_err());
        assert!(barycenter_1d(&[], None, 10).is_err());
        assert!(entropic_barycenter(&[&[1.0, 0.0], &[1.0]], None, &c, 0.1, 10, 1e-9).is_err());
        assert!(lot_embedding(&[0.0, 0.0], None, 2, &[1.0, 1.0], None, -1.0).is_err());
        assert!(lot_embedding(&[0.0, 0.0], None, 0, &[1.0, 1.0], None, 0.1).is_err());
    }
}
