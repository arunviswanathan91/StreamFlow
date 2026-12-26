//! A binomial generalized linear mixed model with one random intercept, fitted by maximum likelihood with adaptive
//! Gauss-Hermite quadrature: the model behind MASC (Fonseka et al. 2018, Sci Transl Med; "mixed-effects
//! association of single cells", written from the paper): for each cluster, is a cell's membership associated with
//! the condition, with a random effect for the subject (or sample) so that cells of one donor are not counted as
//! independent evidence? Cell-level logistic regression without cell-level covariates is the same model as the
//! binomial on each sample's count in the cluster out of its cells, which is what is fitted here.
//!
//! `y_i ~ Binomial(n_i, logistic(x_i' beta + u_g(i)))`, `u_g ~ N(0, sigma^2)`. The marginal likelihood of a group is
//! integrated around the mode of its random effect (adaptive quadrature, Liu & Pierce 1994; 25 nodes), and
//! `(beta, ln sigma)` is maximised by BFGS with numerical gradients. Wald standard errors come from the numerical
//! Hessian of the log-likelihood; a coefficient is best tested by the likelihood-ratio test against the model
//! without it ([`glmm_lrt`]).

use crate::linalg::{invert, sym_eig};

/// Gauss-Hermite nodes and weights for `int exp(-z^2) f(z) dz` (Golub-Welsch: eigenvalues of the Jacobi matrix).
pub fn gauss_hermite(k: usize) -> (Vec<f64>, Vec<f64>) {
    let mut j = vec![0.0; k * k];
    for i in 1..k {
        let b = (i as f64 / 2.0).sqrt();
        j[i * k + i - 1] = b;
        j[(i - 1) * k + i] = b;
    }
    let (vals, vecs) = sym_eig(&j, k).expect("square");
    let mut out: Vec<(f64, f64)> = (0..k).map(|c| (vals[c], std::f64::consts::PI.sqrt() * vecs[c].powi(2))).collect();
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    out.into_iter().unzip()
}

#[derive(Debug, Clone)]
pub struct GlmmFit {
    pub beta: Vec<f64>,
    pub se: Vec<f64>,
    pub sigma: f64,
    pub loglik: f64,
    pub converged: bool,
}

fn ln_choose(n: f64, y: f64) -> f64 {
    crate::htest::ln_gamma(n + 1.0) - crate::htest::ln_gamma(y + 1.0) - crate::htest::ln_gamma(n - y + 1.0)
}

fn log1pexp(t: f64) -> f64 {
    if t > 30.0 { t } else { t.exp().ln_1p() }
}

struct Problem<'a> {
    y: &'a [f64],
    n: &'a [f64],
    x: &'a [f64],
    p: usize,
    groups: Vec<Vec<usize>>,
    nodes: (Vec<f64>, Vec<f64>),
    consts: f64,
}

impl Problem<'_> {
    /// Log-likelihood at `theta = (beta, ln sigma)`.
    fn loglik(&self, theta: &[f64]) -> f64 {
        let p = self.p;
        let sigma = theta[p].exp();
        let eta: Vec<f64> = (0..self.y.len()).map(|i| (0..p).map(|j| self.x[i * p + j] * theta[j]).sum()).collect();
        let mut total = self.consts;
        for g in &self.groups {
            // h(u) = sum_i [y u_i... ] log binomial kernel + log normal density
            let h = |u: f64| -> f64 {
                let mut s = -0.5 * (u / sigma).powi(2) - sigma.ln() - 0.5 * (2.0 * std::f64::consts::PI).ln();
                for &i in g {
                    let t = eta[i] + u;
                    s += self.y[i] * t - self.n[i] * log1pexp(t);
                }
                s
            };
            // mode of u by Newton (h is strictly concave)
            let mut u = 0.0;
            let mut curv = 1.0;
            for _ in 0..50 {
                let (mut d1, mut d2) = (-u / (sigma * sigma), -1.0 / (sigma * sigma));
                for &i in g {
                    let pr = 1.0 / (1.0 + (-(eta[i] + u)).exp());
                    d1 += self.y[i] - self.n[i] * pr;
                    d2 -= self.n[i] * pr * (1.0 - pr);
                }
                curv = -d2;
                let step = d1 / curv;
                u += step.clamp(-5.0, 5.0);
                if step.abs() < 1e-10 {
                    break;
                }
            }
            let s = 1.0 / curv.sqrt();
            let terms: Vec<f64> = self.nodes.0.iter().zip(&self.nodes.1).map(|(&z, &w)| w.ln() + z * z + h(u + std::f64::consts::SQRT_2 * s * z)).collect();
            let m = terms.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
            total += (std::f64::consts::SQRT_2 * s).ln() + m + terms.iter().map(|t| (t - m).exp()).sum::<f64>().ln();
        }
        total
    }

    fn grad(&self, theta: &[f64]) -> Vec<f64> {
        (0..theta.len())
            .map(|j| {
                let h = 1e-5 * theta[j].abs().max(1.0);
                let (mut a, mut b) = (theta.to_vec(), theta.to_vec());
                a[j] += h;
                b[j] -= h;
                (self.loglik(&a) - self.loglik(&b)) / (2.0 * h)
            })
            .collect()
    }
}

const LN_SIGMA_MIN: f64 = -8.0;

/// Fit the model. `x` is `m x p` (include an intercept column), `group_of[i]` the random-effect group of row `i`.
pub fn fit_binomial_glmm(y: &[f64], n: &[f64], x: &[f64], p: usize, group_of: &[usize]) -> Result<GlmmFit, String> {
    let m = y.len();
    if n.len() != m || x.len() != m * p || group_of.len() != m || p == 0 {
        return Err("fit_binomial_glmm: inconsistent sizes".into());
    }
    if (0..m).any(|i| !(n[i] > 0.0) || y[i] < 0.0 || y[i] > n[i] || !y[i].is_finite()) {
        return Err("every count must be between 0 and its total, and every total positive".into());
    }
    let mut by: std::collections::BTreeMap<usize, Vec<usize>> = std::collections::BTreeMap::new();
    for (i, &g) in group_of.iter().enumerate() {
        by.entry(g).or_default().push(i);
    }
    let groups: Vec<Vec<usize>> = by.into_values().collect();
    let consts: f64 = (0..m).map(|i| ln_choose(n[i], y[i])).sum();
    let prob = Problem { y, n, x, p, groups, nodes: gauss_hermite(25), consts };
    // start: intercept at the pooled log odds, the rest 0, sigma 0.5
    let (ys, ns) = (y.iter().sum::<f64>(), n.iter().sum::<f64>());
    let mut theta = vec![0.0; p + 1];
    let int_col = (0..p).find(|&j| (0..m).all(|i| x[i * p + j] == 1.0));
    if let Some(j) = int_col {
        theta[j] = ((ys + 0.5) / (ns - ys + 0.5)).ln();
    }
    theta[p] = 0.5f64.ln();
    // BFGS on the negative log-likelihood
    let k = p + 1;
    let f = |t: &[f64]| -> f64 {
        let mut t = t.to_vec();
        t[p] = t[p].max(LN_SIGMA_MIN);
        -prob.loglik(&t)
    };
    let mut fx = f(&theta);
    if !fx.is_finite() {
        return Err("the likelihood is not finite at the start".into());
    }
    let mut g: Vec<f64> = prob.grad(&theta).iter().map(|v| -v).collect();
    let mut hinv: Vec<f64> = (0..k * k).map(|i| if i % (k + 1) == 0 { 1.0 } else { 0.0 }).collect();
    let mut converged = false;
    // the largest slope that still counts: at its floor, ln sigma is held against a likelihood that wants it lower
    let slope_left = |t: &[f64], g: &[f64]| (0..k).filter(|&j| !(j == p && t[p] <= LN_SIGMA_MIN && g[p] > 0.0)).map(|j| g[j].abs()).fold(0.0, f64::max);
    for _ in 0..300 {
        let dir: Vec<f64> = (0..k).map(|a| -(0..k).map(|b| hinv[a * k + b] * g[b]).sum::<f64>()).collect();
        let slope: f64 = dir.iter().zip(&g).map(|(d, gg)| d * gg).sum();
        let dir = if slope < 0.0 { dir } else { g.iter().map(|v| -v).collect() };
        let slope: f64 = dir.iter().zip(&g).map(|(d, gg)| d * gg).sum();
        let mut step = 1.0;
        let mut next = theta.clone();
        let mut fn_ = f64::INFINITY;
        for _ in 0..40 {
            next = theta.iter().zip(&dir).map(|(t, d)| t + step * d).collect();
            next[p] = next[p].max(LN_SIGMA_MIN);
            fn_ = f(&next);
            if fn_.is_finite() && fn_ <= fx + 1e-4 * step * slope {
                break;
            }
            step *= 0.5;
        }
        if !(fn_ <= fx) {
            converged = slope_left(&theta, &g) < 1e-3;
            break;
        }
        let gn: Vec<f64> = prob.grad(&next).iter().map(|v| -v).collect();
        let s: Vec<f64> = (0..k).map(|a| next[a] - theta[a]).collect();
        let yv: Vec<f64> = (0..k).map(|a| gn[a] - g[a]).collect();
        let sy: f64 = s.iter().zip(&yv).map(|(a, b)| a * b).sum();
        let small = (fx - fn_).abs() < 1e-10 * (1.0 + fx.abs());
        theta = next;
        fx = fn_;
        g = gn;
        if small || slope_left(&theta, &g) < 1e-6 {
            converged = true;
            break;
        }
        if sy > 1e-12 {
            let hy: Vec<f64> = (0..k).map(|a| (0..k).map(|b| hinv[a * k + b] * yv[b]).sum()).collect();
            let yhy: f64 = yv.iter().zip(&hy).map(|(a, b)| a * b).sum();
            for a in 0..k {
                for b in 0..k {
                    hinv[a * k + b] += ((sy + yhy) * s[a] * s[b]) / (sy * sy) - (hy[a] * s[b] + s[a] * hy[b]) / sy;
                }
            }
        }
    }
    // Wald SEs of beta from the numerical Hessian over beta and ln sigma together, so the uncertainty of sigma is in them
    // (with sigma at its floor, over beta alone)
    let q = if theta[p] > LN_SIGMA_MIN + 1.0 { p + 1 } else { p };
    let mut hess = vec![0.0; q * q];
    for a in 0..q {
        for b in a..q {
            let (ha, hb) = (1e-4 * theta[a].abs().max(1.0), 1e-4 * theta[b].abs().max(1.0));
            let at = |da: f64, db: f64| {
                let mut t = theta.clone();
                t[a] += da;
                t[b] += db;
                prob.loglik(&t)
            };
            let v = (at(ha, hb) - at(ha, -hb) - at(-ha, hb) + at(-ha, -hb)) / (4.0 * ha * hb);
            hess[a * q + b] = -v;
            hess[b * q + a] = -v;
        }
    }
    let cov = invert(&hess, q).map_err(|_| "the information matrix is singular (a coefficient is not identifiable)".to_string())?;
    // a variance at or below 0 is no variance: the coefficient cannot be told from these data (not "known exactly")
    let se: Vec<f64> = (0..p).map(|j| if cov[j * q + j] > 0.0 { cov[j * q + j].sqrt() } else { f64::NAN }).collect();
    let converged = converged && se.iter().all(|v| v.is_finite());
    Ok(GlmmFit { beta: theta[..p].to_vec(), se, sigma: theta[p].max(LN_SIGMA_MIN).exp(), loglik: -fx, converged })
}

/// Likelihood-ratio test of dropping column `drop` from `x`: `(statistic, p)` on 1 df, and the full fit.
pub fn glmm_lrt(y: &[f64], n: &[f64], x: &[f64], p: usize, group_of: &[usize], drop: usize) -> Result<(f64, f64, GlmmFit), String> {
    if drop >= p || p < 2 {
        return Err(format!("there is no column {drop} to drop from {p} (one must stay)"));
    }
    let mut full = fit_binomial_glmm(y, n, x, p, group_of)?;
    let xr: Vec<f64> = (0..y.len()).flat_map(|i| (0..p).filter(|&j| j != drop).map(move |j| x[i * p + j])).collect();
    let red = fit_binomial_glmm(y, n, &xr, p - 1, group_of)?;
    // the p-value rests on both models
    full.converged &= red.converged;
    let stat = (2.0 * (full.loglik - red.loglik)).max(0.0);
    Ok((stat, crate::distrib::chi2_sf(stat, 1.0), full))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gauss_hermite_integrates_polynomials_exactly() {
        let (z, w) = gauss_hermite(25);
        let int = |f: &dyn Fn(f64) -> f64| z.iter().zip(&w).map(|(&a, &b)| b * f(a)).sum::<f64>();
        let sp = std::f64::consts::PI.sqrt();
        assert!((int(&|_| 1.0) - sp).abs() < 1e-12 && (int(&|x| x * x) - sp / 2.0).abs() < 1e-12 && (int(&|x| x.powi(4)) - 0.75 * sp).abs() < 1e-11);
    }

    #[test]
    fn paired_subjects_match_the_scipy_quad_reference() {
        // tools/gen_glmm_reference.py: quad integration + Nelder-Mead/BFGS, independent of the quadrature here
        let y = [52.0, 71.0, 30.0, 49.0, 88.0, 120.0, 41.0, 66.0, 60.0, 70.0, 25.0, 47.0];
        let n = [510.0, 495.0, 480.0, 520.0, 505.0, 498.0, 515.0, 490.0, 500.0, 502.0, 470.0, 488.0];
        let subject = [0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5];
        let x: Vec<f64> = (0..12).flat_map(|i| [1.0, (i % 2) as f64]).collect();
        let (stat, p, full) = glmm_lrt(&y, &n, &x, 2, &subject, 1).unwrap();
        assert!((full.beta[0] - -2.27271975).abs() < 1e-5 && (full.beta[1] - 0.41589231).abs() < 1e-5, "{full:?}");
        assert!((full.sigma - 0.38474142).abs() < 1e-5 && (full.loglik - -47.11002283).abs() < 1e-6, "{full:?}");
        assert!((stat - 26.48915007).abs() < 1e-4 && (p / 2.65022459e-07 - 1.0).abs() < 1e-3, "{stat} {p}");
        assert!(full.converged && full.se[1] > 0.0 && full.se[1] < 0.2, "{full:?}");
    }

    #[test]
    fn no_subject_variation_sends_sigma_to_the_floor_and_matches_plain_logistic() {
        // identical true proportions per subject: sigma -> ~0 and beta is the ordinary pooled logistic fit
        let y = [50.0, 100.0, 50.0, 100.0, 50.0, 100.0];
        let n = [500.0; 6];
        let x: Vec<f64> = (0..6).flat_map(|i| [1.0, (i % 2) as f64]).collect();
        let f = fit_binomial_glmm(&y, &n, &x, 2, &[0, 0, 1, 1, 2, 2]).unwrap();
        let (l0, l1) = ((50.0f64 / 450.0).ln(), (100.0f64 / 400.0).ln());
        assert!(f.sigma < 0.01 && (f.beta[0] - l0).abs() < 1e-3 && (f.beta[1] - (l1 - l0)).abs() < 1e-3, "{f:?}");
    }
}
