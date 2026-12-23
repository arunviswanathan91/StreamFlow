//! Robust mixture clustering (the flowClust model): a mixture of multivariate t distributions fitted to Box-Cox
//! transformed data by EM, with the number of clusters chosen by BIC and outlying events marked. Written from the
//! papers only (the flowClust package was not read):
//! * K. Lo, R. R. Brinkman & R. Gottardo, "Automated gating of flow cytometry data via robust model-based clustering",
//!   Cytometry A 73:321-332, 2008: t components with `nu = 4`, one Box-Cox `lambda` for all clusters and
//!   dimensions, BIC = 2 log L - K log n with lambda counted, outliers by the t weight.
//! * K. Lo, F. Hahne, R. R. Brinkman & R. Gottardo, "flowClust: a Bioconductor package for automated gating of flow
//!   cytometry data", BMC Bioinformatics 10:145, 2009: starts from 10 random partitions, outlier boundary at the 90%
//!   quantile region.
//! * K. Lo & R. Gottardo, "Flexible mixture modeling via the multivariate t distribution with the Box-Cox
//!   transformation", Statistics and Computing 22:33-52, 2012: the EM equations, the F-quantile outlier cut-off, the
//!   short-EM start (tolerance 1e-3) and the convergence rule (relative change of the log-likelihood below 1e-6).
//!
//! What it does, in plain words: flow data are skewed and have stray events. The Box-Cox transformation
//! `y(lambda) = (sign(y) |y|^lambda - 1) / lambda` (Bickel-Doksum, defined for negative values) makes the clusters more
//! symmetric, with `lambda` learned from the data; t components (rather than Gaussian) let a few far events sit in the
//! tails without dragging a cluster's centre or inflating its spread. Each event gets a probability of belonging to
//! each cluster; an event outside the `level` (default 90%) region of its own cluster is marked as an outlier.
//!
//! The model: `L = prod_i sum_g pi_g t_p(y_i(lambda) | mu_g, Sigma_g, nu) * prod_j |y_ij|^(lambda - 1)` (the last
//! factor is the Jacobian of the transformation).
//! * E step: `z_ig` (posterior), `u_ig = (nu + p) / (nu + delta_ig)`, `delta` the squared Mahalanobis distance.
//! * M step: `pi_g = n_g / n`; then `lambda` maximises the expected complete-data log-likelihood with `mu` and
//!   `Sigma` profiled out, `mu_g = sum z u y(lambda) / sum z u`, `Sigma_g = sum z u (y(lambda) - mu)(..)' / n_g`. At that
//!   `Sigma` the term `sum z u delta` equals `n_g p` whatever lambda is, so lambda maximises
//!   `-1/2 sum_g n_g log|Sigma_g(lambda)| + (lambda - 1) sum_ij log|y_ij|` (golden-section search, then kept only if it
//!   does not lower that value). Every step maximises its part exactly, so the log-likelihood never falls (a
//!   generalised EM); the trace is returned and tested.
//!
//! Choices this module makes where the papers are silent or offer options, stated so they are not mistaken for the
//! papers': when the best start cannot seed the final EM (its hard labels leave a cluster empty, or the EM collapses from
//! there) the next best start is tried, and the fit says which start was used; `nu` fixed (default 4, the 2008 paper; not estimated); lambda searched in `[0.01, 3]`; at most 500 EM
//! rounds; no covariance regularisation (the papers describe none), so a cluster that collapses (fewer than `p + 1`
//! events' weight, or a singular covariance) is an error that says so, never silently repaired. Data with an exact
//! zero cannot use the Box-Cox likelihood (its Jacobian is infinite there): use [`Transform::None`] or shift the data.

use crate::cancel::CANCELLED;
use crate::distrib::beta_inv;
use crate::htest::ln_gamma;
use crate::rng::Rng;
use std::sync::atomic::AtomicBool;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Transform {
    /// One `lambda` for all clusters, estimated in `[lo, hi]` (`lo > 0`).
    Estimate { lo: f64, hi: f64 },
    /// A given `lambda > 0`.
    Fixed(f64),
    /// No transformation (a plain t mixture).
    None,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Start {
    /// The papers' default: this many random partitions, each improved by a short EM (tolerance 1e-3); the best seeds
    /// the final EM.
    RandomPartitions(usize),
    /// Seeded k-means (10 starts) as the first partition (weaker on skewed data with far events).
    KMeans,
    /// A given partition (cluster `0..k` for every event), used directly for the final EM.
    Partition(Vec<usize>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct TmixOptions {
    pub transform: Transform,
    /// Degrees of freedom of every component (fixed).
    pub nu: f64,
    pub start: Start,
    /// Stop when `|L_t - L_(t-1)| / |L_(t-1)|` is below this.
    pub tol: f64,
    pub max_iter: usize,
    /// Outlier boundary: the region holding this share of a cluster's t distribution.
    pub level: f64,
    /// Run the random-partition start-up EMs on a seeded subsample of this many events, then the final EM on every
    /// event (`None` = no subsampling). This is the speed knob: the starts are where the time goes, and they only
    /// pick which start wins. The size used is reported in [`TmixFit::start_subsample`].
    pub subsample_starts: Option<usize>,
    pub seed: u64,
}

impl Default for TmixOptions {
    fn default() -> Self {
        TmixOptions { transform: Transform::Estimate { lo: 0.01, hi: 3.0 }, nu: 4.0, start: Start::RandomPartitions(10), tol: 1e-6, max_iter: 500, level: 0.9, subsample_starts: Some(10_000), seed: 1 }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TmixFit {
    pub k: usize,
    pub d: usize,
    /// The Box-Cox `lambda` (`None` without transformation).
    pub lambda: Option<f64>,
    pub nu: f64,
    pub weights: Vec<f64>,
    /// `k x d`, on the transformed scale.
    pub means: Vec<f64>,
    /// `k` row-major `d x d` covariances (scale matrices of the t), transformed scale.
    pub covariances: Vec<Vec<f64>>,
    /// Observed-data log-likelihood, Jacobian included.
    pub log_likelihood: f64,
    /// `2 log L - n_params log n` (the papers' sign: LARGER is better).
    pub bic: f64,
    pub n_params: usize,
    pub iterations: usize,
    /// True when the relative change fell below `tol` before `max_iter`.
    pub converged: bool,
    /// Log-likelihood after every E step of the final EM (never decreases).
    pub trace: Vec<f64>,
    /// `n x k` membership probabilities.
    pub membership: Vec<f64>,
    /// Most probable cluster of every event.
    pub labels: Vec<usize>,
    /// Events outside the `level` region of their cluster.
    pub outliers: Vec<bool>,
    /// The `u` below which an event is an outlier: `(nu + p) / (nu + p F_level(p, nu))`.
    pub u_cutoff: f64,
    /// Starts that failed, with the reason (others succeeded): in the short EM, or as the seed of the final EM.
    pub failed_starts: Vec<String>,
    /// The start (counted from 1) the final EM ran from.
    pub start_used: usize,
    /// Starts with a better short-EM likelihood than `start_used` that could not seed the final EM (their reasons are
    /// in `failed_starts`). 0 = the best start was used.
    pub starts_rejected: usize,
    /// Events the start-up EMs ran on (`None` = every event).
    pub start_subsample: Option<usize>,
}

fn check(x: &[f64], n: usize, d: usize, k: usize, opt: &TmixOptions) -> Result<(), String> {
    if n == 0 || d == 0 {
        return Err("the mixture needs at least one event and one marker".into());
    }
    if x.len() != n * d {
        return Err(format!("the data should hold {n} events x {d} markers = {} values, it holds {}", n * d, x.len()));
    }
    if let Some(i) = x.iter().position(|v| !v.is_finite()) {
        return Err(format!("event {} marker {} is not a finite number", i / d + 1, i % d + 1));
    }
    if k == 0 {
        return Err("ask for at least one cluster".into());
    }
    if n < k * (d + 1) {
        return Err(format!("{n} events are too few for {k} clusters in {d} dimensions (each cluster needs at least {} events)", d + 1));
    }
    if !(opt.nu > 0.0) || !opt.nu.is_finite() {
        return Err("the degrees of freedom must be a positive number".into());
    }
    if !(opt.tol > 0.0) || opt.max_iter == 0 || !(opt.level > 0.0 && opt.level < 1.0) {
        return Err("the tolerance must be positive, the iteration limit at least 1 and the level between 0 and 1".into());
    }
    match opt.transform {
        Transform::Estimate { lo, hi } if !(lo > 0.0 && hi > lo && hi.is_finite()) => return Err("the lambda range must satisfy 0 < lo < hi".into()),
        Transform::Fixed(l) if !(l > 0.0 && l.is_finite()) => return Err("a fixed lambda must be positive".into()),
        Transform::None => {}
        _ => {
            if let Some(i) = x.iter().position(|v| *v == 0.0) {
                return Err(format!(
                    "event {} marker {} is exactly 0, where the Box-Cox likelihood is undefined (its Jacobian is infinite); shift the data or use no transformation",
                    i / d + 1,
                    i % d + 1
                ));
            }
        }
    }
    Ok(())
}

/// Bickel-Doksum Box-Cox: `(sign(y) |y|^lambda - 1) / lambda`.
pub fn box_cox(y: f64, lambda: f64) -> f64 {
    (y.signum() * y.abs().powf(lambda) - 1.0) / lambda
}

/// Lower Cholesky factor, `None` when not positive definite.
fn cholesky(a: &[f64], d: usize) -> Option<Vec<f64>> {
    let mut l = vec![0.0; d * d];
    for i in 0..d {
        for j in 0..=i {
            let s = a[i * d + j] - (0..j).map(|q| l[i * d + q] * l[j * d + q]).sum::<f64>();
            if i == j {
                if !(s > 0.0) || !s.is_finite() {
                    return None;
                }
                l[i * d + i] = s.sqrt();
            } else {
                l[i * d + j] = s / l[j * d + j];
            }
        }
    }
    Some(l)
}

fn mahalanobis(x: &[f64], m: &[f64], l: &[f64], d: usize, y: &mut [f64]) -> f64 {
    let mut s = 0.0;
    for i in 0..d {
        let mut v = x[i] - m[i];
        for q in 0..i {
            v -= l[i * d + q] * y[q];
        }
        v /= l[i * d + i];
        y[i] = v;
        s += v * v;
    }
    s
}

/// The upper `level` quantile of `F(d1, d2)`, through the beta distribution.
fn f_ppf(level: f64, d1: f64, d2: f64) -> f64 {
    let b = beta_inv(level, d1 / 2.0, d2 / 2.0);
    d2 * b / (d1 * (1.0 - b))
}

/// Every event's nearest cluster under a fitted model (smallest squared Mahalanobis distance on the model's scale).
fn nearest_labels(x: &[f64], n: usize, d: usize, m: &Model) -> Vec<usize> {
    let y: Vec<f64> = match m.lambda {
        Some(l) => x.iter().map(|&v| box_cox(v, l)).collect(),
        None => x.to_vec(),
    };
    let mut scratch = vec![0.0; d];
    (0..n)
        .map(|i| {
            let row = &y[i * d..(i + 1) * d];
            (0..m.k).fold((0, f64::INFINITY), |(b, bd), g| {
                let dd = mahalanobis(row, &m.mu[g * d..(g + 1) * d], &m.chol[g], d, &mut scratch);
                if dd < bd { (g, dd) } else { (b, bd) }
            }).0
        })
        .collect()
}

struct Model {
    k: usize,
    nu: f64,
    lambda: Option<f64>,
    pi: Vec<f64>,
    mu: Vec<f64>,
    sigma: Vec<Vec<f64>>,
    chol: Vec<Vec<f64>>,
    logdet: Vec<f64>,
}

/// What a start hands to the final EM: labels, or (from a subsample) the model that labels every event.
enum Seed {
    Labels(Vec<usize>),
    Model(Model),
}

struct Work<'a> {
    x: &'a [f64],
    n: usize,
    d: usize,
    /// `sum_ij ln |y_ij|` (the Jacobian's sum), 0 without transformation.
    log_abs: f64,
    opt: &'a TmixOptions,
    cancel: Option<&'a AtomicBool>,
}

/// Events per work chunk. Chunks are reduced in a fixed order, so results do not depend on the number of threads.
const CHUNK: usize = 4096;

/// `f(start, end)` over fixed chunks of `0..n` on up to 8 threads, results in chunk order.
fn par_chunks<T: Send>(n: usize, f: impl Fn(usize, usize) -> T + Sync) -> Vec<T> {
    let chunks = n.div_ceil(CHUNK).max(1);
    let threads = std::thread::available_parallelism().map_or(1, |t| t.get()).min(8).min(chunks);
    if threads <= 1 {
        return (0..chunks).map(|c| f(c * CHUNK, ((c + 1) * CHUNK).min(n))).collect();
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let mut out: Vec<Option<T>> = (0..chunks).map(|_| None).collect();
    std::thread::scope(|s| {
        let handles: Vec<_> = (0..threads)
            .map(|_| {
                s.spawn(|| {
                    let mut mine = Vec::new();
                    loop {
                        let c = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if c >= chunks {
                            break;
                        }
                        mine.push((c, f(c * CHUNK, ((c + 1) * CHUNK).min(n))));
                    }
                    mine
                })
            })
            .collect();
        for h in handles {
            if let Ok(done) = h.join() {
                for (c, v) in done {
                    out[c] = Some(v);
                }
            }
        }
    });
    // a chunk whose worker panicked is recomputed here (and panics again, visibly, if it must)
    out.into_iter().enumerate().map(|(c, o)| o.unwrap_or_else(|| f(c * CHUNK, ((c + 1) * CHUNK).min(n)))).collect()
}

impl Work<'_> {
    fn transformed(&self, lambda: Option<f64>) -> Vec<f64> {
        let d = self.d;
        match lambda {
            Some(l) => par_chunks(self.n, |a, b| self.x[a * d..b * d].iter().map(|&v| box_cox(v, l)).collect::<Vec<f64>>()).concat(),
            None => self.x.to_vec(),
        }
    }

    /// E step: `(z n x k, u n x k, log-likelihood)`.
    fn e_step(&self, m: &Model, y: &[f64]) -> (Vec<f64>, Vec<f64>, f64) {
        let (n, d, k) = (self.n, self.d, m.k);
        let p = d as f64;
        let c0 = ln_gamma(0.5 * (m.nu + p)) - ln_gamma(0.5 * m.nu) - 0.5 * p * (m.nu * std::f64::consts::PI).ln();
        let parts = par_chunks(n, |a0, b0| {
            let mut z = vec![0.0; (b0 - a0) * k];
            let mut u = vec![0.0; (b0 - a0) * k];
            let mut ll = 0.0;
            let mut scratch = vec![0.0; d];
            let mut lp = vec![0.0; k];
            for i in a0..b0 {
                let r = i - a0;
                let row = &y[i * d..(i + 1) * d];
                for g in 0..k {
                    let delta = mahalanobis(row, &m.mu[g * d..(g + 1) * d], &m.chol[g], d, &mut scratch);
                    u[r * k + g] = (m.nu + p) / (m.nu + delta);
                    lp[g] = m.pi[g].ln() + c0 - 0.5 * m.logdet[g] - 0.5 * (m.nu + p) * (delta / m.nu).ln_1p();
                }
                let mx = lp.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
                let lse = mx + lp.iter().map(|v| (v - mx).exp()).sum::<f64>().ln();
                for g in 0..k {
                    z[r * k + g] = (lp[g] - lse).exp();
                }
                ll += lse;
            }
            (z, u, ll)
        });
        let (mut z, mut u, mut ll) = (Vec::with_capacity(n * k), Vec::with_capacity(n * k), 0.0);
        for (a, b, c) in parts {
            z.extend(a);
            u.extend(b);
            ll += c;
        }
        let jac = m.lambda.map_or(0.0, |l| (l - 1.0) * self.log_abs);
        (z, u, ll + jac)
    }

    /// `mu`, `Sigma` (and their factors) for given `z`, `u`, transformed data; `Err((component, weight))` on collapse.
    #[allow(clippy::type_complexity)]
    fn moments(&self, y: &[f64], z: &[f64], u: &[f64], k: usize) -> Result<(Vec<f64>, Vec<Vec<f64>>, Vec<Vec<f64>>, Vec<f64>), (usize, f64)> {
        let (n, d) = (self.n, self.d);
        // pass 1: n_g, sum z u, sum z u y
        let first = par_chunks(n, |a, b| {
            let (mut ng, mut nzu, mut sy) = (vec![0.0; k], vec![0.0; k], vec![0.0; k * d]);
            for i in a..b {
                for g in 0..k {
                    let w = z[i * k + g] * u[i * k + g];
                    ng[g] += z[i * k + g];
                    nzu[g] += w;
                    for j in 0..d {
                        sy[g * d + j] += w * y[i * d + j];
                    }
                }
            }
            (ng, nzu, sy)
        });
        let (mut ng, mut nzu, mut mu) = (vec![0.0; k], vec![0.0; k], vec![0.0; k * d]);
        for (a, b, c) in first {
            for g in 0..k {
                ng[g] += a[g];
                nzu[g] += b[g];
            }
            for q in 0..k * d {
                mu[q] += c[q];
            }
        }
        for g in 0..k {
            if ng[g] < (d + 1) as f64 || !(nzu[g] > 0.0) {
                return Err((g, ng[g]));
            }
            for j in 0..d {
                mu[g * d + j] /= nzu[g];
            }
        }
        // pass 2: the weighted scatter (lower triangle)
        let second = par_chunks(n, |a0, b0| {
            let mut s = vec![0.0; k * d * d];
            let mut diff = vec![0.0; d];
            for i in a0..b0 {
                for g in 0..k {
                    let w = z[i * k + g] * u[i * k + g];
                    if w == 0.0 {
                        continue;
                    }
                    for j in 0..d {
                        diff[j] = y[i * d + j] - mu[g * d + j];
                    }
                    let sg = &mut s[g * d * d..(g + 1) * d * d];
                    for a in 0..d {
                        let wa = w * diff[a];
                        for b in 0..=a {
                            sg[a * d + b] += wa * diff[b];
                        }
                    }
                }
            }
            s
        });
        let mut all = vec![0.0; k * d * d];
        for part in second {
            for q in 0..k * d * d {
                all[q] += part[q];
            }
        }
        let mut sigma = Vec::with_capacity(k);
        let mut chol = Vec::with_capacity(k);
        let mut logdet = Vec::with_capacity(k);
        for g in 0..k {
            let mut s = all[g * d * d..(g + 1) * d * d].to_vec();
            for a in 0..d {
                for b in 0..=a {
                    s[a * d + b] /= ng[g];
                    s[b * d + a] = s[a * d + b];
                }
            }
            let l = cholesky(&s, d).ok_or((g, ng[g]))?;
            logdet.push(2.0 * (0..d).map(|j| l[j * d + j].ln()).sum::<f64>());
            sigma.push(s);
            chol.push(l);
        }
        Ok((mu, sigma, chol, logdet))
    }

    /// The profiled criterion for lambda: `-1/2 sum_g n_g log|Sigma_g(lambda)| + (lambda - 1) sum ln|y|`.
    fn lambda_score(&self, lambda: f64, z: &[f64], u: &[f64], k: usize, ng: &[f64]) -> f64 {
        let y = self.transformed(Some(lambda));
        match self.moments(&y, z, u, k) {
            Ok((_, _, _, logdet)) => -0.5 * (0..k).map(|g| ng[g] * logdet[g]).sum::<f64>() + (lambda - 1.0) * self.log_abs,
            Err(_) => f64::NEG_INFINITY,
        }
    }

    /// M step. `lambda_now` is the current lambda; `width` the search half-width (adapted by the caller); `lam_tol` the
    /// relative precision of the lambda search.
    #[allow(clippy::too_many_arguments)]
    fn m_step(&self, z: &[f64], u: &[f64], k: usize, lambda_now: Option<f64>, width: f64, lam_tol: f64, iteration: usize) -> Result<Model, String> {
        let n = self.n;
        let ng: Vec<f64> = (0..k).map(|g| (0..n).map(|i| z[i * k + g]).sum()).collect();
        let lambda = match (self.opt.transform, lambda_now) {
            (Transform::Estimate { lo, hi }, Some(cur)) => {
                let (a0, b0) = ((cur - width).max(lo), (cur + width).min(hi));
                let f = |l: f64| self.lambda_score(l, z, u, k, &ng);
                // golden-section search for the maximum on [a0, b0]
                let r = (5f64.sqrt() - 1.0) / 2.0;
                let (mut a, mut b) = (a0, b0);
                let (mut c, mut e) = (b - r * (b - a), a + r * (b - a));
                let (mut fc, mut fe) = (f(c), f(e));
                for _ in 0..60 {
                    if (b - a) <= lam_tol * (1.0 + cur.abs()) {
                        break;
                    }
                    if fc > fe {
                        b = e;
                        e = c;
                        fe = fc;
                        c = b - r * (b - a);
                        fc = f(c);
                    } else {
                        a = c;
                        c = e;
                        fc = fe;
                        e = a + r * (b - a);
                        fe = f(e);
                    }
                }
                let (best, fbest) = if fc > fe { (c, fc) } else { (e, fe) };
                // keep the current lambda unless the search found a value at least as good (the EM guarantee)
                Some(if fbest >= f(cur) { best } else { cur })
            }
            (Transform::Fixed(l), _) => Some(l),
            _ => None,
        };
        let y = self.transformed(lambda);
        let (mu, sigma, chol, logdet) = self.moments(&y, z, u, k).map_err(|(g, w)| {
            format!(
                "cluster {} of {k} collapsed at round {iteration}: it holds {w:.1} events' weight (it needs at least {} and a non-singular spread); use fewer clusters",
                g + 1,
                self.d + 1
            )
        })?;
        Ok(Model { k, nu: self.opt.nu, lambda, pi: ng.iter().map(|v| v / n as f64).collect(), mu, sigma, chol, logdet })
    }

    /// EM from a hard partition until `tol`. Returns the model, its last E step and the log-likelihood trace.
    #[allow(clippy::type_complexity)]
    fn em(&self, labels: &[usize], k: usize, tol: f64, max_iter: usize) -> Result<(Model, Vec<f64>, Vec<f64>, Vec<f64>, bool, usize), String> {
        let n = self.n;
        let mut z = vec![0.0; n * k];
        for (i, &l) in labels.iter().enumerate() {
            z[i * k + l] = 1.0;
        }
        let u = vec![1.0; n * k];
        let lambda0 = match self.opt.transform {
            Transform::Estimate { lo, hi } => Some(1.0f64.clamp(lo, hi)),
            Transform::Fixed(l) => Some(l),
            Transform::None => None,
        };
        let full = match self.opt.transform {
            Transform::Estimate { lo, hi } => hi - lo,
            _ => 0.0,
        };
        // the short start-up EMs (loose tol) need lambda only roughly; the final EM gets it to 1e-9
        let lam_tol = if tol >= 1e-4 { 1e-5 } else { 1e-9 };
        let mut model = self.m_step(&z, &u, k, lambda0, full, lam_tol, 0)?;
        let mut trace = Vec::new();
        let mut width = full;
        let (mut converged, mut rounds) = (false, 0);
        loop {
            crate::cancel::check(self.cancel)?;
            let y = self.transformed(model.lambda);
            let (z, u, ll) = self.e_step(&model, &y);
            if !ll.is_finite() {
                return Err(format!("the log-likelihood became non-finite at round {rounds}"));
            }
            if let Some(&prev) = trace.last() {
                let prev: f64 = prev;
                if (ll - prev).abs() <= tol * prev.abs() {
                    trace.push(ll);
                    converged = true;
                    return Ok((model, z, u, trace, converged, rounds));
                }
            }
            trace.push(ll);
            if rounds >= max_iter {
                return Ok((model, z, u, trace, converged, rounds));
            }
            rounds += 1;
            let before = model.lambda;
            model = self.m_step(&z, &u, k, model.lambda, width.max(0.02), lam_tol, rounds)?;
            if let (Some(a), Some(b)) = (before, model.lambda) {
                width = (4.0 * (a - b).abs()).max(0.02).min(full / 2.0);
            }
        }
    }
}

/// Fit a `k`-cluster t mixture with Box-Cox transformation to `x` (`n x d`).
pub fn tmix(x: &[f64], n: usize, d: usize, k: usize, opt: &TmixOptions) -> Result<TmixFit, String> {
    tmix_cancellable(x, n, d, k, opt, None)
}

/// [`tmix`], stopping with [`crate::cancel::CANCELLED`] at the next EM round once `cancel` is set.
pub fn tmix_cancellable(x: &[f64], n: usize, d: usize, k: usize, opt: &TmixOptions, cancel: Option<&AtomicBool>) -> Result<TmixFit, String> {
    check(x, n, d, k, opt)?;
    let log_abs = if opt.transform == Transform::None { 0.0 } else { x.iter().map(|v| v.abs().ln()).sum() };
    let w = Work { x, n, d, log_abs, opt, cancel };
    let mut rng = Rng::new(opt.seed);
    if let Start::Partition(p) = &opt.start {
        if p.len() != n || p.iter().any(|&l| l >= k) {
            return Err(format!("the starting partition must give each of the {n} events a cluster below {k}"));
        }
    }
    let partitions: Vec<Vec<usize>> = match &opt.start {
        Start::RandomPartitions(s) => (0..(*s).max(1)).map(|_| (0..n).map(|_| rng.below(k)).collect()).collect(),
        Start::Partition(p) => vec![p.clone()],
        Start::KMeans => {
            let y = w.transformed(match opt.transform {
                Transform::Estimate { lo, hi } => Some(1.0f64.clamp(lo, hi)),
                Transform::Fixed(l) => Some(l),
                Transform::None => None,
            });
            vec![crate::kmeans::kmeans(&y, n, d, k, 10, 300, opt.seed)?.labels]
        }
    };
    let mut failed = Vec::new();
    // every start that came through its short EM: (log-likelihood, start number from 1, its hard labels)
    let mut ranked: Vec<(f64, usize, Seed)> = match &opt.start {
        Start::Partition(p) => vec![(0.0, 1, Seed::Labels(p.clone()))],
        _ => Vec::new(),
    };
    // the random start-up EMs may run on a seeded subsample (the starts only decide which start wins); KMeans and a
    // given partition are always on the full data.
    let subsample = matches!(opt.start, Start::RandomPartitions(_)).then_some(opt.subsample_starts).flatten().filter(|&s| s >= 2 && s < n);
    let sub_x: Option<Vec<f64>> = match subsample {
        Some(s) => {
            let rows = Rng::new(opt.seed ^ 0xB16B_00B5).choose_sorted(n, s);
            Some(rows.iter().flat_map(|&i| x[i * d..(i + 1) * d].to_vec()).collect())
        }
        None => None,
    };
    if let Some(sx) = &sub_x {
        let s = sx.len() / d;
        let sub_log_abs = if opt.transform == Transform::None { 0.0 } else { sx.iter().map(|v| v.abs().ln()).sum() };
        let sub_w = Work { x: sx, n: s, d, log_abs: sub_log_abs, opt, cancel };
        for (start_no, part) in partitions.iter().enumerate() {
            let sub_part: Vec<usize> = part[..s].to_vec();
            match sub_w.em(&sub_part, k, 1e-3, opt.max_iter) {
                Ok((m, _, _, trace, _, _)) => ranked.push((*trace.last().unwrap_or(&f64::NEG_INFINITY), start_no + 1, Seed::Model(m))),
                Err(e) if e == CANCELLED => return Err(e),
                Err(e) => failed.push(format!("start {}: {e}", start_no + 1)),
            }
        }
    } else {
        for (s, part) in partitions.iter().enumerate().filter(|_| !matches!(opt.start, Start::Partition(_))) {
            match w.em(part, k, 1e-3, opt.max_iter) {
                Ok((_, z, _, trace, _, _)) => {
                    let labels: Vec<usize> = (0..n).map(|i| (0..k).fold(0, |a, g| if z[i * k + g] > z[i * k + a] { g } else { a })).collect();
                    ranked.push((*trace.last().unwrap_or(&f64::NEG_INFINITY), s + 1, Seed::Labels(labels)));
                }
                Err(e) if e == CANCELLED => return Err(e),
                Err(e) => failed.push(format!("start {}: {e}", s + 1)),
            }
        }
    }
    // best likelihood first; a tie keeps the order of the starts (the sort is stable)
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut used = None;
    let mut starts_rejected = 0;
    for (_, no, seed) in ranked {
        let labels = match seed {
            Seed::Labels(l) => l,
            Seed::Model(m) => nearest_labels(x, n, d, &m),
        };
        let mut size = vec![0usize; k];
        for &l in &labels {
            size[l] += 1;
        }
        let run = match size.iter().position(|&c| c == 0) {
            Some(g) => Err(format!("cluster {} of {k} collapsed: no event has it as its nearest cluster after the start; use fewer clusters", g + 1)),
            None => w.em(&labels, k, opt.tol, opt.max_iter),
        };
        match run {
            Ok(r) => {
                used = Some((no, r));
                break;
            }
            Err(e) if e == CANCELLED => return Err(e),
            Err(e) => {
                starts_rejected += 1;
                failed.push(format!("start {no} (final fit): {e}"));
            }
        }
    }
    let (start_used, (model, z, u, trace, converged, iterations)) = used.ok_or_else(|| format!("every start failed: {}", failed.join("; ")))?;
    let ll = *trace.last().unwrap_or(&f64::NEG_INFINITY);
    let n_params = (k - 1) + k * d + k * d * (d + 1) / 2 + usize::from(matches!(opt.transform, Transform::Estimate { .. }));
    let bic = 2.0 * ll - n_params as f64 * (n as f64).ln();
    let labels: Vec<usize> = (0..n).map(|i| (0..k).fold(0, |a, g| if z[i * k + g] > z[i * k + a] { g } else { a })).collect();
    let p = d as f64;
    let u_cutoff = (opt.nu + p) / (opt.nu + p * f_ppf(opt.level, p, opt.nu));
    let outliers = (0..n).map(|i| u[i * k + labels[i]] < u_cutoff).collect();
    Ok(TmixFit {
        k,
        d,
        lambda: model.lambda,
        nu: opt.nu,
        weights: model.pi,
        means: model.mu,
        covariances: model.sigma,
        log_likelihood: ll,
        bic,
        n_params,
        iterations,
        converged,
        trace,
        membership: z,
        labels,
        outliers,
        u_cutoff,
        failed_starts: failed,
        start_used,
        starts_rejected,
        start_subsample: subsample,
    })
}

/// One candidate of a selection: the fit, or why it could not be made.
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub k: usize,
    pub fit: Result<TmixFit, String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Selection {
    pub candidates: Vec<Candidate>,
    /// Index of the chosen candidate: the smallest k whose BIC is within `bic_margin` of the largest converged BIC
    /// (Lo & Gottardo 2012: prefer the smaller model unless the larger raises BIC by more than 10).
    pub chosen: usize,
    /// Index of the largest BIC among converged fits.
    pub best_bic: usize,
}

/// Fit every `k` in `ks` and choose by BIC. Fits that failed or did not converge are kept with their reason and are
/// not eligible; it is an error if none is.
pub fn select(x: &[f64], n: usize, d: usize, ks: &[usize], opt: &TmixOptions, bic_margin: f64) -> Result<Selection, String> {
    select_cancellable(x, n, d, ks, opt, bic_margin, None)
}

/// [`select`], stopping with [`crate::cancel::CANCELLED`] once `cancel` is set.
pub fn select_cancellable(x: &[f64], n: usize, d: usize, ks: &[usize], opt: &TmixOptions, bic_margin: f64, cancel: Option<&AtomicBool>) -> Result<Selection, String> {
    if ks.is_empty() {
        return Err("give at least one number of clusters".into());
    }
    let candidates: Vec<Candidate> = ks.iter().map(|&k| Candidate { k, fit: tmix_cancellable(x, n, d, k, opt, cancel) }).collect();
    crate::cancel::check(cancel)?;
    let ok: Vec<usize> = (0..candidates.len()).filter(|&i| matches!(&candidates[i].fit, Ok(f) if f.converged)).collect();
    let bic = |i: usize| candidates[i].fit.as_ref().map(|f| f.bic).unwrap_or(f64::NEG_INFINITY);
    let best_bic = *ok.iter().max_by(|&&a, &&b| bic(a).total_cmp(&bic(b))).ok_or_else(|| {
        let why: Vec<String> = candidates
            .iter()
            .map(|c| match &c.fit {
                Ok(_) => format!("k = {}: did not converge", c.k),
                Err(e) => format!("k = {}: {e}", c.k),
            })
            .collect();
        format!("no fit converged: {}", why.join("; "))
    })?;
    let chosen = *ok
        .iter()
        .filter(|&&i| bic(i) >= bic(best_bic) - bic_margin)
        .min_by_key(|&&i| candidates[i].k)
        .unwrap_or(&best_bic);
    Ok(Selection { candidates, chosen, best_bic })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn normal(r: &mut Rng) -> f64 {
        let u = r.next_f64().max(1e-300);
        (-2.0 * u.ln()).sqrt() * (std::f64::consts::TAU * r.next_f64()).cos()
    }

    /// Positive, right-skewed data: three clusters, generated symmetric on a log scale and exponentiated (so a
    /// Box-Cox lambda near 0 makes them symmetric again), plus `outliers` far events.
    fn data(per: usize, outliers: usize, seed: u64) -> (Vec<f64>, Vec<usize>, usize) {
        let mut r = Rng::new(seed);
        let centres = [[1.0, 1.0], [3.0, 1.2], [2.0, 3.0]];
        let mut x = Vec::new();
        let mut t = Vec::new();
        for (c, m) in centres.iter().enumerate() {
            for _ in 0..per {
                x.push((m[0] + 0.25 * normal(&mut r)).exp());
                x.push((m[1] + 0.25 * normal(&mut r)).exp());
                t.push(c);
            }
        }
        for _ in 0..outliers {
            x.push(20.0 + 200.0 * r.next_f64());
            x.push(20.0 + 200.0 * r.next_f64());
            t.push(3);
        }
        let n = t.len();
        (x, t, n)
    }

    #[test]
    fn the_likelihood_never_falls_and_the_clusters_are_found() {
        let (x, t, n) = data(300, 15, 1);
        for start in [Start::RandomPartitions(10), Start::KMeans] {
            let fit = tmix(&x, n, 2, 3, &TmixOptions { start: start.clone(), ..Default::default() }).unwrap();
            assert!(fit.converged, "{start:?}");
            for w in fit.trace.windows(2) {
                assert!(w[1] >= w[0] - 1e-9 * w[0].abs(), "{start:?}: log-likelihood fell {} -> {}", w[0], w[1]);
            }
            if start == Start::KMeans {
                // k-means on the untransformed, skewed data spends a centre on the far events and EM stays in that
                // local optimum here (ARI 0.57); the papers' random-partition start is the default for that reason
                continue;
            }
            let truth: Vec<usize> = t[..900].to_vec();
            let ari = crate::cluster::adjusted_rand_index(&fit.labels[..900], &truth);
            assert!(ari > 0.95, "{start:?}: ARI {ari}");
            let lam = fit.lambda.unwrap();
            assert!(lam < 0.3, "{start:?}: lambda {lam} should be near 0 for log-normal clusters");
            // the far events are outliers, and few of the cluster events are (about 10% at level 0.9)
            let far = fit.outliers[900..].iter().filter(|&&o| o).count();
            let inside = fit.outliers[..900].iter().filter(|&&o| o).count() as f64 / 900.0;
            assert_eq!(far, 15, "{start:?}");
            assert!(inside < 0.15, "{start:?}: {inside}");
            // memberships are probabilities
            for i in 0..n {
                let s: f64 = fit.membership[i * 3..(i + 1) * 3].iter().sum();
                assert!((s - 1.0).abs() < 1e-12);
            }
        }
    }

    #[test]
    fn bic_picks_three_clusters() {
        let (x, _, n) = data(250, 0, 2);
        let sel = select(&x, n, 2, &[1, 2, 3, 4, 5], &TmixOptions::default(), 10.0).unwrap();
        assert_eq!(sel.candidates[sel.chosen].k, 3, "{:?}", sel.candidates.iter().map(|c| (c.k, c.fit.as_ref().map(|f| f.bic).map_err(|e| e.clone()))).collect::<Vec<_>>());
    }

    #[test]
    fn outlier_cutoff_matches_the_worked_example() {
        // Lo & Gottardo 2012: nu = 4, p = 5, level 0.9 -> F = 4.051, c = 0.37
        let f = f_ppf(0.9, 5.0, 4.0);
        assert!((f - 4.051).abs() < 1e-3, "{f}");
        assert!(((4.0 + 5.0) / (4.0 + 5.0 * f) - 0.37).abs() < 5e-3);
    }

    #[test]
    fn a_collapsing_cluster_is_reported() {
        // too few events for the number of clusters is refused up front
        let (x, _, _) = data(40, 0, 3);
        let e = tmix(&x[..80], 40, 2, 20, &TmixOptions::default()).unwrap_err();
        assert!(e.contains("too few"), "{e}");
        // 40 events, 12 clusters: random partitions give clusters about 3 events each, below the 3 (= p + 1) a 2-D
        // covariance needs once the weights spread; every start collapses and the error says so
        let e = tmix(&x[..80], 40, 2, 12, &TmixOptions::default()).unwrap_err();
        assert!(e.contains("collapsed"), "{e}");
    }

    /// One population only, so the clusters asked for beyond the first overlap it entirely.
    fn one_population(n: usize, seed: u64) -> Vec<f64> {
        let mut r = Rng::new(seed);
        (0..n * 2).map(|_| (2.0 + 0.4 * normal(&mut r)).exp()).collect()
    }

    #[test]
    fn when_the_best_start_leaves_an_empty_cluster_the_next_one_is_used() {
        // (data, clusters, seed, subsample): the best start leaves a cluster without events, or collapses as the seed
        // of the final EM; before the fallback each of these was an error although other starts were usable
        let cases = [
            (one_population(300, 88), 3, 38, None, "nearest cluster"),
            (one_population(300, 78), 4, 28, None, "nearest cluster"),
            (data(300, 5, 71).0, 5, 21, Some(60), "collapsed"),
        ];
        for (x, k, seed, sub, why) in cases {
            let n = x.len() / 2;
            let o = TmixOptions { subsample_starts: sub, seed, ..Default::default() };
            let fit = tmix(&x, n, 2, k, &o).unwrap();
            assert!(fit.starts_rejected >= 1 && (1..=10).contains(&fit.start_used), "used {}, rejected {}", fit.start_used, fit.starts_rejected);
            let named = fit.failed_starts.iter().filter(|e| e.contains("(final fit)")).count();
            assert_eq!(named, fit.starts_rejected);
            assert!(fit.failed_starts.iter().any(|e| e.contains("(final fit)") && e.contains(why)), "{:?}", fit.failed_starts);
            assert!(!fit.failed_starts.iter().any(|e| e.starts_with(&format!("start {} ", fit.start_used))), "the start used is not a failed one");
            assert_eq!(fit, tmix(&x, n, 2, k, &o).unwrap(), "same seed, same fit");
        }
        // the ordinary case: the best start is used and nothing is rejected
        let (x, _, n) = data(300, 15, 1);
        assert_eq!(tmix(&x, n, 2, 3, &TmixOptions::default()).unwrap().starts_rejected, 0);
    }

    #[test]
    fn it_stops_when_asked() {
        let (x, _, n) = data(100, 5, 4);
        let flag = AtomicBool::new(true);
        for sub in [None, Some(100)] {
            let o = TmixOptions { subsample_starts: sub, ..Default::default() };
            assert_eq!(tmix_cancellable(&x, n, 2, 3, &o, Some(&flag)).unwrap_err(), CANCELLED);
            assert_eq!(select_cancellable(&x, n, 2, &[1, 2], &o, 10.0, Some(&flag)).unwrap_err(), CANCELLED);
        }
    }

    #[test]
    fn bad_input_is_an_error_not_a_panic() {
        let o = TmixOptions::default();
        assert!(tmix(&[], 0, 2, 1, &o).is_err());
        assert!(tmix(&[1.0; 5], 3, 2, 1, &o).unwrap_err().contains("should hold"));
        assert!(tmix(&[1.0, f64::NAN, 2.0, 3.0, 4.0, 5.0], 3, 2, 1, &o).unwrap_err().contains("event 1 marker 2"));
        assert!(tmix(&[1.0, 0.0, 2.0, 3.0, 4.0, 5.0], 3, 2, 1, &o).unwrap_err().contains("exactly 0"));
        assert!(tmix(&[1.0; 6], 3, 2, 0, &o).is_err());
        assert!(tmix(&[1.0; 6], 3, 2, 1, &TmixOptions { transform: Transform::Fixed(-1.0), ..o.clone() }).is_err());
        assert!(tmix(&[1.0; 6], 3, 2, 1, &TmixOptions { level: 1.0, ..o.clone() }).is_err());
        assert!(select(&[1.0; 6], 3, 2, &[], &o, 10.0).is_err());
    }

    #[test]
    fn same_seed_same_fit() {
        let (x, _, n) = data(100, 5, 4);
        let a = tmix(&x, n, 2, 3, &TmixOptions::default()).unwrap();
        assert_eq!(a, tmix(&x, n, 2, 3, &TmixOptions::default()).unwrap());
    }

    #[test]
    fn subsampled_starts_agree_with_full_starts() {
        let (x, t, n) = data(300, 10, 6);
        let full = tmix(&x, n, 2, 3, &TmixOptions { subsample_starts: None, ..Default::default() }).unwrap();
        let sub = tmix(&x, n, 2, 3, &TmixOptions { subsample_starts: Some(500), ..Default::default() }).unwrap();
        assert_eq!(sub.start_subsample, Some(500));
        assert_eq!(full.start_subsample, None);
        let ari = crate::cluster::adjusted_rand_index(&full.labels, &sub.labels);
        assert!(ari > 0.9, "ARI between full and subsampled starts {ari}");
        assert!((sub.log_likelihood - full.log_likelihood).abs() < 0.02 * full.log_likelihood.abs(), "log L {} vs {}", sub.log_likelihood, full.log_likelihood);
        // both find the three true populations
        let truth: Vec<usize> = t[..900].to_vec();
        assert!(crate::cluster::adjusted_rand_index(&sub.labels[..900], &truth) > 0.95);
    }
}
