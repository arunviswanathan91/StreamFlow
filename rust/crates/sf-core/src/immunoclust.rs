//! immunoClust-style clustering (after Sörensen et al., Cytometry A 2015, doi:10.1002/cyto.a.22626), written
//! clean-room: no immunoClust code (Artistic-2.0 R/C++) was read. Two stages, as the method describes them:
//!
//! 1. **Cell-event clustering, per sample** ([`cell_cluster`]): a mixture of multivariate t distributions (fixed
//!    nu = 5; EM of Peel and McLachlan 2000) on asinh-transformed fluorescence, `y = asinh(a_j x)`, whose per-channel
//!    scale `a_j` is fitted inside the clustering (it maximises the mixture likelihood plus the transform's
//!    log-Jacobian, so it cannot shrink every value towards zero); scatter channels stay linear. The number of
//!    clusters grows from one by splitting while the integrated classification likelihood (ICL; Biernacki et al.
//!    2000) improves, with its penalty weighted by a bias (default 0.3, as immunoClust recommends for fluorescence
//!    data: a smaller bias gives more clusters).
//! 2. **Meta-clustering across samples** ([`meta_cluster`]): every sample's cell clusters are Gaussian objects
//!    (mean, covariance, events); a Gaussian mixture of meta-clusters is fitted to them, the probability of a cell
//!    cluster under a meta-cluster being their Bhattacharyya coefficient; the number of meta-clusters grows by ICL
//!    splitting in the same way (default bias 0.2).
//!
//! What is ours, not taken from the method: the split search (each cluster split in two by a local 2-component fit
//! seeded by k-means, accepted when the local ICL gain is positive, then the whole mixture refitted and kept only if
//! the global ICL rose), the golden-section fit of `a_j` on a seeded subsample, the plain (not adjusted)
//! Bhattacharyya coefficient (immunoClust mixes it with a diagonal-covariance one). In the meta-clustering every cell
//! cluster weighs its number of events, as the method's EM-method 20 does (immunoClust reference manual,
//! `meta.Clustering`); the ICL's sample size is then the total number of events, our reading of those weights. This module holds
//! only the minimal t-mixture EM it needs; it is meant to move onto the shared mixture module later.

use crate::flowpeaks::{chol_inverse, cholesky};
use crate::htest::ln_gamma;
use crate::kmeans::kmeans;
use crate::rng::Rng;

/// One mixture of multivariate t (or, with `nu` infinite, Gaussian) components.
#[derive(Debug, Clone)]
pub struct Mixture {
    pub d: usize,
    pub nu: f64,
    pub weights: Vec<f64>,
    /// `k x d`
    pub means: Vec<f64>,
    /// `k x d x d`
    pub covs: Vec<f64>,
    prec: Vec<f64>,
    logdet: Vec<f64>,
}

impl Mixture {
    pub fn k(&self) -> usize {
        self.weights.len()
    }

    fn new(d: usize, nu: f64, weights: Vec<f64>, means: Vec<f64>, covs: Vec<f64>) -> Result<Mixture, String> {
        let k = weights.len();
        let (mut prec, mut logdet) = (vec![0.0; k * d * d], vec![0.0; k]);
        for c in 0..k {
            let s = &covs[c * d * d..(c + 1) * d * d];
            let l = cholesky(s, d).ok_or("a cluster's covariance is not positive definite")?;
            logdet[c] = 2.0 * (0..d).map(|a| l[a * d + a].ln()).sum::<f64>();
            prec[c * d * d..(c + 1) * d * d].copy_from_slice(&chol_inverse(&l, d));
        }
        Ok(Mixture { d, nu, weights, means, covs, prec, logdet })
    }

    /// Mahalanobis distance squared of `x` to component `c`.
    fn maha(&self, c: usize, x: &[f64]) -> f64 {
        let d = self.d;
        let p = &self.prec[c * d * d..(c + 1) * d * d];
        let m = &self.means[c * d..(c + 1) * d];
        let mut q = 0.0;
        for a in 0..d {
            let da = x[a] - m[a];
            let mut s = 0.0;
            for b in 0..d {
                s += p[a * d + b] * (x[b] - m[b]);
            }
            q += da * s;
        }
        q
    }

    /// log density of component `c` (without its weight) at Mahalanobis distance squared `q`.
    fn log_comp(&self, c: usize, q: f64) -> f64 {
        let d = self.d as f64;
        if self.nu.is_finite() {
            let nu = self.nu;
            ln_gamma((nu + d) / 2.0) - ln_gamma(nu / 2.0) - 0.5 * d * (nu * std::f64::consts::PI).ln() - 0.5 * self.logdet[c] - 0.5 * (nu + d) * (1.0 + q / nu).ln()
        } else {
            -0.5 * d * (2.0 * std::f64::consts::PI).ln() - 0.5 * self.logdet[c] - 0.5 * q
        }
    }

    /// The component each row of `x` most probably came from.
    pub fn classify(&self, x: &[f64], n: usize) -> Vec<usize> {
        let d = self.d;
        (0..n)
            .map(|i| {
                let row = &x[i * d..(i + 1) * d];
                (0..self.k()).map(|c| (c, self.weights[c].ln() + self.log_comp(c, self.maha(c, row)))).max_by(|a, b| a.1.total_cmp(&b.1)).map_or(0, |t| t.0)
            })
            .collect()
    }
}

/// Responsibilities (`n x k`), t weights `u` (`n x k`), the log-likelihood and the classification entropy.
fn e_step(m: &Mixture, x: &[f64], n: usize) -> (Vec<f64>, Vec<f64>, f64, f64) {
    let (d, k) = (m.d, m.k());
    let mut tau = vec![0.0; n * k];
    let mut u = vec![1.0; n * k];
    let (mut ll, mut en) = (0.0, 0.0);
    let mut lp = vec![0.0; k];
    for i in 0..n {
        let row = &x[i * d..(i + 1) * d];
        for c in 0..k {
            let q = m.maha(c, row);
            lp[c] = m.weights[c].max(1e-300).ln() + m.log_comp(c, q);
            if m.nu.is_finite() {
                u[i * k + c] = (m.nu + d as f64) / (m.nu + q);
            }
        }
        let mx = lp.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
        let s: f64 = lp.iter().map(|v| (v - mx).exp()).sum();
        let lse = mx + s.ln();
        ll += lse;
        for c in 0..k {
            let t = (lp[c] - lse).exp();
            tau[i * k + c] = t;
            if t > 1e-300 {
                en -= t * t.ln();
            }
        }
    }
    (tau, u, ll, en)
}

/// The weighted M-step. `ridge` (per channel) keeps every covariance positive definite.
fn m_step(x: &[f64], n: usize, d: usize, k: usize, tau: &[f64], u: &[f64], nu: f64, ridge: &[f64]) -> Result<Mixture, String> {
    let mut w = vec![0.0; k];
    let mut means = vec![0.0; k * d];
    let mut covs = vec![0.0; k * d * d];
    for c in 0..k {
        let (mut st, mut stu) = (0.0, 0.0);
        let mut sx = vec![0.0; d];
        for i in 0..n {
            let t = tau[i * k + c];
            let tu = t * u[i * k + c];
            st += t;
            stu += tu;
            for j in 0..d {
                sx[j] += tu * x[i * d + j];
            }
        }
        if st <= 1e-9 || stu <= 1e-12 {
            return Err("a cluster lost all its events".into());
        }
        w[c] = st / n as f64;
        for j in 0..d {
            means[c * d + j] = sx[j] / stu;
        }
        let m = &means[c * d..(c + 1) * d].to_vec();
        let cv = &mut covs[c * d * d..(c + 1) * d * d];
        for i in 0..n {
            let tu = tau[i * k + c] * u[i * k + c];
            if tu == 0.0 {
                continue;
            }
            for a in 0..d {
                let da = x[i * d + a] - m[a];
                for b in 0..=a {
                    cv[a * d + b] += tu * da * (x[i * d + b] - m[b]);
                }
            }
        }
        for a in 0..d {
            for b in 0..=a {
                let v = cv[a * d + b] / st + if a == b { ridge[a] } else { 0.0 };
                cv[a * d + b] = v;
                cv[b * d + a] = v;
            }
        }
    }
    Mixture::new(d, nu, w, means, covs)
}

/// EM from a mixture until the log-likelihood settles. Returns the fitted mixture, its responsibilities, log-likelihood
/// and classification entropy.
fn em(mut m: Mixture, x: &[f64], n: usize, ridge: &[f64], max_iter: usize) -> Result<(Mixture, Vec<f64>, f64, f64), String> {
    let (d, k) = (m.d, m.k());
    let mut last = f64::NEG_INFINITY;
    let (mut tau, mut u, mut ll, mut en) = e_step(&m, x, n);
    for _ in 0..max_iter {
        if (ll - last).abs() <= 1e-7 * ll.abs().max(1.0) {
            break;
        }
        last = ll;
        m = m_step(x, n, d, k, &tau, &u, m.nu, ridge)?;
        (tau, u, ll, en) = e_step(&m, x, n);
    }
    Ok((m, tau, ll, en))
}

/// Number of free parameters of a k-component mixture in d dimensions (weights, means, full covariances).
pub fn n_params(k: usize, d: usize) -> f64 {
    (k * (d + d * (d + 1) / 2) + k - 1) as f64
}

/// The ICL with its penalty weighted by `bias`: `logL - bias (p/2 ln n + EN)` (larger is better; bias 1 is the
/// ICL-BIC of Biernacki et al. 2000).
pub fn icl(ll: f64, en: f64, k: usize, d: usize, n: f64, bias: f64) -> f64 {
    ll - bias * (0.5 * n_params(k, d) * n.ln() + en)
}

fn ridge_for(x: &[f64], n: usize, d: usize) -> Vec<f64> {
    (0..d)
        .map(|j| {
            let m = (0..n).map(|i| x[i * d + j]).sum::<f64>() / n as f64;
            let v = (0..n).map(|i| (x[i * d + j] - m).powi(2)).sum::<f64>() / n as f64;
            (1e-6 * v).max(1e-12)
        })
        .collect()
}

/// A one-component fit (t or Gaussian) to rows of `x`.
fn single(x: &[f64], n: usize, d: usize, nu: f64, ridge: &[f64]) -> Result<(Mixture, Vec<f64>, f64, f64), String> {
    let tau = vec![1.0; n];
    let u = vec![1.0; n];
    let m = m_step(x, n, d, 1, &tau, &u, nu, ridge)?;
    em(m, x, n, ridge, 200)
}

/// Split one set of rows in two: k-means (on standardised values) seeds a 2-component fit.
fn split_two(x: &[f64], n: usize, d: usize, nu: f64, ridge: &[f64], seed: u64) -> Option<(Mixture, Vec<f64>, f64, f64)> {
    if n < 4 {
        return None;
    }
    let sd: Vec<f64> = (0..d)
        .map(|j| {
            let m = (0..n).map(|i| x[i * d + j]).sum::<f64>() / n as f64;
            ((0..n).map(|i| (x[i * d + j] - m).powi(2)).sum::<f64>() / n as f64).sqrt().max(1e-12)
        })
        .collect();
    let z: Vec<f64> = (0..n * d).map(|t| x[t] / sd[t % d]).collect();
    let km = kmeans(&z, n, d, 2, 3, 50, seed).ok()?;
    let k = 2;
    let mut tau = vec![0.0; n * k];
    for i in 0..n {
        tau[i * k + km.labels[i]] = 1.0;
    }
    let u = vec![1.0; n * k];
    let m = m_step(x, n, d, k, &tau, &u, nu, ridge).ok()?;
    em(m, x, n, ridge, 100).ok()
}

#[derive(Debug, Clone)]
pub struct CellParams {
    /// Degrees of freedom of every t component (immunoClust uses 5).
    pub nu: f64,
    /// ICL bias (0.3).
    pub bias: f64,
    pub k_max: usize,
    /// Clusters with fewer (expected) events are removed and their events refitted.
    pub min_events: usize,
    pub max_rounds: usize,
    /// Fit the asinh scale of the transformable channels.
    pub fit_transform: bool,
    /// Rounds in which the transform is refitted (immunoClust's buildup iterations).
    pub transform_rounds: usize,
    /// The asinh scale `a_j` to start from (immunoClust starts at 0.01).
    pub a0: f64,
    pub seed: u64,
}

impl Default for CellParams {
    fn default() -> Self {
        CellParams { nu: 5.0, bias: 0.3, k_max: 40, min_events: 10, max_rounds: 30, fit_transform: true, transform_rounds: 3, a0: 0.01, seed: 1 }
    }
}

#[derive(Debug, Clone)]
pub struct CellResult {
    pub labels: Vec<usize>,
    pub n_clusters: usize,
    /// Per channel: the fitted asinh scale (0 = channel left linear).
    pub a: Vec<f64>,
    /// The fitted mixture, on the transformed values.
    pub mixture: Mixture,
    pub loglik: f64,
    pub icl: f64,
    /// (number of clusters, ICL) after each accepted round.
    pub history: Vec<(usize, f64)>,
    /// Clusters removed for having fewer than `min_events` events.
    pub removed_small: usize,
}

/// `y = asinh(a_j x)` on the channels with `a_j > 0`, the others unchanged.
pub fn apply_transform(raw: &[f64], n: usize, d: usize, a: &[f64]) -> Vec<f64> {
    (0..n * d).map(|t| if a[t % d] > 0.0 { (a[t % d] * raw[t]).asinh() } else { raw[t] }).collect()
}

/// Fit the asinh scale of channel `j` given the current mixture's responsibilities on a subsample: the mixture's
/// log-likelihood after one M-step, plus the transform's log-Jacobian, maximised over log a by golden section.
fn fit_scale(raw: &[f64], m: usize, d: usize, a: &mut [f64], j: usize, tau: &[f64], u: &[f64], k: usize, nu: f64) -> Result<(), String> {
    let objective = |la: f64, a: &[f64]| -> f64 {
        let mut aa = a.to_vec();
        aa[j] = la.exp();
        let y = apply_transform(raw, m, d, &aa);
        let ridge = ridge_for(&y, m, d);
        let Ok(mix) = m_step(&y, m, d, k, tau, u, nu, &ridge) else { return f64::NEG_INFINITY };
        let (_, _, ll, _) = e_step(&mix, &y, m);
        let jac: f64 = (0..m).map(|i| aa[j].ln() - 0.5 * (1.0 + (aa[j] * raw[i * d + j]).powi(2)).ln()).sum();
        ll + jac
    };
    let c = a[j].ln();
    let (mut lo, mut hi) = (c - 3.0, c + 3.0);
    let g = (5f64.sqrt() - 1.0) / 2.0;
    let (mut x1, mut x2) = (hi - g * (hi - lo), lo + g * (hi - lo));
    let (mut f1, mut f2) = (objective(x1, a), objective(x2, a));
    for _ in 0..24 {
        if f1 < f2 {
            lo = x1;
            x1 = x2;
            f1 = f2;
            x2 = lo + g * (hi - lo);
            f2 = objective(x2, a);
        } else {
            hi = x2;
            x2 = x1;
            f2 = f1;
            x1 = hi - g * (hi - lo);
            f1 = objective(x1, a);
        }
    }
    let best = if f1 >= f2 { x1 } else { x2 };
    if objective(best, a) >= objective(c, a) {
        a[j] = best.exp();
    }
    Ok(())
}

/// Hard labels from responsibilities.
fn argmax_rows(tau: &[f64], n: usize, k: usize) -> Vec<usize> {
    (0..n).map(|i| (0..k).max_by(|&a, &b| tau[i * k + a].total_cmp(&tau[i * k + b])).unwrap_or(0)).collect()
}

/// Rows of `x` whose label is `c`.
fn rows_of(x: &[f64], d: usize, labels: &[usize], c: usize) -> (Vec<f64>, usize) {
    let mut out = Vec::new();
    let mut m = 0;
    for (i, &l) in labels.iter().enumerate() {
        if l == c {
            out.extend_from_slice(&x[i * d..(i + 1) * d]);
            m += 1;
        }
    }
    (out, m)
}

/// Merge components into a mixture: component `c` of `base` replaced by the two of `two` (weights scaled).
fn replace_with_two(base: &Mixture, c: usize, two: &Mixture) -> Result<Mixture, String> {
    let d = base.d;
    let (mut w, mut mu, mut cv) = (Vec::new(), Vec::new(), Vec::new());
    for o in 0..base.k() {
        if o == c {
            for t in 0..2 {
                w.push(base.weights[c] * two.weights[t]);
                mu.extend_from_slice(&two.means[t * d..(t + 1) * d]);
                cv.extend_from_slice(&two.covs[t * d * d..(t + 1) * d * d]);
            }
        } else {
            w.push(base.weights[o]);
            mu.extend_from_slice(&base.means[o * d..(o + 1) * d]);
            cv.extend_from_slice(&base.covs[o * d * d..(o + 1) * d * d]);
        }
    }
    Mixture::new(d, base.nu, w, mu, cv)
}

/// Drop the components holding fewer than `min` expected events and refit; returns how many were dropped.
fn drop_small(m: Mixture, x: &[f64], n: usize, ridge: &[f64], min: usize) -> Result<(Mixture, Vec<f64>, f64, f64, usize), String> {
    let mut m = m;
    let mut dropped = 0;
    loop {
        let (mm, tau, ll, en) = em(m, x, n, ridge, 200)?;
        let k = mm.k();
        let small: Vec<usize> = (0..k).filter(|&c| mm.weights[c] * (n as f64) < min as f64).collect();
        if small.is_empty() || k == 1 {
            return Ok((mm, tau, ll, en, dropped));
        }
        let d = mm.d;
        let mut keep: Vec<usize> = (0..k).filter(|c| !small.contains(c)).collect();
        if keep.is_empty() {
            // all too small: one population, from the largest
            keep.extend((0..k).max_by(|&a, &b| mm.weights[a].total_cmp(&mm.weights[b])));
        }
        dropped += k - keep.len();
        let tot: f64 = keep.iter().map(|&c| mm.weights[c]).sum();
        let w = keep.iter().map(|&c| mm.weights[c] / tot).collect();
        let mu = keep.iter().flat_map(|&c| mm.means[c * d..(c + 1) * d].to_vec()).collect();
        let cv = keep.iter().flat_map(|&c| mm.covs[c * d * d..(c + 1) * d * d].to_vec()).collect();
        m = Mixture::new(d, mm.nu, w, mu, cv)?;
    }
}

/// Stage 1: cluster one sample's events. `raw` is `n x d` in data values; `transformable[j]` marks the channels
/// that get a fitted asinh (fluorescence), the rest stay linear (scatter).
pub fn cell_cluster(raw: &[f64], n: usize, d: usize, transformable: &[bool], p: &CellParams) -> Result<CellResult, String> {
    if d == 0 || raw.len() != n * d || transformable.len() != d {
        return Err(format!("immunoClust: data length {} is not {n} x {d}", raw.len()));
    }
    if n < 50 {
        return Err(format!("immunoClust needs at least 50 events, not {n}"));
    }
    if raw.iter().any(|v| !v.is_finite()) {
        return Err("immunoClust: the data hold NaN or infinite values".into());
    }
    if !(p.bias > 0.0) || !(p.nu > 0.0) {
        return Err("immunoClust: bias and nu must be positive".into());
    }
    let mut a: Vec<f64> = transformable.iter().map(|&t| if t { p.a0 } else { 0.0 }).collect();
    let mut y = apply_transform(raw, n, d, &a);
    let mut ridge = ridge_for(&y, n, d);
    let nf = n as f64;
    let (mut model, mut tau, mut ll, mut en) = single(&y, n, d, p.nu, &ridge)?;
    let mut best = icl(ll, en, 1, d, nf, p.bias);
    let mut history = vec![(1, best)];
    let mut rng = Rng::new(p.seed);
    let mut removed_small = 0;
    // the transform is fitted on a seeded subsample
    let sub: Vec<usize> = rng.choose_sorted(n, n.min(3000));
    let raw_sub: Vec<f64> = sub.iter().flat_map(|&i| raw[i * d..(i + 1) * d].to_vec()).collect();
    for round in 0..p.max_rounds {
        if p.fit_transform && round < p.transform_rounds && a.iter().any(|&v| v > 0.0) {
            let k = model.k();
            let m = sub.len();
            for j in 0..d {
                if a[j] > 0.0 {
                    let ys = apply_transform(&raw_sub, m, d, &a);
                    let (tau_s, u_s, _, _) = e_step(&model, &ys, m);
                    fit_scale(&raw_sub, m, d, &mut a, j, &tau_s, &u_s, k, p.nu)?;
                }
            }
            y = apply_transform(raw, n, d, &a);
            ridge = ridge_for(&y, n, d);
            let tau_hard = tau.clone();
            let u = vec![1.0; n * k];
            let m0 = m_step(&y, n, d, k, &tau_hard, &u, p.nu, &ridge)?;
            (model, tau, ll, en) = em(m0, &y, n, &ridge, 200)?;
            best = icl(ll, en, model.k(), d, nf, p.bias);
        }
        if model.k() >= p.k_max {
            break;
        }
        // try splitting every cluster on its own events
        let k = model.k();
        let labels = argmax_rows(&tau, n, k);
        let pc = n_params(1, d) + 1.0;
        let mut gains: Vec<(f64, usize, Mixture)> = Vec::new();
        for c in 0..k {
            let (xc, nc) = rows_of(&y, d, &labels, c);
            if nc < 2 * p.min_events.max(d + 2) {
                continue;
            }
            let Ok((_, _, l1, _)) = single(&xc, nc, d, p.nu, &ridge) else { continue };
            let Some((two, _, l2, en2)) = split_two(&xc, nc, d, p.nu, &ridge, p.seed.wrapping_add(round as u64 * 1000 + c as u64)) else { continue };
            let gain = (l2 - l1) - p.bias * (0.5 * pc * nf.ln() + en2);
            if gain > 0.0 && two.weights.iter().all(|w| w * nc as f64 >= p.min_events as f64) {
                gains.push((gain, c, two));
            }
        }
        if gains.is_empty() {
            break;
        }
        gains.sort_by(|a, b| b.0.total_cmp(&a.0));
        let room = p.k_max - k;
        // all accepted splits at once, else only the best one
        let mut accepted = false;
        for take in [gains.len().min(room), 1] {
            let mut cand = model.clone();
            // replace from the highest index down so the indices of the others stay valid
            let mut chosen: Vec<&(f64, usize, Mixture)> = gains.iter().take(take).collect();
            chosen.sort_by(|a, b| b.1.cmp(&a.1));
            let mut ok = true;
            for (_, c, two) in chosen {
                match replace_with_two(&cand, *c, two) {
                    Ok(m) => cand = m,
                    Err(_) => {
                        ok = false;
                        break;
                    }
                }
            }
            if !ok {
                continue;
            }
            let Ok((m2, tau2, ll2, en2, dropped)) = drop_small(cand, &y, n, &ridge, p.min_events) else { continue };
            let score = icl(ll2, en2, m2.k(), d, nf, p.bias);
            if score > best && m2.k() > k {
                (model, tau, ll, en, best) = (m2, tau2, ll2, en2, score);
                removed_small += dropped;
                history.push((model.k(), best));
                accepted = true;
                break;
            }
            if take == 1 {
                break;
            }
        }
        if !accepted {
            break;
        }
    }
    let k = model.k();
    let raw_labels = argmax_rows(&tau, n, k);
    // number by size, largest first
    let mut size = vec![0usize; k];
    for &l in &raw_labels {
        size[l] += 1;
    }
    let mut order: Vec<usize> = (0..k).collect();
    order.sort_by(|x, z| size[*z].cmp(&size[*x]).then(x.cmp(z)));
    let mut rank = vec![0usize; k];
    for (r, &c) in order.iter().enumerate() {
        rank[c] = r;
    }
    let d2 = d * d;
    let mixture = Mixture::new(
        d,
        model.nu,
        order.iter().map(|&c| model.weights[c]).collect(),
        order.iter().flat_map(|&c| model.means[c * d..(c + 1) * d].to_vec()).collect(),
        order.iter().flat_map(|&c| model.covs[c * d2..(c + 1) * d2].to_vec()).collect(),
    )?;
    let labels = raw_labels.iter().map(|&l| rank[l]).collect();
    let _ = en;
    Ok(CellResult { labels, n_clusters: k, a, mixture, loglik: ll, icl: best, history, removed_small })
}

// ---- stage 2: meta-clustering ------------------------------------------------------------------------------

/// One sample's cell cluster as a Gaussian object, on the common scale.
#[derive(Debug, Clone)]
pub struct ClusterObject {
    pub sample: usize,
    pub events: usize,
    pub mean: Vec<f64>,
    /// `d x d`
    pub cov: Vec<f64>,
}

/// Mean and covariance of the rows of `x` with label `c` (`None` with fewer than 2 rows).
pub fn cluster_object(x: &[f64], d: usize, labels: &[usize], c: usize, sample: usize, ridge: &[f64]) -> Option<ClusterObject> {
    let (xc, m) = rows_of(x, d, labels, c);
    if m < 2 {
        return None;
    }
    let mean: Vec<f64> = (0..d).map(|j| (0..m).map(|i| xc[i * d + j]).sum::<f64>() / m as f64).collect();
    let mut cov = vec![0.0; d * d];
    for i in 0..m {
        for a in 0..d {
            for b in 0..d {
                cov[a * d + b] += (xc[i * d + a] - mean[a]) * (xc[i * d + b] - mean[b]);
            }
        }
    }
    for a in 0..d {
        for b in 0..d {
            cov[a * d + b] /= (m - 1) as f64;
        }
        cov[a * d + a] += ridge[a];
    }
    Some(ClusterObject { sample, events: m, mean, cov })
}

/// log of the Bhattacharyya coefficient between N(m1, s1) and N(m2, s2).
pub fn log_bhattacharyya(m1: &[f64], s1: &[f64], m2: &[f64], s2: &[f64], d: usize) -> Option<f64> {
    let avg: Vec<f64> = s1.iter().zip(s2).map(|(a, b)| 0.5 * (a + b)).collect();
    let l = cholesky(&avg, d)?;
    let l1 = cholesky(s1, d)?;
    let l2 = cholesky(s2, d)?;
    let ld = |l: &[f64]| 2.0 * (0..d).map(|a| l[a * d + a].ln()).sum::<f64>();
    let inv = chol_inverse(&l, d);
    let diff: Vec<f64> = m1.iter().zip(m2).map(|(a, b)| a - b).collect();
    let mut q = 0.0;
    for a in 0..d {
        for b in 0..d {
            q += diff[a] * inv[a * d + b] * diff[b];
        }
    }
    let db = q / 8.0 + 0.5 * (ld(&l) - 0.5 * (ld(&l1) + ld(&l2)));
    Some(-db)
}

#[derive(Debug, Clone)]
pub struct MetaParams {
    /// ICL bias of the meta-clustering (0.2).
    pub bias: f64,
    pub k_max: usize,
    pub max_rounds: usize,
    pub seed: u64,
}

impl Default for MetaParams {
    fn default() -> Self {
        MetaParams { bias: 0.2, k_max: 60, max_rounds: 40, seed: 1 }
    }
}

#[derive(Debug, Clone)]
pub struct MetaResult {
    /// Meta-cluster of every cell cluster (numbered by total events, largest first).
    pub assign: Vec<usize>,
    pub n_meta: usize,
    /// `n_meta x d` centres and `n_meta x d x d` covariances on the common scale.
    pub means: Vec<f64>,
    pub covs: Vec<f64>,
    /// Probability of each cell cluster's assignment.
    pub confidence: Vec<f64>,
    pub criterion: f64,
    pub history: Vec<(usize, f64)>,
}

struct MetaModel {
    w: Vec<f64>,
    means: Vec<f64>,
    covs: Vec<f64>,
}

/// E-step of the meta model: responsibilities (`m x k`), pseudo log-likelihood (sum over objects of the log of the
/// weighted Bhattacharyya coefficients) and the classification entropy. Each cell cluster counts with its weight
/// `wt` (its number of events, as immunoClust's EM-method 20 does), in the likelihood and in the entropy.
fn meta_e(objs: &[ClusterObject], wt: &[f64], d: usize, mm: &MetaModel) -> (Vec<f64>, f64, f64) {
    let (m, k) = (objs.len(), mm.w.len());
    let d2 = d * d;
    let mut tau = vec![0.0; m * k];
    let (mut ll, mut en) = (0.0, 0.0);
    let mut lp = vec![0.0; k];
    for (i, o) in objs.iter().enumerate() {
        for c in 0..k {
            lp[c] = mm.w[c].max(1e-300).ln() + log_bhattacharyya(&o.mean, &o.cov, &mm.means[c * d..(c + 1) * d], &mm.covs[c * d2..(c + 1) * d2], d).unwrap_or(-1e300);
        }
        let mx = lp.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
        let s: f64 = lp.iter().map(|v| (v - mx).exp()).sum();
        let lse = mx + s.ln();
        ll += wt[i] * lse;
        for c in 0..k {
            let t = (lp[c] - lse).exp();
            tau[i * k + c] = t;
            if t > 1e-300 {
                en -= wt[i] * t * t.ln();
            }
        }
    }
    (tau, ll, en)
}

/// M-step: each cell cluster's responsibility counts with its weight `wt`.
fn meta_m(objs: &[ClusterObject], wt: &[f64], d: usize, k: usize, tau: &[f64], ridge: &[f64]) -> Option<MetaModel> {
    let m = objs.len();
    let d2 = d * d;
    let total: f64 = wt.iter().sum();
    let (mut w, mut means, mut covs) = (vec![0.0; k], vec![0.0; k * d], vec![0.0; k * d2]);
    for c in 0..k {
        let st: f64 = (0..m).map(|i| wt[i] * tau[i * k + c]).sum();
        if st <= 1e-9 * total {
            return None;
        }
        w[c] = st / total;
        for j in 0..d {
            means[c * d + j] = (0..m).map(|i| wt[i] * tau[i * k + c] * objs[i].mean[j]).sum::<f64>() / st;
        }
        for i in 0..m {
            let t = wt[i] * tau[i * k + c];
            if t == 0.0 {
                continue;
            }
            for a in 0..d {
                for b in 0..d {
                    let da = objs[i].mean[a] - means[c * d + a];
                    let db = objs[i].mean[b] - means[c * d + b];
                    covs[c * d2 + a * d + b] += t * (objs[i].cov[a * d + b] + da * db);
                }
            }
        }
        for a in 0..d {
            for b in 0..d {
                covs[c * d2 + a * d + b] /= st;
            }
            covs[c * d2 + a * d + a] += ridge[a];
        }
    }
    Some(MetaModel { w, means, covs })
}

fn meta_em(objs: &[ClusterObject], wt: &[f64], d: usize, tau0: Vec<f64>, k: usize, ridge: &[f64]) -> Option<(MetaModel, Vec<f64>, f64, f64)> {
    let mut last = f64::NEG_INFINITY;
    let mut mm = meta_m(objs, wt, d, k, &tau0, ridge)?;
    let (mut tau, mut ll, mut en) = meta_e(objs, wt, d, &mm);
    for _ in 0..300 {
        if (ll - last).abs() <= 1e-8 * ll.abs().max(1.0) {
            break;
        }
        last = ll;
        mm = meta_m(objs, wt, d, k, &tau, ridge)?;
        (tau, ll, en) = meta_e(objs, wt, d, &mm);
    }
    Some((mm, tau, ll, en))
}

/// Candidate splits tested per meta-cluster in each round (immunoClust's `J`, 8).
const SUB_MODELS: usize = 8;

/// Stage 2: meta-clusters of the cell clusters of many samples (all on one common scale).
pub fn meta_cluster(objs: &[ClusterObject], d: usize, p: &MetaParams) -> Result<MetaResult, String> {
    let m = objs.len();
    if m < 2 {
        return Err("meta-clustering needs at least 2 cell clusters".into());
    }
    if objs.iter().any(|o| o.mean.len() != d || o.cov.len() != d * d || o.mean.iter().chain(&o.cov).any(|v| !v.is_finite())) {
        return Err("meta-clustering: a cell cluster has the wrong size or a non-finite value".into());
    }
    // a small ridge from the spread of the cluster centres
    let ridge: Vec<f64> = (0..d)
        .map(|j| {
            let mu = objs.iter().map(|o| o.mean[j]).sum::<f64>() / m as f64;
            let v = objs.iter().map(|o| (o.mean[j] - mu).powi(2) + o.cov[j * d + j]).sum::<f64>() / m as f64;
            (1e-6 * v).max(1e-12)
        })
        .collect();
    // immunoClust's meta-clustering (EM-method 20) weighs every cell cluster by its number of events, so the
    // likelihood, the entropy and the ICL's sample size are all counted in events
    let wt: Vec<f64> = objs.iter().map(|o| o.events as f64).collect();
    let mf: f64 = wt.iter().sum();
    let mut k = 1;
    let (mut mm, mut tau, mut ll, mut en) = meta_em(objs, &wt, d, vec![1.0; m], 1, &ridge).ok_or("meta-clustering could not fit one meta-cluster")?;
    let mut best = icl(ll, en, 1, d, mf, p.bias);
    let mut history = vec![(1, best)];
    for round in 0..p.max_rounds {
        if k >= p.k_max {
            break;
        }
        let labels = argmax_rows(&tau, m, k);
        let mut improved: Option<(f64, MetaModel, Vec<f64>, f64, f64)> = None;
        for c in 0..k {
            let members: Vec<usize> = (0..m).filter(|&i| labels[i] == c).collect();
            if members.len() < 2 {
                continue;
            }
            // candidate splits of the meta-cluster's cell clusters: immunoClust builds and tests J = 8 sub-models per
            // cluster (reference manual, meta.SubClustering); ours are seeded 2-means on the centres, half of them on
            // standardised centres and half on the raw ones (standardising can make a shift shared by every marker
            // outweigh a population difference in one marker), each refitted as a whole and kept by ICL
            let sub: Vec<f64> = members.iter().flat_map(|&i| objs[i].mean.clone()).collect();
            let sd: Vec<f64> = (0..d)
                .map(|j| {
                    let mu = members.iter().map(|&i| objs[i].mean[j]).sum::<f64>() / members.len() as f64;
                    (members.iter().map(|&i| (objs[i].mean[j] - mu).powi(2)).sum::<f64>() / members.len() as f64).sqrt().max(1e-12)
                })
                .collect();
            let z: Vec<f64> = (0..sub.len()).map(|t| sub[t] / sd[t % d]).collect();
            let mut tried: Vec<Vec<usize>> = Vec::new();
            for j in 0..SUB_MODELS {
                let input = if j % 2 == 0 { &z } else { &sub };
                let seed = p.seed.wrapping_add((round * 1000 + c * SUB_MODELS + j) as u64);
                let Ok(km) = kmeans(input, members.len(), d, 2, 1, 50, seed) else { continue };
                // the same split (either labelling) is refitted once
                let canon: Vec<usize> = km.labels.iter().map(|&l| if km.labels[0] == 0 { l } else { 1 - l }).collect();
                if tried.contains(&canon) {
                    continue;
                }
                tried.push(canon);
                let mut t2 = vec![0.0; m * (k + 1)];
                for i in 0..m {
                    let l = labels[i];
                    let col = if l == c { if km.labels[members.iter().position(|&x| x == i).unwrap()] == 0 { c } else { k } } else { l };
                    t2[i * (k + 1) + col] = 1.0;
                }
                let Some((mm2, tau2, ll2, en2)) = meta_em(objs, &wt, d, t2, k + 1, &ridge) else { continue };
                let score = icl(ll2, en2, k + 1, d, mf, p.bias);
                if score > best && improved.as_ref().map_or(true, |b| score > b.0) {
                    improved = Some((score, mm2, tau2, ll2, en2));
                }
            }
        }
        match improved {
            Some((score, mm2, tau2, ll2, en2)) => {
                (best, mm, tau, ll, en) = (score, mm2, tau2, ll2, en2);
                k += 1;
                history.push((k, best));
            }
            None => break,
        }
    }
    let _ = (ll, en);
    let labels = argmax_rows(&tau, m, k);
    let mut size = vec![0usize; k];
    for (i, &l) in labels.iter().enumerate() {
        size[l] += objs[i].events;
    }
    let mut order: Vec<usize> = (0..k).collect();
    order.sort_by(|a, b| size[*b].cmp(&size[*a]).then(a.cmp(b)));
    let mut rank = vec![0usize; k];
    for (r, &c) in order.iter().enumerate() {
        rank[c] = r;
    }
    let d2 = d * d;
    Ok(MetaResult {
        assign: labels.iter().map(|&l| rank[l]).collect(),
        n_meta: k,
        means: order.iter().flat_map(|&c| mm.means[c * d..(c + 1) * d].to_vec()).collect(),
        covs: order.iter().flat_map(|&c| mm.covs[c * d2..(c + 1) * d2].to_vec()).collect(),
        confidence: (0..m).map(|i| tau[i * k + labels[i]]).collect(),
        criterion: best,
        history,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MinStd(f64);
    impl MinStd {
        fn uniform(&mut self) -> f64 {
            self.0 = (16807.0 * self.0) % 2147483647.0;
            self.0 / 2147483647.0
        }
        fn gauss(&mut self) -> f64 {
            let (u, v) = (self.uniform(), self.uniform());
            (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
        }
    }

    /// Populations made on the asinh(0.01 x) scale and returned in data values (`x = sinh(y) / 0.01`), so the
    /// fitted transform has something to find. `centres` are on the transformed scale.
    fn populations(centres: &[[f64; 3]], sizes: &[usize], sd: f64, seed: f64, shift: f64) -> (Vec<f64>, Vec<usize>) {
        let mut r = MinStd(seed);
        let (mut x, mut t) = (Vec::new(), Vec::new());
        for (c, (m, &s)) in centres.iter().zip(sizes).enumerate() {
            for _ in 0..s {
                for j in 0..3 {
                    let y = m[j] + shift + sd * r.gauss();
                    x.push(y.sinh() / 0.01);
                }
                t.push(c);
            }
        }
        (x, t)
    }

    const CENTRES: [[f64; 3]; 4] = [[1.0, 1.0, 1.0], [5.0, 1.0, 1.0], [1.0, 5.0, 4.0], [5.0, 5.0, 1.0]];

    #[test]
    fn t_mixture_em_recovers_a_two_component_mixture() {
        let mut r = MinStd(3.0);
        let mut x = Vec::new();
        for i in 0..2000 {
            let c = if i < 1400 { 0.0 } else { 6.0 };
            x.push(c + r.gauss());
            x.push(-c + 0.5 * r.gauss());
        }
        let ridge = ridge_for(&x, 2000, 2);
        let (m, _, _, _) = split_two(&x, 2000, 2, 5.0, &ridge, 1).unwrap();
        let mut w = m.weights.clone();
        w.sort_by(f64::total_cmp);
        assert!((w[0] - 0.3).abs() < 0.02 && (w[1] - 0.7).abs() < 0.02, "{w:?}");
    }

    /// Reference: the immunoClust R package 1.46.0 (`cell.process` with these three parameters, default settings) on
    /// the same events (the generator is reproduced bit for bit; R's first event is 13.62664 107.5018 162.5215) found
    /// 5 clusters at bias 0.3 (ARI 0.9958, the 400-event population split 292 + 108) and 4 at bias 1.0 (ARI 1);
    /// `meta.process` (meta.bias 0.2) on the four shifted samples of the meta test found 4 meta-clusters.
    #[test]
    fn cell_clustering_finds_the_populations_and_a_sensible_transform() {
        let (x, truth) = populations(&CENTRES, &[3000, 1500, 800, 400], 0.35, 5.0, 0.0);
        for (v, r) in x[..3].iter().zip([13.62664, 107.5018, 162.5215]) {
            assert!((v - r).abs() < 1e-4 * r, "the reference events: {v} against R's {r}");
        }
        let n = truth.len();
        let r = cell_cluster(&x, n, 3, &[true; 3], &CellParams::default()).unwrap();
        let ari = crate::cluster::adjusted_rand_index(&truth, &r.labels);
        assert!(ari > 0.95, "ARI {ari} (the package: 0.9958), {} clusters, a {:?}, history {:?}", r.n_clusters, r.a, r.history);
        assert!(r.n_clusters >= 4 && r.n_clusters <= 6, "{} clusters (the package: 5)", r.n_clusters);
        // seeded: the same answer twice
        assert_eq!(cell_cluster(&x, n, 3, &[true; 3], &CellParams::default()).unwrap().labels, r.labels);
        for a in &r.a {
            assert!(*a > 0.0005 && *a < 0.2, "{a}");
        }
    }

    #[test]
    fn a_lower_bias_never_gives_fewer_clusters() {
        let (x, truth) = populations(&CENTRES, &[3000, 1500, 800, 400], 0.35, 5.0, 0.0);
        let n = truth.len();
        let hi = cell_cluster(&x, n, 3, &[true; 3], &CellParams { bias: 1.0, ..Default::default() }).unwrap();
        let lo = cell_cluster(&x, n, 3, &[true; 3], &CellParams { bias: 0.1, ..Default::default() }).unwrap();
        assert!(lo.n_clusters >= hi.n_clusters, "{} {}", lo.n_clusters, hi.n_clusters);
        // the package gives exactly the four populations at bias 1.0
        assert_eq!(hi.n_clusters, 4, "{:?}", hi.history);
        assert!(crate::cluster::adjusted_rand_index(&truth, &hi.labels) > 0.99);
    }

    #[test]
    fn meta_clustering_matches_the_same_population_across_shifted_samples() {
        // four samples of the same four populations, each shifted a little: every sample's clusters must meet
        // their counterparts in one meta-cluster per population
        let mut objs = Vec::new();
        let mut truth = Vec::new();
        for s in 0..4 {
            let (x, t) = populations(&CENTRES, &[2000, 1000, 600, 300], 0.35, 11.0 + s as f64, 0.1 * s as f64);
            let n = t.len();
            let a = [0.01; 3];
            let y = apply_transform(&x, n, 3, &a);
            let ridge = ridge_for(&y, n, 3);
            for c in 0..4 {
                objs.push(cluster_object(&y, 3, &t, c, s, &ridge).unwrap());
                truth.push(c);
            }
        }
        let r = meta_cluster(&objs, 3, &MetaParams::default()).unwrap();
        assert_eq!(r.n_meta, 4, "{:?}", r.history);
        assert!((crate::cluster::adjusted_rand_index(&truth, &r.assign) - 1.0).abs() < 1e-12, "{:?}", r.assign);
    }

    #[test]
    fn both_stages_find_the_four_populations_as_the_package_does() {
        // the package's pipeline on these four samples: cell.process per sample (4, 6, 4 and 11 clusters), then
        // meta.process: 4 meta-clusters
        let mut done = Vec::new();
        for s in 0..4 {
            let (x, t) = populations(&CENTRES, &[2000, 1000, 600, 300], 0.35, 11.0 + s as f64, 0.1 * s as f64);
            let r = cell_cluster(&x, t.len(), 3, &[true; 3], &CellParams::default()).unwrap();
            done.push((x, t, r));
        }
        let mut a: Vec<f64> = done.iter().map(|d| d.2.a[0]).collect();
        a.sort_by(f64::total_cmp);
        let common = [a[2]; 3];
        let (mut objs, mut truth) = (Vec::new(), Vec::new());
        for (s, (x, t, r)) in done.iter().enumerate() {
            let y = apply_transform(x, t.len(), 3, &common);
            let ridge = ridge_for(&y, t.len(), 3);
            for c in 0..r.n_clusters {
                if let Some(o) = cluster_object(&y, 3, &r.labels, c, s, &ridge) {
                    // the population most of the cluster's events come from
                    let mut votes = [0usize; 4];
                    for (l, tt) in r.labels.iter().zip(t) {
                        if *l == c {
                            votes[*tt] += 1;
                        }
                    }
                    truth.push((0..4).max_by_key(|&i| votes[i]).unwrap());
                    objs.push(o);
                }
            }
        }
        let m = meta_cluster(&objs, 3, &MetaParams::default()).unwrap();
        assert_eq!(m.n_meta, 4, "{:?}, cell clusters {:?}", m.history, done.iter().map(|d| d.2.n_clusters).collect::<Vec<_>>());
        assert!((crate::cluster::adjusted_rand_index(&truth, &m.assign) - 1.0).abs() < 1e-12, "{:?} {:?}", truth, m.assign);
    }

    #[test]
    fn bhattacharyya_of_identical_gaussians_is_one() {
        let s = [1.0, 0.2, 0.2, 2.0];
        assert!(log_bhattacharyya(&[1.0, 2.0], &s, &[1.0, 2.0], &s, 2).unwrap().abs() < 1e-12);
        assert!(log_bhattacharyya(&[1.0, 2.0], &s, &[4.0, 2.0], &s, 2).unwrap() < -0.5);
    }

    #[test]
    fn components_that_are_all_too_small_become_one() {
        let x: Vec<f64> = (0..50).map(|i| if i % 2 == 0 { 0.0 } else { 8.0 } + (i % 7) as f64 * 0.1).collect();
        let m = Mixture::new(1, 5.0, vec![0.5, 0.5], vec![0.3, 8.3], vec![0.1, 0.1]).unwrap();
        let (m, _, ll, _, dropped) = drop_small(m, &x, 50, &[1e-6], 30).unwrap();
        assert!(m.k() == 1 && dropped == 1 && ll.is_finite(), "k {} dropped {dropped} ll {ll}", m.k());
    }
}
