//! Finite mixture models fitted by EM: Gaussian and multivariate-t components with full, diagonal or tied (one
//! shared) covariance; BIC and ICL to choose the number of components; per-event posteriors and hard labels. One core
//! for automatic gating and cell-type annotation (GateMeClass's positive/negative split of a marker, `annotate`).
//!
//! Written from the textbook equations, clean room:
//! * Gaussian EM: McLachlan & Peel, *Finite Mixture Models* (Wiley 2000), ch. 2-3. The loop follows
//!   scikit-learn's `GaussianMixture` (BSD-3) step for step, so the two can be checked against each other: start from
//!   a k-means assignment, M step, then E step / M step until the mean log-likelihood of the E step changes by less
//!   than `tol`, `reg_covar` added to every covariance's diagonal.
//! * Multivariate t: Peel & McLachlan, "Robust mixture modelling using the t distribution", *Statistics and Computing*
//!   10:339-348 (2000): the ECM algorithm. E step: posteriors `tau_ik` and weights `u_ik = (nu_k + d) / (nu_k +
//!   delta_ik)` (`delta` the squared Mahalanobis distance); CM step 1: `mu_k = sum tau u x / sum tau u`,
//!   `Sigma_k = sum tau u (x - mu)(x - mu)' / sum tau`; CM step 2: `nu_k` the root of
//!   `-psi(nu/2) + ln(nu/2) + 1 + (1/n_k) sum_i tau_ik (ln u_ik - u_ik) + psi((nu_old + d)/2) - ln((nu_old + d)/2) = 0`.
//! * BIC: Schwarz (1978), here in scikit-learn's sign (`-2 log L + p ln n`, lower is better). ICL: Biernacki, Celeux &
//!   Govaert, *IEEE TPAMI* 22:719-725 (2000), the ICL-BIC approximation with the MAP classification:
//!   `ICL = BIC - 2 sum_i ln tau_{i, MAP}` (lower is better), which penalises components that overlap.
//!
//! A fit that cannot be made is an error that says why (a component whose covariance is singular before
//! regularisation, a component left with too little weight to estimate its covariance, non-finite values); it never
//! falls back to another model. The start is a seeded k-means++ assignment ([`crate::kmeans`]), so a fit is
//! reproducible for a given seed.

use crate::bgmm::digamma;
use crate::htest::ln_gamma;
use crate::kmeans::kmeans;
use std::sync::atomic::{AtomicUsize, Ordering};

/// The component distribution.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Family {
    Gaussian,
    /// Multivariate t (heavy tails; robust to outlying events).
    T,
}

/// The shape of the component covariances.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Covariance {
    /// A full covariance per component.
    Full,
    /// A diagonal covariance per component (channels independent within a component).
    Diagonal,
    /// One full covariance shared by every component (in one dimension: equal variances, mclust's "E").
    Tied,
}

/// Degrees of freedom of t components.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Dof {
    /// Each component's `nu` estimated by the ECM step (between [`NU_MIN`] and [`NU_MAX`]).
    Estimated,
    /// The same fixed `nu` for every component.
    Fixed(f64),
}

/// Bounds of an estimated `nu`; a value at [`NU_MAX`] means the data show no heavier tails than a Gaussian's.
pub const NU_MIN: f64 = 0.5;
pub const NU_MAX: f64 = 1000.0;
/// The `nu` an estimated fit starts from.
pub const NU_START: f64 = 30.0;

#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub k: usize,
    pub family: Family,
    pub covariance: Covariance,
    pub dof: Dof,
    pub max_iter: usize,
    /// Convergence: the change of the mean log-likelihood per event between iterations.
    pub tol: f64,
    /// Added to the diagonal of every covariance (keeps them invertible, as scikit-learn).
    pub reg_covar: f64,
    /// k-means starts; the fit with the highest log-likelihood is kept.
    pub n_init: usize,
    pub seed: u64,
}

impl Settings {
    /// scikit-learn's `GaussianMixture` defaults: full covariance, 100 iterations, tol 1e-3, reg_covar 1e-6, one start.
    pub fn gaussian(k: usize, seed: u64) -> Settings {
        Settings { k, family: Family::Gaussian, covariance: Covariance::Full, dof: Dof::Estimated, max_iter: 100, tol: 1e-3, reg_covar: 1e-6, n_init: 1, seed }
    }

    /// The same with t components (their `nu` estimated).
    pub fn t(k: usize, seed: u64) -> Settings {
        Settings { family: Family::T, ..Settings::gaussian(k, seed) }
    }
}

/// Why a mixture could not be fitted.
#[derive(Debug, Clone, PartialEq)]
pub enum FitError {
    /// The data or the settings cannot be fitted (too few events, non-finite values, k = 0 ...).
    Input(String),
    /// A component's covariance (before `reg_covar`) is singular: it holds identical events, or events on a line or
    /// plane. `component` is `None` for a tied covariance.
    Singular { component: Option<usize>, k: usize, weight: f64, iteration: usize },
    /// A component kept too little weight to estimate its covariance (fewer events than it needs).
    Collapsed { component: usize, k: usize, weight: f64, needed: f64, iteration: usize },
    /// The log-likelihood became NaN or infinite.
    NonFinite { iteration: usize },
}

impl std::fmt::Display for FitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FitError::Input(m) => write!(f, "{m}"),
            FitError::Singular { component: Some(c), k, weight, iteration } => write!(
                f,
                "component {} of {k} has a singular covariance at iteration {iteration} (it holds {weight:.1} events' weight, all identical or on a line or plane); use fewer components, diagonal covariance, or look for piled-up values (saturation, zeros)",
                c + 1
            ),
            FitError::Singular { component: None, k, iteration, .. } => {
                write!(f, "the shared covariance of the {k} components is singular at iteration {iteration} (the events lie on a line or plane: a channel is constant or a copy of another)")
            }
            FitError::Collapsed { component, k, weight, needed, iteration } => write!(
                f,
                "component {} of {k} collapsed at iteration {iteration}: it holds {weight:.2} events' weight, fewer than the {needed:.0} its covariance needs; use fewer components or diagonal covariance",
                component + 1
            ),
            FitError::NonFinite { iteration } => write!(f, "the log-likelihood became non-finite at iteration {iteration} (extreme values?)"),
        }
    }
}

/// A fitted mixture: everything needed to give new events their posteriors.
#[derive(Debug, Clone, PartialEq)]
pub struct Mixture {
    pub family: Family,
    pub covariance: Covariance,
    pub k: usize,
    pub d: usize,
    pub weights: Vec<f64>,
    /// `k x d` row-major.
    pub means: Vec<f64>,
    /// `k` row-major `d x d` matrices (diagonal ones hold zeros off the diagonal; a tied fit repeats the same one).
    pub covariances: Vec<Vec<f64>>,
    /// Degrees of freedom per component (t only; empty for Gaussian).
    pub nu: Vec<f64>,
    /// Lower Cholesky factor of each covariance.
    chol: Vec<Vec<f64>>,
    log_det: Vec<f64>,
}

/// A fit and its scores on the events it was fitted to.
#[derive(Debug, Clone, PartialEq)]
pub struct Fit {
    pub model: Mixture,
    /// Total log-likelihood of the fitted events under the final parameters.
    pub log_likelihood: f64,
    pub n: usize,
    pub n_params: usize,
    /// `-2 log L + p ln n` (lower is better).
    pub bic: f64,
    /// `BIC - 2 sum ln tau_{i,MAP}` (lower is better).
    pub icl: f64,
    pub n_iter: usize,
    pub converged: bool,
    /// MAP component of every fitted event (from a last E step, as scikit-learn's `fit_predict`).
    pub labels: Vec<usize>,
    /// Starts that failed (their errors) when `n_init > 1` and another start succeeded.
    pub failed_starts: Vec<String>,
    /// Components whose estimated `nu` stopped at a bound (t only).
    pub nu_at_bound: Vec<usize>,
}

const CHUNK: usize = 4096;

/// `f(start, end)` over fixed chunks of `0..n`, results in chunk order (the same on every machine, whatever its
/// number of threads).
fn par_chunks<T: Send>(n: usize, f: impl Fn(usize, usize) -> T + Sync) -> Vec<T> {
    let chunks = n.div_ceil(CHUNK).max(1);
    let threads = std::thread::available_parallelism().map_or(1, |t| t.get()).min(16).min(chunks).max(1);
    if threads == 1 {
        return (0..chunks).map(|c| f(c * CHUNK, ((c + 1) * CHUNK).min(n))).collect();
    }
    let next = AtomicUsize::new(0);
    let mut out: Vec<Option<T>> = (0..chunks).map(|_| None).collect();
    std::thread::scope(|s| {
        let hs: Vec<_> = (0..threads)
            .map(|_| {
                s.spawn(|| {
                    let mut mine = Vec::new();
                    loop {
                        let c = next.fetch_add(1, Ordering::Relaxed);
                        if c >= chunks {
                            break;
                        }
                        mine.push((c, f(c * CHUNK, ((c + 1) * CHUNK).min(n))));
                    }
                    mine
                })
            })
            .collect();
        for h in hs {
            for (c, v) in h.join().expect("a mixture worker panicked") {
                out[c] = Some(v);
            }
        }
    });
    out.into_iter().map(|o| o.expect("every chunk ran")).collect()
}

/// Lower Cholesky factor; `None` when the matrix is not positive definite. Also returns the smallest pivot squared
/// (the variance left in the last direction).
fn cholesky(a: &[f64], d: usize) -> Option<(Vec<f64>, f64)> {
    let mut l = vec![0.0; d * d];
    let mut min_pivot = f64::INFINITY;
    for i in 0..d {
        for j in 0..=i {
            let s = a[i * d + j] - (0..j).map(|q| l[i * d + q] * l[j * d + q]).sum::<f64>();
            if i == j {
                if !(s > 0.0) || !s.is_finite() {
                    return None;
                }
                min_pivot = min_pivot.min(s);
                l[i * d + i] = s.sqrt();
            } else {
                l[i * d + j] = s / l[j * d + j];
            }
        }
    }
    Some((l, min_pivot))
}

/// Squared Mahalanobis distance `(x - m)' S^-1 (x - m)` with `S = L L'` (forward substitution). `y` is scratch.
#[inline]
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

impl Mixture {
    fn new(family: Family, covariance: Covariance, k: usize, d: usize, weights: Vec<f64>, means: Vec<f64>, covariances: Vec<Vec<f64>>, nu: Vec<f64>, iteration: usize) -> Result<Mixture, FitError> {
        let mut chol = Vec::with_capacity(k);
        let mut log_det = Vec::with_capacity(k);
        for (c, cov) in covariances.iter().enumerate() {
            let (l, _) = cholesky(cov, d).ok_or(FitError::Singular { component: if covariance == Covariance::Tied { None } else { Some(c) }, k, weight: f64::NAN, iteration })?;
            log_det.push(2.0 * (0..d).map(|j| l[j * d + j].ln()).sum::<f64>());
            chol.push(l);
        }
        Ok(Mixture { family, covariance, k, d, weights, means, covariances, nu, chol, log_det })
    }

    /// Number of free parameters (scikit-learn's count, plus one `nu` per t component when estimated).
    pub fn n_params(&self, nu_estimated: bool) -> usize {
        let (k, d) = (self.k, self.d);
        let cov = match self.covariance {
            Covariance::Full => k * d * (d + 1) / 2,
            Covariance::Diagonal => k * d,
            Covariance::Tied => d * (d + 1) / 2,
        };
        cov + k * d + (k - 1) + if self.family == Family::T && nu_estimated { k } else { 0 }
    }

    /// `ln(w_c) + ln f_c(x)` for every component, and the squared Mahalanobis distances.
    #[inline]
    fn weighted_log_prob(&self, row: &[f64], y: &mut [f64], out: &mut [f64], maha: &mut [f64]) {
        let d = self.d as f64;
        let ln2pi = (2.0 * std::f64::consts::PI).ln();
        for c in 0..self.k {
            let m = mahalanobis(row, &self.means[c * self.d..(c + 1) * self.d], &self.chol[c], self.d, y);
            maha[c] = m;
            let lp = match self.family {
                Family::Gaussian => -0.5 * (d * ln2pi + self.log_det[c] + m),
                Family::T => {
                    let nu = self.nu[c];
                    ln_gamma(0.5 * (nu + d)) - ln_gamma(0.5 * nu) - 0.5 * d * (nu * std::f64::consts::PI).ln() - 0.5 * self.log_det[c] - 0.5 * (nu + d) * (m / nu).ln_1p()
                }
            };
            out[c] = self.weights[c].ln() + lp;
        }
    }

    /// E step on `n x d` events: log posteriors (`n x k`), the t weights `u` (`n x k`, empty for Gaussian) and the
    /// total log-likelihood.
    fn e_step(&self, x: &[f64], n: usize) -> (Vec<f64>, Vec<f64>, f64) {
        let (k, d) = (self.k, self.d);
        let t = self.family == Family::T;
        let parts = par_chunks(n, |a, b| {
            let mut lr = vec![0.0; (b - a) * k];
            let mut u = if t { vec![0.0; (b - a) * k] } else { Vec::new() };
            let mut y = vec![0.0; d];
            let mut maha = vec![0.0; k];
            let mut ll = 0.0;
            for i in a..b {
                let r = &mut lr[(i - a) * k..(i - a + 1) * k];
                self.weighted_log_prob(&x[i * d..(i + 1) * d], &mut y, r, &mut maha);
                let mx = r.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
                let lse = mx + r.iter().map(|v| (v - mx).exp()).sum::<f64>().ln();
                r.iter_mut().for_each(|v| *v -= lse);
                ll += lse;
                if t {
                    for c in 0..k {
                        u[(i - a) * k + c] = (self.nu[c] + d as f64) / (self.nu[c] + maha[c]);
                    }
                }
            }
            (lr, u, ll)
        });
        let mut lr = Vec::with_capacity(n * k);
        let mut u = Vec::with_capacity(if t { n * k } else { 0 });
        let mut ll = 0.0;
        for (a, b, c) in parts {
            lr.extend(a);
            u.extend(b);
            ll += c;
        }
        (lr, u, ll)
    }

    /// Posterior probabilities (`n x k`) of events.
    pub fn predict_proba(&self, x: &[f64], n: usize) -> Vec<f64> {
        self.e_step(x, n).0.into_iter().map(f64::exp).collect()
    }

    /// MAP component of every event, and its posterior.
    pub fn predict(&self, x: &[f64], n: usize) -> (Vec<usize>, Vec<f64>) {
        let (lr, _, _) = self.e_step(x, n);
        map_labels(&lr, n, self.k)
    }

    /// Total log-likelihood of events under the model.
    pub fn log_likelihood(&self, x: &[f64], n: usize) -> f64 {
        self.e_step(x, n).2
    }
}

fn map_labels(log_resp: &[f64], n: usize, k: usize) -> (Vec<usize>, Vec<f64>) {
    let mut labels = vec![0; n];
    let mut post = vec![0.0; n];
    for i in 0..n {
        let r = &log_resp[i * k..(i + 1) * k];
        let (best, v) = r.iter().enumerate().fold((0, f64::NEG_INFINITY), |a, (c, &v)| if v > a.1 { (c, v) } else { a });
        labels[i] = best;
        post[i] = v.exp();
    }
    (labels, post)
}

/// The weighted sums of one M step over a chunk: `sum r`, `sum r u`, `sum r u x` per component.
fn first_moments(x: &[f64], d: usize, k: usize, resp: &[f64], u: &[f64], a: usize, b: usize) -> (Vec<f64>, Vec<f64>, Vec<f64>) {
    let mut nk = vec![0.0; k];
    let mut sw = vec![0.0; k];
    let mut sx = vec![0.0; k * d];
    for i in a..b {
        for c in 0..k {
            let r = resp[i * k + c];
            if r == 0.0 {
                continue;
            }
            let w = if u.is_empty() { r } else { r * u[i * k + c] };
            nk[c] += r;
            sw[c] += w;
            for j in 0..d {
                sx[c * d + j] += w * x[i * d + j];
            }
        }
    }
    (nk, sw, sx)
}

/// M step (CM step 1 for t): weights, means and covariances from responsibilities (and t weights `u`). `iteration` is
/// for the error messages.
fn m_step(x: &[f64], n: usize, d: usize, k: usize, resp: &[f64], u: &[f64], family: Family, covariance: Covariance, nu: Vec<f64>, reg: f64, iteration: usize) -> Result<Mixture, FitError> {
    let eps10 = 10.0 * f64::EPSILON;
    let scale = data_scale(x, n, d);
    let parts = par_chunks(n, |a, b| first_moments(x, d, k, resp, u, a, b));
    let (mut nk, mut sw, mut sx) = (vec![eps10; k], vec![eps10; k], vec![0.0; k * d]);
    for (a, b, c) in parts {
        nk.iter_mut().zip(a).for_each(|(p, q)| *p += q);
        sw.iter_mut().zip(b).for_each(|(p, q)| *p += q);
        sx.iter_mut().zip(c).for_each(|(p, q)| *p += q);
    }
    let mut means = vec![0.0; k * d];
    for c in 0..k {
        for j in 0..d {
            means[c * d + j] = sx[c * d + j] / sw[c];
        }
    }
    // the scatter of every component about its mean: sum r u (x - mu)(x - mu)' (upper triangle; only the diagonal
    // for diagonal covariances)
    let diag_only = covariance == Covariance::Diagonal;
    let parts = par_chunks(n, |a, b| {
        let mut s = vec![0.0; k * d * d];
        let mut dx = vec![0.0; d];
        for i in a..b {
            for c in 0..k {
                let r = resp[i * k + c];
                if r == 0.0 {
                    continue;
                }
                let w = if u.is_empty() { r } else { r * u[i * k + c] };
                for j in 0..d {
                    dx[j] = x[i * d + j] - means[c * d + j];
                }
                let sc = &mut s[c * d * d..(c + 1) * d * d];
                for p in 0..d {
                    if diag_only {
                        sc[p * d + p] += w * dx[p] * dx[p];
                    } else {
                        let wp = w * dx[p];
                        for q in p..d {
                            sc[p * d + q] += wp * dx[q];
                        }
                    }
                }
            }
        }
        s
    });
    let mut scatter = vec![0.0; k * d * d];
    for p in parts {
        scatter.iter_mut().zip(p).for_each(|(a, b)| *a += b);
    }
    for c in 0..k {
        for p in 0..d {
            for q in 0..p {
                scatter[c * d * d + p * d + q] = scatter[c * d * d + q * d + p];
            }
        }
    }
    let total: f64 = nk.iter().sum();
    let weights: Vec<f64> = nk.iter().map(|v| v / total).collect();
    // a covariance needs weight: d + 1 events for a full one, 2 for a diagonal one (a tied one pools them all)
    let needed = match covariance {
        Covariance::Full => d as f64 + 1.0,
        Covariance::Diagonal => 2.0,
        Covariance::Tied => 0.0,
    };
    for c in 0..k {
        if nk[c] < needed {
            return Err(FitError::Collapsed { component: c, k, weight: nk[c], needed, iteration });
        }
    }
    let covs: Vec<Vec<f64>> = match covariance {
        Covariance::Tied => {
            let mut s = vec![0.0; d * d];
            for c in 0..k {
                s.iter_mut().zip(&scatter[c * d * d..(c + 1) * d * d]).for_each(|(a, b)| *a += b);
            }
            s.iter_mut().for_each(|v| *v /= total);
            check_singular(&s, d, scale, None, k, total, iteration)?;
            for j in 0..d {
                s[j * d + j] += reg;
            }
            vec![s; k]
        }
        _ => (0..k)
            .map(|c| {
                let mut s: Vec<f64> = scatter[c * d * d..(c + 1) * d * d].iter().map(|v| v / nk[c]).collect();
                check_singular(&s, d, scale, Some(c), k, nk[c], iteration)?;
                for j in 0..d {
                    s[j * d + j] += reg;
                }
                Ok(s)
            })
            .collect::<Result<_, FitError>>()?,
    };
    Mixture::new(family, covariance, k, d, weights, means, covs, nu, iteration)
}

/// A covariance (before regularisation) is singular when it has no Cholesky factor, or a direction whose variance is
/// below 1e-12 of the larger of its own largest variance and the data's (identical events, or events on a line or
/// plane). The data's variance matters in one dimension, where a component's only variance is also its largest.
fn check_singular(s: &[f64], d: usize, data_scale: f64, component: Option<usize>, k: usize, weight: f64, iteration: usize) -> Result<(), FitError> {
    let own = (0..d).map(|j| s[j * d + j]).fold(0.0, f64::max);
    let scale = own.max(data_scale);
    let ok = own > 0.0 && cholesky(s, d).is_some_and(|(_, p)| p > 1e-12 * scale);
    if ok {
        Ok(())
    } else {
        Err(FitError::Singular { component, k, weight, iteration })
    }
}

/// The largest per-dimension variance of the data (the scale `check_singular` compares against).
fn data_scale(x: &[f64], n: usize, d: usize) -> f64 {
    (0..d)
        .map(|j| {
            let mu = (0..n).map(|i| x[i * d + j]).sum::<f64>() / n as f64;
            (0..n).map(|i| (x[i * d + j] - mu).powi(2)).sum::<f64>() / n as f64
        })
        .fold(0.0, f64::max)
}

/// CM step 2 (Peel & McLachlan 2000): each component's `nu` from the posteriors and the `u` of the E step made with
/// `nu_old`. Bisection on `ln nu` inside [`NU_MIN`, `NU_MAX`]; returns the new values and the components stopped at a
/// bound.
fn update_nu(resp: &[f64], u: &[f64], n: usize, k: usize, d: usize, nu_old: &[f64]) -> (Vec<f64>, Vec<usize>) {
    let mut out = Vec::with_capacity(k);
    let mut at_bound = Vec::new();
    for c in 0..k {
        let (mut nk, mut s) = (0.0, 0.0);
        for i in 0..n {
            let r = resp[i * k + c];
            if r > 0.0 {
                let ui = u[i * k + c];
                nk += r;
                s += r * (ui.ln() - ui);
            }
        }
        let half = 0.5 * (nu_old[c] + d as f64);
        let constant = 1.0 + s / nk.max(f64::MIN_POSITIVE) + digamma(half) - half.ln();
        // f(nu) = -psi(nu/2) + ln(nu/2) + constant decreases from +inf to `constant` (< 0)
        let f = |nu: f64| -digamma(0.5 * nu) + (0.5 * nu).ln() + constant;
        let nu = if f(NU_MAX) >= 0.0 {
            at_bound.push(c);
            NU_MAX
        } else if f(NU_MIN) <= 0.0 {
            at_bound.push(c);
            NU_MIN
        } else {
            let (mut lo, mut hi) = (NU_MIN.ln(), NU_MAX.ln());
            for _ in 0..100 {
                let mid = 0.5 * (lo + hi);
                if f(mid.exp()) > 0.0 {
                    lo = mid;
                } else {
                    hi = mid;
                }
                if hi - lo < 1e-12 {
                    break;
                }
            }
            (0.5 * (lo + hi)).exp()
        };
        out.push(nu);
    }
    (out, at_bound)
}

fn check_input(x: &[f64], n: usize, d: usize, s: &Settings) -> Result<(), FitError> {
    if d == 0 || x.len() != n * d {
        return Err(FitError::Input(format!("a mixture needs an n x d matrix ({} values for {n} x {d})", x.len())));
    }
    if s.k == 0 {
        return Err(FitError::Input("a mixture needs at least one component".into()));
    }
    if n < 2 * s.k.max(1) || n < 2 {
        return Err(FitError::Input(format!("{n} events are too few for {} components", s.k)));
    }
    if x.iter().any(|v| !v.is_finite()) {
        return Err(FitError::Input("the events hold NaN or infinite values".into()));
    }
    if let (Family::T, Dof::Fixed(nu)) = (s.family, s.dof) {
        if !(nu > 0.0) || !nu.is_finite() {
            return Err(FitError::Input(format!("a fixed nu must be positive and finite, not {nu}")));
        }
    }
    if !(s.reg_covar >= 0.0) || !(s.tol > 0.0) {
        return Err(FitError::Input("reg_covar must be >= 0 and tol > 0".into()));
    }
    Ok(())
}

/// Fit from a given start (one component per event, `< k`): the start's M step, then EM. This is how the port is
/// checked against scikit-learn from its own k-means start.
pub fn fit_from_labels(x: &[f64], n: usize, d: usize, start: &[usize], s: &Settings) -> Result<Fit, FitError> {
    check_input(x, n, d, s)?;
    let k = s.k;
    if start.len() != n || start.iter().any(|&c| c >= k) {
        return Err(FitError::Input("a start label per event, each below k, is needed".into()));
    }
    let mut resp = vec![0.0; n * k];
    for (i, &c) in start.iter().enumerate() {
        resp[i * k + c] = 1.0;
    }
    let mut nu: Vec<f64> = match (s.family, s.dof) {
        (Family::Gaussian, _) => vec![],
        (Family::T, Dof::Fixed(v)) => vec![v; k],
        (Family::T, Dof::Estimated) => vec![NU_START; k],
    };
    let estimate_nu = s.family == Family::T && s.dof == Dof::Estimated;
    let mut model = m_step(x, n, d, k, &resp, &[], s.family, s.covariance, nu.clone(), s.reg_covar, 0)?;
    let (mut lower_bound, mut converged, mut n_iter) = (f64::NEG_INFINITY, false, 0);
    let mut at_bound = Vec::new();
    for it in 1..=s.max_iter.max(1) {
        crate::cancel::here();
        n_iter = it;
        let prev = lower_bound;
        let (log_resp, u, ll) = model.e_step(x, n);
        if !ll.is_finite() {
            return Err(FitError::NonFinite { iteration: it });
        }
        let r: Vec<f64> = log_resp.iter().map(|v| v.exp()).collect();
        if estimate_nu {
            let (v, b) = update_nu(&r, &u, n, k, d, &nu);
            nu = v;
            at_bound = b;
        }
        model = m_step(x, n, d, k, &r, &u, s.family, s.covariance, nu.clone(), s.reg_covar, it)?;
        lower_bound = ll / n as f64;
        if (lower_bound - prev).abs() < s.tol {
            converged = true;
            break;
        }
    }
    // a last E step: labels and the log-likelihood under the final parameters
    let (log_resp, _, ll) = model.e_step(x, n);
    if !ll.is_finite() {
        return Err(FitError::NonFinite { iteration: n_iter });
    }
    let (labels, post) = map_labels(&log_resp, n, k);
    let n_params = model.n_params(estimate_nu);
    let bic = -2.0 * ll + n_params as f64 * (n as f64).ln();
    let icl = bic - 2.0 * post.iter().map(|p| p.max(f64::MIN_POSITIVE).ln()).sum::<f64>();
    Ok(Fit { model, log_likelihood: ll, n, n_params, bic, icl, n_iter, converged, labels, failed_starts: vec![], nu_at_bound: at_bound })
}

/// Fit with `n_init` seeded k-means++ starts; the one with the highest log-likelihood is kept. Starts that fail are
/// listed in [`Fit::failed_starts`]; when every start fails, the first one's error is returned.
pub fn fit(x: &[f64], n: usize, d: usize, s: &Settings) -> Result<Fit, FitError> {
    check_input(x, n, d, s)?;
    let mut best: Option<Fit> = None;
    let mut failures: Vec<FitError> = Vec::new();
    for start in 0..s.n_init.max(1) {
        let seed = s.seed.wrapping_add((start as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let km = kmeans(x, n, d, s.k, 1, 300, seed).map_err(FitError::Input)?;
        match fit_from_labels(x, n, d, &km.labels, s) {
            Ok(f) => {
                if best.as_ref().map_or(true, |b| f.log_likelihood > b.log_likelihood) {
                    best = Some(f);
                }
            }
            Err(e) => failures.push(e),
        }
    }
    match best {
        Some(mut f) => {
            f.failed_starts = failures.iter().map(|e| e.to_string()).collect();
            Ok(f)
        }
        None => Err(failures.remove(0)),
    }
}

/// Which criterion chooses the number of components.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Criterion {
    Bic,
    Icl,
}

/// One number of components tried.
#[derive(Debug, Clone)]
pub struct Candidate {
    pub k: usize,
    pub result: Result<Fit, FitError>,
}

#[derive(Debug, Clone)]
pub struct Selection {
    pub candidates: Vec<Candidate>,
    /// Index into `candidates` of the lowest BIC / ICL among the fits that succeeded.
    pub best_bic: usize,
    pub best_icl: usize,
}

impl Selection {
    pub fn best(&self, c: Criterion) -> &Fit {
        let i = match c {
            Criterion::Bic => self.best_bic,
            Criterion::Icl => self.best_icl,
        };
        self.candidates[i].result.as_ref().expect("the best candidate is a fit")
    }
}

/// Fit every `k` in `ks` with `base`'s other settings and choose by BIC and by ICL. A `k` whose fit fails stays in
/// the list with its error (and is not chosen); when every `k` fails, the error names each.
pub fn select(x: &[f64], n: usize, d: usize, ks: &[usize], base: &Settings) -> Result<Selection, String> {
    if ks.is_empty() {
        return Err("no numbers of components to try".into());
    }
    let candidates: Vec<Candidate> = ks.iter().map(|&k| Candidate { k, result: fit(x, n, d, &Settings { k, ..base.clone() }) }).collect();
    let pick = |score: fn(&Fit) -> f64| {
        candidates.iter().enumerate().filter_map(|(i, c)| c.result.as_ref().ok().map(|f| (i, score(f)))).fold(None, |a: Option<(usize, f64)>, (i, v)| if a.map_or(true, |(_, b)| v < b) { Some((i, v)) } else { a }).map(|p| p.0)
    };
    match (pick(|f| f.bic), pick(|f| f.icl)) {
        (Some(best_bic), Some(best_icl)) => Ok(Selection { candidates, best_bic, best_icl }),
        _ => Err(format!(
            "no number of components could be fitted: {}",
            candidates.iter().map(|c| format!("k = {}: {}", c.k, c.result.as_ref().err().map(|e| e.to_string()).unwrap_or_default())).collect::<Vec<_>>().join("; ")
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    fn normal(r: &mut Rng) -> f64 {
        // Box-Muller
        let (u, v) = (r.next_f64().max(1e-300), r.next_f64());
        (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
    }

    fn two_blobs(seed: u64, n_each: usize) -> Vec<f64> {
        let mut r = Rng::new(seed);
        let mut v = Vec::new();
        for (cx, cy) in [(0.0, 0.0), (6.0, 3.0)] {
            for _ in 0..n_each {
                v.push(cx + normal(&mut r));
                v.push(cy + 0.5 * normal(&mut r));
            }
        }
        v
    }

    #[test]
    fn two_gaussian_blobs_are_found_with_every_covariance_shape() {
        let x = two_blobs(3, 400);
        for cov in [Covariance::Full, Covariance::Diagonal, Covariance::Tied] {
            let f = fit(&x, 800, 2, &Settings { covariance: cov, ..Settings::gaussian(2, 1) }).unwrap();
            assert!(f.converged, "{cov:?}");
            let first = f.labels[0];
            let wrong = f.labels[..400].iter().filter(|&&l| l != first).count() + f.labels[400..].iter().filter(|&&l| l == first).count();
            assert!(wrong <= 4, "{cov:?}: {wrong} misplaced");
            assert!((f.model.weights[0] - 0.5).abs() < 0.02);
            // the covariance shapes have their own number of parameters
            let p = match cov {
                Covariance::Full => 2 * 3 + 4 + 1,
                Covariance::Diagonal => 2 * 2 + 4 + 1,
                Covariance::Tied => 3 + 4 + 1,
            };
            assert_eq!(f.n_params, p);
        }
    }

    #[test]
    fn bic_and_icl_choose_two_components_for_two_blobs() {
        let x = two_blobs(5, 300);
        let s = select(&x, 600, 2, &[1, 2, 3, 4], &Settings::gaussian(1, 2)).unwrap();
        assert_eq!(s.candidates[s.best_bic].k, 2);
        assert_eq!(s.candidates[s.best_icl].k, 2);
        // ICL is BIC plus the entropy of the classification: never below it
        for c in &s.candidates {
            let f = c.result.as_ref().unwrap();
            assert!(f.icl >= f.bic - 1e-9);
        }
    }

    #[test]
    fn t_components_resist_outliers_and_estimate_heavy_tails() {
        // two blobs plus 5% scattered outliers: the t fit keeps the blob centres where they are
        let mut x = two_blobs(7, 300);
        let mut r = Rng::new(8);
        for _ in 0..30 {
            x.push(-20.0 + 40.0 * r.next_f64());
            x.push(-20.0 + 40.0 * r.next_f64());
        }
        let n = x.len() / 2;
        let f = fit(&x, n, 2, &Settings { n_init: 3, ..Settings::t(2, 1) }).unwrap();
        let mut centres: Vec<(f64, f64)> = (0..2).map(|c| (f.model.means[2 * c], f.model.means[2 * c + 1])).collect();
        centres.sort_by(|a, b| a.0.total_cmp(&b.0));
        assert!((centres[0].0).abs() < 0.25 && (centres[0].1).abs() < 0.25, "{centres:?}");
        assert!((centres[1].0 - 6.0).abs() < 0.25 && (centres[1].1 - 3.0).abs() < 0.25, "{centres:?}");
        assert!(f.model.nu.iter().all(|&v| v < 20.0), "outliers make the tails heavy: nu {:?}", f.model.nu);
        // a log-likelihood that only grows: ECM is monotone
        let mut prev = f64::NEG_INFINITY;
        for it in [1, 2, 3, 5, 8, 13, 30] {
            let g = fit(&x, n, 2, &Settings { max_iter: it, tol: 1e-300, ..Settings::t(2, 1) }).unwrap();
            assert!(g.log_likelihood >= prev - 1e-6, "iteration {it}: {} < {prev}", g.log_likelihood);
            prev = g.log_likelihood;
        }
    }

    #[test]
    fn a_fixed_nu_is_kept_and_a_large_one_approaches_the_gaussian() {
        let x = two_blobs(9, 200);
        let g = fit(&x, 400, 2, &Settings { tol: 1e-10, max_iter: 500, ..Settings::gaussian(2, 3) }).unwrap();
        let t = fit(&x, 400, 2, &Settings { tol: 1e-10, max_iter: 500, dof: Dof::Fixed(1e6), ..Settings::t(2, 3) }).unwrap();
        assert!(t.model.nu.iter().all(|&v| v == 1e6));
        assert_eq!(t.n_params, g.n_params, "a fixed nu is not a parameter");
        assert!((t.log_likelihood - g.log_likelihood).abs() < 1e-3 * g.log_likelihood.abs(), "{} vs {}", t.log_likelihood, g.log_likelihood);
    }

    #[test]
    fn a_singular_covariance_is_an_error_that_says_so() {
        // a second channel that is an exact copy of the first: no full covariance exists
        let mut r = Rng::new(4);
        let mut x = Vec::new();
        for i in 0..200 {
            let v = normal(&mut r) + if i < 100 { 0.0 } else { 5.0 };
            x.push(v);
            x.push(2.0 * v);
        }
        let e = fit(&x, 200, 2, &Settings::gaussian(2, 1)).unwrap_err();
        assert!(matches!(e, FitError::Singular { .. }), "{e:?}");
        assert!(e.to_string().contains("singular"), "{e}");
        let e = fit(&x, 200, 2, &Settings { covariance: Covariance::Tied, ..Settings::gaussian(2, 1) }).unwrap_err();
        assert!(matches!(e, FitError::Singular { component: None, .. }), "{e:?}");
        // identical events piled up in one dimension
        let mut y: Vec<f64> = (0..100).map(|_| 3.0).collect();
        y.extend((0..100).map(|_| normal(&mut r)));
        let e = fit(&y, 200, 1, &Settings::gaussian(2, 1)).unwrap_err();
        assert!(e.to_string().contains("singular"), "{e}");
        // and bad input
        assert!(matches!(fit(&[1.0, f64::NAN, 2.0, 3.0], 4, 1, &Settings::gaussian(1, 1)), Err(FitError::Input(_))));
        assert!(matches!(fit(&[1.0, 2.0, 3.0], 3, 1, &Settings::gaussian(2, 1)), Err(FitError::Input(_))));
    }

    #[test]
    fn the_same_seed_gives_the_same_fit() {
        let x = two_blobs(11, 500);
        let a = fit(&x, 1000, 2, &Settings { n_init: 2, ..Settings::t(3, 5) }).unwrap();
        let b = fit(&x, 1000, 2, &Settings { n_init: 2, ..Settings::t(3, 5) }).unwrap();
        assert_eq!(a, b);
        // and prediction on new events agrees with the fit's own labels
        let (labels, post) = a.model.predict(&x, 1000);
        assert_eq!(labels, a.labels);
        assert!(post.iter().all(|p| (0.0..=1.0 + 1e-12).contains(p)));
        let proba = a.model.predict_proba(&x[..20], 10);
        for i in 0..10 {
            assert!((proba[i * 3..i * 3 + 3].iter().sum::<f64>() - 1.0).abs() < 1e-12);
        }
    }
}
