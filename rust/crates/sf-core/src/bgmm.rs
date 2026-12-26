//! Variational Bayesian Gaussian mixture with a Dirichlet-process prior on the weights and full covariances: the
//! model the old engine ran as "Bayesian" clustering (`sklearn.mixture.BayesianGaussianMixture(
//! weight_concentration_prior_type="dirichlet_process", reg_covar=1e-4, max_iter=200)`), ported from scikit-learn
//! 1.9 (`mixture/_bayesian_mixture.py`, `_base.py`, `_gaussian_mixture.py`; BSD-3-Clause, Copyright (c) the
//! scikit-learn developers). The equations follow Bishop, Pattern Recognition and Machine Learning, ch. 10, with
//! scikit-learn's normalisation of the covariances.
//!
//! More components are offered than needed; the Dirichlet process gives the unneeded ones almost no weight, so the
//! number of clusters is found rather than set. Every event also gets the probability of its cluster (confidence).
//! The start is a k-means assignment; scikit-learn's own k-means start can be given instead ([`bgmm_from_labels`]),
//! which is how the port is checked against it.

use crate::htest::ln_gamma;
use crate::kmeans::kmeans;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BgmmParams {
    pub n_components: usize,
    pub max_iter: usize,
    pub tol: f64,
    pub reg_covar: f64,
    /// Dirichlet-process concentration; `None` = 1 / n_components (scikit-learn's default).
    pub weight_concentration_prior: Option<f64>,
    /// Number of k-means starts; the fit with the highest lower bound is kept (scikit-learn's `n_init`).
    pub n_init: usize,
    pub seed: u64,
}

impl BgmmParams {
    /// The old engine's settings for `k` clusters asked for: `min(2k, max(2, n / 20))` components, 200 iterations,
    /// reg_covar 1e-4, scikit-learn's tol 1e-3.
    pub fn engine(k: usize, n: usize, seed: u64) -> BgmmParams {
        BgmmParams { n_components: (2 * k).min((n / 20).max(2)), max_iter: 200, tol: 1e-3, reg_covar: 1e-4, weight_concentration_prior: None, n_init: 1, seed }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct BgmmResult {
    /// Cluster of every event, numbered 0.. over the components that hold at least one event (others are dropped).
    pub labels: Vec<usize>,
    pub n_clusters: usize,
    /// Each event's probability of belonging to its cluster.
    pub confidence: Vec<f64>,
    pub lower_bound: f64,
    pub n_iter: usize,
    pub converged: bool,
}

/// `psi(x)` for `x > 0`: recurrence up to 6, then the asymptotic series.
pub fn digamma(mut x: f64) -> f64 {
    let mut r = 0.0;
    while x < 10.0 {
        r -= 1.0 / x;
        x += 1.0;
    }
    let f = 1.0 / (x * x);
    r + x.ln() - 0.5 / x - f * (1.0 / 12.0 - f * (1.0 / 120.0 - f * (1.0 / 252.0 - f * (1.0 / 240.0 - f * (1.0 / 132.0)))))
}

/// Lower Cholesky factor of a symmetric `d x d` matrix; `None` when it is not positive definite.
fn cholesky(a: &[f64], d: usize) -> Option<Vec<f64>> {
    let mut l = vec![0.0; d * d];
    for i in 0..d {
        for j in 0..=i {
            let s: f64 = a[i * d + j] - (0..j).map(|k| l[i * d + k] * l[j * d + k]).sum::<f64>();
            if i == j {
                if !(s > 0.0) {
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

/// scikit-learn's precision Cholesky: `inv(L)^T` (upper triangular), with `L` the lower Cholesky of the covariance.
fn precision_cholesky(cov: &[f64], d: usize) -> Option<Vec<f64>> {
    let l = cholesky(cov, d)?;
    // inv(L) by forward substitution, column by column
    let mut inv = vec![0.0; d * d];
    for c in 0..d {
        for i in 0..d {
            let mut s = if i == c { 1.0 } else { 0.0 };
            for k in 0..i {
                s -= l[i * d + k] * inv[k * d + c];
            }
            inv[i * d + c] = s / l[i * d + i];
        }
    }
    let mut out = vec![0.0; d * d];
    for i in 0..d {
        for j in 0..d {
            out[i * d + j] = inv[j * d + i];
        }
    }
    Some(out)
}

struct Model {
    k: usize,
    d: usize,
    wc0: Vec<f64>,
    wc1: Vec<f64>,
    mean_precision: Vec<f64>,
    means: Vec<f64>,
    dof: Vec<f64>,
    prec_chol: Vec<Vec<f64>>,
}

struct Priors {
    wcp: f64,
    mean_precision: f64,
    mean: Vec<f64>,
    dof: f64,
    cov: Vec<f64>,
}

const FAILED: &str = "the Bayesian mixture failed: a component has an ill-defined covariance (collapsed or too few events); try fewer clusters or scale the markers";

/// M step: the variational parameters from responsibilities `resp` (`n x k`).
fn m_step(x: &[f64], n: usize, d: usize, resp: &[f64], k: usize, pr: &Priors, reg: f64) -> Result<Model, String> {
    let eps10 = 10.0 * f64::EPSILON;
    let nk: Vec<f64> = (0..k).map(|c| (0..n).map(|i| resp[i * k + c]).sum::<f64>() + eps10).collect();
    let mut xk = vec![0.0; k * d];
    for i in 0..n {
        for c in 0..k {
            let r = resp[i * k + c];
            if r != 0.0 {
                for j in 0..d {
                    xk[c * d + j] += r * x[i * d + j];
                }
            }
        }
    }
    for c in 0..k {
        for j in 0..d {
            xk[c * d + j] /= nk[c];
        }
    }
    // weights: Beta(1 + nk, prior + sum of the later components' nk)
    let wc0: Vec<f64> = nk.iter().map(|v| 1.0 + v).collect();
    let mut wc1 = vec![0.0; k];
    let mut tail = 0.0;
    for c in (0..k).rev() {
        wc1[c] = pr.wcp + tail;
        tail += nk[c];
    }
    let mean_precision: Vec<f64> = nk.iter().map(|v| pr.mean_precision + v).collect();
    let mut means = vec![0.0; k * d];
    for c in 0..k {
        for j in 0..d {
            means[c * d + j] = (pr.mean_precision * pr.mean[j] + nk[c] * xk[c * d + j]) / mean_precision[c];
        }
    }
    let dof: Vec<f64> = nk.iter().map(|v| pr.dof + v).collect();
    let mut prec_chol = Vec::with_capacity(k);
    for c in 0..k {
        // sk: the responsibility-weighted covariance (+ reg_covar on the diagonal)
        let mut sk = vec![0.0; d * d];
        for i in 0..n {
            let r = resp[i * k + c];
            if r == 0.0 {
                continue;
            }
            for a in 0..d {
                let da = x[i * d + a] - xk[c * d + a];
                for b in a..d {
                    sk[a * d + b] += r * da * (x[i * d + b] - xk[c * d + b]);
                }
            }
        }
        for a in 0..d {
            for b in a..d {
                sk[a * d + b] /= nk[c];
                sk[b * d + a] = sk[a * d + b];
            }
            sk[a * d + a] += reg;
        }
        let mut cov = vec![0.0; d * d];
        for a in 0..d {
            for b in 0..d {
                let da = xk[c * d + a] - pr.mean[a];
                let db = xk[c * d + b] - pr.mean[b];
                cov[a * d + b] = (pr.cov[a * d + b] + nk[c] * sk[a * d + b] + nk[c] * pr.mean_precision / mean_precision[c] * da * db) / dof[c];
            }
        }
        prec_chol.push(precision_cholesky(&cov, d).ok_or(FAILED)?);
    }
    Ok(Model { k, d, wc0, wc1, mean_precision, means, dof, prec_chol })
}

/// E step: log responsibilities (`n x k`).
fn e_step(x: &[f64], n: usize, m: &Model) -> Vec<f64> {
    let (k, d) = (m.k, m.d);
    // E[log pi] under the stick-breaking prior
    let mut log_w = vec![0.0; k];
    let mut acc = 0.0;
    for c in 0..k {
        let ds = digamma(m.wc0[c] + m.wc1[c]);
        log_w[c] = digamma(m.wc0[c]) - ds + acc;
        acc += digamma(m.wc1[c]) - ds;
    }
    let ln2pi = (2.0 * std::f64::consts::PI).ln();
    let mut per_c = vec![0.0; k];
    for c in 0..k {
        let log_det: f64 = (0..d).map(|j| m.prec_chol[c][j * d + j].ln()).sum();
        let log_lambda = d as f64 * 2f64.ln() + (0..d).map(|i| digamma(0.5 * (m.dof[c] - i as f64))).sum::<f64>();
        // everything of log_prob except the -0.5 * sum(y^2) term
        per_c[c] = -0.5 * d as f64 * ln2pi + log_det - 0.5 * d as f64 * m.dof[c].ln() + 0.5 * (log_lambda - d as f64 / m.mean_precision[c]) + log_w[c];
    }
    let mut out = vec![0.0; n * k];
    let mut y = vec![0.0; d];
    for i in 0..n {
        let row = &x[i * d..(i + 1) * d];
        for c in 0..k {
            let pc = &m.prec_chol[c];
            // y = (x - mu) @ prec_chol
            for (b, yb) in y.iter_mut().enumerate() {
                *yb = (0..d).map(|a| (row[a] - m.means[c * d + a]) * pc[a * d + b]).sum();
            }
            out[i * k + c] = per_c[c] - 0.5 * y.iter().map(|v| v * v).sum::<f64>();
        }
        // normalise in log space
        let r = &mut out[i * k..(i + 1) * k];
        let mx = r.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
        let lse = mx + r.iter().map(|v| (v - mx).exp()).sum::<f64>().ln();
        r.iter_mut().for_each(|v| *v -= lse);
    }
    out
}

fn lower_bound(log_resp: &[f64], m: &Model) -> f64 {
    let (k, d) = (m.k, m.d);
    let entropy: f64 = log_resp.iter().map(|&l| { let r = l.exp(); if r > 0.0 { r * l } else { 0.0 } }).sum();
    let mut log_wishart = 0.0;
    for c in 0..k {
        let log_det = (0..d).map(|j| m.prec_chol[c][j * d + j].ln()).sum::<f64>() - 0.5 * d as f64 * m.dof[c].ln();
        let gl: f64 = (0..d).map(|i| ln_gamma(0.5 * (m.dof[c] - i as f64))).sum();
        log_wishart += -(m.dof[c] * log_det + m.dof[c] * d as f64 * 0.5 * 2f64.ln() + gl);
    }
    let log_norm_weight: f64 = -(0..k).map(|c| ln_gamma(m.wc0[c]) + ln_gamma(m.wc1[c]) - ln_gamma(m.wc0[c] + m.wc1[c])).sum::<f64>();
    -entropy - log_wishart - log_norm_weight - 0.5 * d as f64 * m.mean_precision.iter().map(|v| v.ln()).sum::<f64>()
}

/// Fit with a k-means start (seeded) and label every event.
pub fn bayesian_gmm(x: &[f64], n: usize, d: usize, p: &BgmmParams) -> Result<BgmmResult, String> {
    if p.n_components < 1 || n < p.n_components.max(2) {
        return Err(format!("the Bayesian mixture needs at least {} events", p.n_components.max(2)));
    }
    // each start is a k-means with its own seed; the fit with the highest lower bound wins (scikit-learn's n_init)
    let mut best: Option<BgmmResult> = None;
    for s in 0..p.n_init.max(1) {
        let seed = p.seed.wrapping_add((s as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let km = kmeans(x, n, d, p.n_components, 1, 300, seed)?;
        let r = bgmm_from_labels(x, n, d, &km.labels, p)?;
        if best.as_ref().map_or(true, |b| r.lower_bound > b.lower_bound) {
            best = Some(r);
        }
    }
    Ok(best.expect("at least one start"))
}

/// Fit from a given starting assignment (one component per event, `< n_components`).
pub fn bgmm_from_labels(x: &[f64], n: usize, d: usize, start: &[usize], p: &BgmmParams) -> Result<BgmmResult, String> {
    let k = p.n_components;
    if x.len() != n * d || start.len() != n || n < 2 || d == 0 || k == 0 {
        return Err("the Bayesian mixture needs an n x d matrix and a start label per event".into());
    }
    if x.iter().any(|v| !v.is_finite()) {
        return Err("the Bayesian mixture needs finite values".into());
    }
    if p.weight_concentration_prior.is_some_and(|w| !(w > 0.0 && w.is_finite())) {
        return Err("the weight concentration prior must be a positive number".into());
    }
    // priors (scikit-learn's defaults): mean = data mean, covariance = data covariance (ddof 1), dof = d
    let mean: Vec<f64> = (0..d).map(|j| (0..n).map(|i| x[i * d + j]).sum::<f64>() / n as f64).collect();
    let mut cov = vec![0.0; d * d];
    for i in 0..n {
        for a in 0..d {
            for b in a..d {
                cov[a * d + b] += (x[i * d + a] - mean[a]) * (x[i * d + b] - mean[b]);
            }
        }
    }
    for a in 0..d {
        for b in a..d {
            cov[a * d + b] /= (n - 1) as f64;
            cov[b * d + a] = cov[a * d + b];
        }
    }
    let pr = Priors { wcp: p.weight_concentration_prior.unwrap_or(1.0 / k as f64), mean_precision: 1.0, mean, dof: d as f64, cov };
    let mut resp = vec![0.0; n * k];
    for (i, &c) in start.iter().enumerate() {
        if c >= k {
            return Err("a start label is not a component".into());
        }
        resp[i * k + c] = 1.0;
    }
    let mut model = m_step(x, n, d, &resp, k, &pr, p.reg_covar)?;
    let (mut lb, mut converged, mut n_iter) = (f64::NEG_INFINITY, false, 0);
    for it in 1..=p.max_iter {
        crate::cancel::here();
        n_iter = it;
        let prev = lb;
        let log_resp = e_step(x, n, &model);
        let r: Vec<f64> = log_resp.iter().map(|v| v.exp()).collect();
        model = m_step(x, n, d, &r, k, &pr, p.reg_covar)?;
        lb = lower_bound(&log_resp, &model);
        if (lb - prev).abs() < p.tol {
            converged = true;
            break;
        }
    }
    // final E step, as scikit-learn's fit_predict
    let log_resp = e_step(x, n, &model);
    let mut raw = vec![0usize; n];
    let mut confidence = vec![0.0; n];
    for i in 0..n {
        let r = &log_resp[i * k..(i + 1) * k];
        let (best, v) = r.iter().enumerate().fold((0, f64::NEG_INFINITY), |a, (c, &v)| if v > a.1 { (c, v) } else { a });
        raw[i] = best;
        confidence[i] = v.exp();
    }
    // number the components that hold events 0.. in component order (the engine's remap)
    let mut used: Vec<usize> = raw.clone();
    used.sort_unstable();
    used.dedup();
    let labels = raw.iter().map(|c| used.binary_search(c).unwrap()).collect();
    Ok(BgmmResult { labels, n_clusters: used.len(), confidence, lower_bound: lb, n_iter, converged })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_precision_cholesky_inverts_the_covariance() {
        let cov = [4.0, 1.2, 0.5, 1.2, 3.0, -0.4, 0.5, -0.4, 2.0];
        let p = precision_cholesky(&cov, 3).unwrap();
        // P = prec_chol @ prec_chol^T must be inv(cov)
        let mut pm = [0.0; 9];
        for i in 0..3 {
            for j in 0..3 {
                pm[i * 3 + j] = (0..3).map(|k| p[i * 3 + k] * p[j * 3 + k]).sum();
            }
        }
        for i in 0..3 {
            for j in 0..3 {
                let v: f64 = (0..3).map(|k| pm[i * 3 + k] * cov[k * 3 + j]).sum();
                assert!((v - if i == j { 1.0 } else { 0.0 }).abs() < 1e-12);
            }
        }
        assert!(precision_cholesky(&[1.0, 2.0, 2.0, 1.0], 2).is_none(), "not positive definite");
    }
}
