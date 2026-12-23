//! ComBat batch correction, written from the paper: W. E. Johnson, C. Li & A. Rabinovic, "Adjusting batch effects in
//! microarray expression data using empirical Bayes methods", Biostatistics 8:118-127, 2007 (the parametric version).
//!
//! What it does, in plain words: every feature (a marker's median per file, a cluster's frequency, or a channel of
//! events) is modelled as `y = alpha + covariates * beta + gamma_batch + delta_batch * error`. Each batch can shift
//! the feature (`gamma`, location) and stretch its spread (`delta`, scale). Estimating those two numbers from one
//! batch and one feature alone is noisy, so ComBat borrows strength across features: per batch, the shifts of all
//! features are taken to come from one normal distribution and the squared stretches from one inverse-gamma
//! distribution, whose parameters are estimated from the data (empirical Bayes). Each feature's shift and stretch are
//! then pulled toward the batch's typical values (the posterior means), and removed. Covariates given by the caller
//! (for example disease group) are part of the model, so the differences they explain are kept, not corrected away.
//!
//! Steps (section 3 of the paper):
//! 1. Fit `y_g = X B_g` by least squares, `X = [batch indicators | covariates]`. The grand mean is
//!    `alpha_g = sum_i (n_i / n) B_{batch i, g}`, the pooled variance `sigma_g^2 = (1/n) sum (y - X B_g)^2`.
//! 2. Standardise: `Z = (y - alpha_g - C beta_g) / sigma_g`.
//! 3. Per batch and feature: `gamma_hat` = mean of `Z`, `delta_hat^2` = its sample variance (divisor `n_i - 1`).
//! 4. Priors per batch, by the method of moments over features: `gamma ~ N(gamma_bar, tau^2)`,
//!    `delta^2 ~ InvGamma(lambda, theta)` with `lambda = (V^2 + 2 S^2) / S^2`, `theta = (V^3 + V S^2) / S^2`, `V` and
//!    `S^2` the mean and sample variance of `delta_hat^2` over features.
//! 5. Posterior values, iterated to a fixed point from `delta_hat`:
//!    `gamma* = (n_i tau^2 gamma_hat + delta*^2 gamma_bar) / (n_i tau^2 + delta*^2)`,
//!    `delta*^2 = (theta + 0.5 sum_j (Z_j - gamma*)^2) / (n_i / 2 + lambda - 1)`.
//! 6. Adjusted data: `y* = sigma_g / delta* (Z - gamma*) + alpha_g + C beta_g`.
//!
//! A design where batch and covariates are confounded (a covariate, or a combination of covariates, is fully
//! determined by the batch) is refused: the model cannot tell a batch effect from a biological one, and any answer
//! would either erase the biology or leave the batch effect in. Only the parametric priors are implemented; there is
//! no silent switch to the non-parametric version.

use crate::linalg;

#[derive(Debug, Clone, PartialEq)]
pub struct ComBatOptions {
    /// Stop the empirical Bayes fixed point when `|change| <= tol * (1 + |value|)` for both gamma* and delta*^2.
    pub tol: f64,
    /// Refuse (with an error) when a feature has not converged after this many rounds.
    pub max_iter: usize,
}

impl Default for ComBatOptions {
    fn default() -> Self {
        ComBatOptions { tol: 1e-12, max_iter: 10_000 }
    }
}

/// The estimated priors of one batch (step 4).
#[derive(Debug, Clone, PartialEq)]
pub struct BatchPrior {
    /// The batch label as given.
    pub batch: usize,
    /// Observations in the batch.
    pub n: usize,
    /// Mean of the shifts over features.
    pub gamma_bar: f64,
    /// Sample variance of the shifts over features.
    pub tau2: f64,
    /// Inverse-gamma shape of the squared stretches.
    pub lambda: f64,
    /// Inverse-gamma scale of the squared stretches.
    pub theta: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ComBat {
    /// The corrected data, `n x g` row-major, same layout as the input.
    pub adjusted: Vec<f64>,
    /// One prior per batch, batches in ascending label order; rows of the `m x g` matrices below follow this order.
    pub priors: Vec<BatchPrior>,
    /// Per batch and feature (`m x g`): the raw shift, raw squared stretch, and their empirical Bayes values.
    pub gamma_hat: Vec<f64>,
    pub delta2_hat: Vec<f64>,
    pub gamma_star: Vec<f64>,
    pub delta2_star: Vec<f64>,
    /// Per feature: the grand mean `alpha_g` and the pooled standard deviation `sigma_g`.
    pub grand_mean: Vec<f64>,
    pub pooled_sd: Vec<f64>,
    /// Covariate coefficients (`p x g`), kept in the adjusted data.
    pub covariate_coef: Vec<f64>,
    /// The most fixed-point rounds any batch and feature needed.
    pub iterations: usize,
}

/// Reference (treatment) coding of a categorical covariate: one 0/1 column per level except the lowest, so the
/// columns can be passed as `covariates` without being collinear with the batch indicators. Returns the `n x k`
/// row-major matrix and `k` (the number of levels minus one).
pub fn one_hot(levels: &[usize]) -> (Vec<f64>, usize) {
    let mut lv: Vec<usize> = levels.to_vec();
    lv.sort_unstable();
    lv.dedup();
    let k = lv.len().saturating_sub(1);
    let mut out = vec![0.0; levels.len() * k];
    for (i, l) in levels.iter().enumerate() {
        if let Ok(pos) = lv.binary_search(l) {
            if pos > 0 {
                out[i * k + pos - 1] = 1.0;
            }
        }
    }
    (out, k)
}

/// Sample variance (divisor `n - 1`); `None` with fewer than two values.
fn sample_var(v: &[f64]) -> Option<f64> {
    if v.len() < 2 {
        return None;
    }
    let m = v.iter().sum::<f64>() / v.len() as f64;
    Some(v.iter().map(|x| (x - m) * (x - m)).sum::<f64>() / (v.len() - 1) as f64)
}

/// Says why `[batch indicators | covariates]` has no full column rank, naming covariates where it can.
fn explain_rank(cov: &[f64], p: usize, n: usize, rows_of: &[Vec<usize>]) -> String {
    let constant_within: Vec<usize> = (0..p)
        .filter(|&c| rows_of.iter().all(|rows| rows.iter().all(|&r| cov[r * p + c] == cov[rows[0] * p + c])))
        .collect();
    if !constant_within.is_empty() {
        let names: Vec<String> = constant_within.iter().map(|c| format!("covariate {}", c + 1)).collect();
        return format!(
            "batch and covariates are confounded: {} takes one value within every batch, so its effect cannot be told \
             apart from the batch effect; ComBat would either remove the biology or keep the batch effect",
            names.join(", ")
        );
    }
    // a single covariate is never collinear by itself unless it is all zero; several may be
    let alone = linalg::singular_values(&unit_columns(cov, n, p), n, p).unwrap_or_default();
    if p > 0 && alone.last().is_some_and(|s| *s <= 1e-9 * alone[0].max(f64::MIN_POSITIVE)) {
        return "the covariates are linearly dependent on each other (one is a combination of the others); drop the \
                redundant one"
            .into();
    }
    "batch and covariates are confounded: a combination of the covariates is fully determined by the batch, so its \
     effect cannot be told apart from the batch effect"
        .into()
}

/// Each column scaled to unit length (so the rank test does not depend on the covariates' units).
fn unit_columns(a: &[f64], n: usize, k: usize) -> Vec<f64> {
    let mut out = a.to_vec();
    for c in 0..k {
        let norm = (0..n).map(|r| a[r * k + c] * a[r * k + c]).sum::<f64>().sqrt();
        if norm > 0.0 {
            for r in 0..n {
                out[r * k + c] /= norm;
            }
        }
    }
    out
}

/// ComBat with parametric empirical Bayes priors.
///
/// * `data`: `n x g` row-major, one row per observation, one column per feature.
/// * `batch`: the batch of each row (any labels; at least two distinct, each with at least two rows).
/// * `covariates`: optional `(matrix, p)`, `n x p` row-major numeric columns to protect (use [`one_hot`] for a
///   categorical one). Do not add an intercept column: the batch indicators already carry it.
pub fn combat(data: &[f64], n: usize, g: usize, batch: &[usize], covariates: Option<(&[f64], usize)>, opt: &ComBatOptions) -> Result<ComBat, String> {
    fit(data, n, g, batch, covariates, opt).map_err(String::from)
}

/// Why a fit was refused. [`crate::cluster_combat`] uses the first kind to leave single markers out of a group.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ComBatError {
    /// These features (indices, ascending) have no variation left after batch and covariates.
    NoVariation(Vec<usize>),
    Other(String),
}

impl From<&str> for ComBatError {
    fn from(e: &str) -> Self {
        ComBatError::Other(e.into())
    }
}

impl From<String> for ComBatError {
    fn from(e: String) -> Self {
        ComBatError::Other(e)
    }
}

impl From<ComBatError> for String {
    fn from(e: ComBatError) -> String {
        match e {
            ComBatError::Other(s) => s,
            ComBatError::NoVariation(f) => {
                let names: Vec<String> = f.iter().map(|j| (j + 1).to_string()).collect();
                let (s, has, it) = if f.len() == 1 { ("", "has", "it") } else { ("s", "have", "them") };
                format!(
                    "feature{s} {} {has} no variation left once batch and covariates are accounted for; ComBat cannot standardise {it} (leave {it} out)",
                    names.join(", ")
                )
            }
        }
    }
}

pub(crate) fn fit(data: &[f64], n: usize, g: usize, batch: &[usize], covariates: Option<(&[f64], usize)>, opt: &ComBatOptions) -> Result<ComBat, ComBatError> {
    if n == 0 || g == 0 {
        return Err("ComBat needs at least one observation and one feature".into());
    }
    if data.len() != n * g {
        return Err(ComBatError::Other(format!("the data should hold {n} rows x {g} features = {} values, it holds {}", n * g, data.len())));
    }
    if batch.len() != n {
        return Err(ComBatError::Other(format!("there are {n} rows but {} batch labels", batch.len())));
    }
    if let Some(i) = data.iter().position(|v| !v.is_finite()) {
        return Err(ComBatError::Other(format!("row {} feature {} is not a finite number; remove or impute it first", i / g + 1, i % g + 1)));
    }
    if g < 2 {
        return Err("ComBat estimates its priors across features, so it needs at least two features".into());
    }
    if !(opt.tol > 0.0) || opt.max_iter == 0 {
        return Err("the tolerance must be positive and the iteration limit at least 1".into());
    }
    let (cov, p): (&[f64], usize) = covariates.unwrap_or((&[], 0));
    if cov.len() != n * p {
        return Err(ComBatError::Other(format!("the covariates should hold {n} rows x {p} columns = {} values, they hold {}", n * p, cov.len())));
    }
    if cov.iter().any(|v| !v.is_finite()) {
        return Err("a covariate is not a finite number".into());
    }

    let mut ids: Vec<usize> = batch.to_vec();
    ids.sort_unstable();
    ids.dedup();
    let m = ids.len();
    if m < 2 {
        return Err("all rows are in one batch; there is no batch effect to correct".into());
    }
    let bidx: Vec<usize> = batch.iter().map(|b| ids.binary_search(b).unwrap_or(0)).collect();
    let mut rows_of: Vec<Vec<usize>> = vec![Vec::new(); m];
    for (r, &b) in bidx.iter().enumerate() {
        rows_of[b].push(r);
    }
    if let Some(i) = rows_of.iter().position(|r| r.len() < 2) {
        return Err(ComBatError::Other(format!("batch {} has a single observation; its spread cannot be estimated (each batch needs at least two)", ids[i])));
    }
    let k = m + p;
    if n <= k {
        return Err(ComBatError::Other(format!("{n} observations cannot fit {m} batches and {p} covariates (need more rows than {k})")));
    }

    // Design X = [batch indicators | covariates] and its rank.
    let mut x = vec![0.0; n * k];
    for r in 0..n {
        x[r * k + bidx[r]] = 1.0;
        for c in 0..p {
            x[r * k + m + c] = cov[r * p + c];
        }
    }
    let sv = linalg::singular_values(&unit_columns(&x, n, k), n, k).map_err(|e| e.to_string())?;
    if sv.last().is_none_or(|s| *s <= 1e-9 * sv[0]) {
        return Err(explain_rank(cov, p, n, &rows_of).into());
    }

    // Step 1: least squares per feature, grand mean, pooled variance.
    let counts: Vec<f64> = rows_of.iter().map(|r| r.len() as f64).collect();
    let (mut alpha, mut sigma) = (vec![0.0; g], vec![0.0; g]);
    let mut beta = vec![0.0; p * g];
    let mut stand = vec![0.0; n * g];
    // per feature: the square of what rounding alone can add to a standardised value
    let mut noise2 = vec![0.0; g];
    let mut flat: Vec<usize> = Vec::new();
    for f in 0..g {
        let y: Vec<f64> = (0..n).map(|r| data[r * g + f]).collect();
        let b = linalg::lstsq(&x, n, k, &y).map_err(|e| format!("feature {}: {e}", f + 1))?;
        alpha[f] = (0..m).map(|i| counts[i] / n as f64 * b[i]).sum();
        let mut ss = 0.0;
        for r in 0..n {
            let fit: f64 = (0..k).map(|c| x[r * k + c] * b[c]).sum();
            ss += (y[r] - fit) * (y[r] - fit);
            stand[r * g + f] = alpha[f] + (0..p).map(|c| cov[r * p + c] * b[m + c]).sum::<f64>();
        }
        for c in 0..p {
            beta[c * g + f] = b[m + c];
        }
        sigma[f] = (ss / n as f64).sqrt();
        let scale = y.iter().fold(0.0f64, |a, v| a.max(v.abs())).max(f64::MIN_POSITIVE);
        if sigma[f] <= 1e-12 * scale {
            flat.push(f);
        }
        noise2[f] = (8.0 * f64::EPSILON * scale / sigma[f]).powi(2);
    }

    if !flat.is_empty() {
        return Err(ComBatError::NoVariation(flat));
    }

    // Step 2-3: standardise, raw shift and stretch per batch.
    let z: Vec<f64> = (0..n * g).map(|i| (data[i] - stand[i]) / sigma[i % g]).collect();
    let (mut gamma_hat, mut delta2_hat) = (vec![0.0; m * g], vec![0.0; m * g]);
    for i in 0..m {
        for f in 0..g {
            let v: Vec<f64> = rows_of[i].iter().map(|&r| z[r * g + f]).collect();
            gamma_hat[i * g + f] = v.iter().sum::<f64>() / v.len() as f64;
            delta2_hat[i * g + f] = sample_var(&v).unwrap_or(0.0);
        }
    }

    // Step 4-5: priors and posterior values per batch.
    let (mut gamma_star, mut delta2_star) = (vec![0.0; m * g], vec![0.0; m * g]);
    let mut priors = Vec::with_capacity(m);
    let mut iterations = 0;
    for i in 0..m {
        let gh = &gamma_hat[i * g..(i + 1) * g];
        let dh = &delta2_hat[i * g..(i + 1) * g];
        let gamma_bar = gh.iter().sum::<f64>() / g as f64;
        let tau2 = sample_var(gh).unwrap_or(0.0);
        let v = dh.iter().sum::<f64>() / g as f64;
        let s2 = sample_var(dh).unwrap_or(0.0);
        if v <= (noise2.iter().sum::<f64>() / g as f64).max(1e-24) {
            // dividing by such a "spread" would blow rounding errors up to the size of the data
            return Err(ComBatError::Other(format!("in batch {} no feature varies at all, so the batch's stretch cannot be estimated", ids[i])));
        }
        if !(s2 > 0.0) {
            return Err(ComBatError::Other(format!(
                "in batch {} every feature has the same spread, so the inverse-gamma prior on the batch's stretch cannot be estimated",
                ids[i]
            )));
        }
        let lambda = (v * v + 2.0 * s2) / s2;
        let theta = (v * v * v + v * s2) / s2;
        let ni = counts[i];
        for f in 0..g {
            let zs: Vec<f64> = rows_of[i].iter().map(|&r| z[r * g + f]).collect();
            let (mut gs, mut ds) = (gh[f], dh[f]);
            let mut done = false;
            for it in 1..=opt.max_iter {
                let g_new = (ni * tau2 * gh[f] + ds * gamma_bar) / (ni * tau2 + ds);
                let ss: f64 = zs.iter().map(|v| (v - g_new) * (v - g_new)).sum();
                let d_new = (theta + 0.5 * ss) / (ni / 2.0 + lambda - 1.0);
                let conv = (g_new - gs).abs() <= opt.tol * (1.0 + g_new.abs()) && (d_new - ds).abs() <= opt.tol * (1.0 + d_new.abs());
                gs = g_new;
                ds = d_new;
                if conv {
                    iterations = iterations.max(it);
                    done = true;
                    break;
                }
            }
            if !done || !gs.is_finite() || !(ds > 0.0) {
                return Err(ComBatError::Other(format!("the empirical Bayes estimates for batch {} feature {} did not converge in {} rounds", ids[i], f + 1, opt.max_iter)));
            }
            gamma_star[i * g + f] = gs;
            delta2_star[i * g + f] = ds;
        }
        priors.push(BatchPrior { batch: ids[i], n: rows_of[i].len(), gamma_bar, tau2, lambda, theta });
    }

    // Step 6: adjust.
    let mut adjusted = vec![0.0; n * g];
    for r in 0..n {
        let i = bidx[r];
        for f in 0..g {
            let q = i * g + f;
            adjusted[r * g + f] = sigma[f] / delta2_star[q].sqrt() * (z[r * g + f] - gamma_star[q]) + stand[r * g + f];
        }
    }
    Ok(ComBat { adjusted, priors, gamma_hat, delta2_hat, gamma_star, delta2_star, grand_mean: alpha, pooled_sd: sigma, covariate_coef: beta, iterations })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    /// A normal deviate from the seeded generator (Box-Muller).
    fn normal(r: &mut Rng) -> f64 {
        let u = r.next_f64().max(1e-300);
        (-2.0 * u.ln()).sqrt() * (std::f64::consts::TAU * r.next_f64()).cos()
    }

    /// Three batches of 12, 15 and 20 rows, 6 features, each batch shifting and stretching every feature.
    fn batches(seed: u64) -> (Vec<f64>, Vec<usize>, usize, usize) {
        let mut r = Rng::new(seed);
        let sizes = [12, 15, 20];
        let (n, g) = (sizes.iter().sum::<usize>(), 6);
        let mut data = Vec::with_capacity(n * g);
        let mut batch = Vec::with_capacity(n);
        for (b, &s) in sizes.iter().enumerate() {
            for _ in 0..s {
                batch.push(b * 10 + 3);
                for f in 0..g {
                    let shift = [0.0, 2.0, -1.5][b] + 0.3 * f as f64 * b as f64;
                    let scale = [1.0, 1.8, 0.6][b];
                    data.push(5.0 + f as f64 + shift + scale * normal(&mut r));
                }
            }
        }
        (data, batch, n, g)
    }

    fn batch_mean(v: &[f64], batch: &[usize], g: usize, b: usize, f: usize) -> f64 {
        let rows: Vec<usize> = (0..batch.len()).filter(|&r| batch[r] == b).collect();
        rows.iter().map(|&r| v[r * g + f]).sum::<f64>() / rows.len() as f64
    }

    #[test]
    fn each_feature_in_its_own_units_and_rows_in_any_order_give_the_same_correction() {
        // Known answer from the model: y_f -> a_f y_f + b_f (a_f > 0) leaves the standardised data Z, the priors and
        // the posterior values unchanged, so the adjusted feature is exactly a_f * adjusted_f + b_f. Reordering the
        // rows reorders the output and changes nothing else.
        let (data, batch, n, g) = batches(11);
        let base = combat(&data, n, g, &batch, None, &ComBatOptions::default()).unwrap();
        let (a, b) = ([0.5, 2.0, 10.0, 1.0, 0.01, 3.0], [1.0, -20.0, 0.0, 4.5, 100.0, -3.0]);
        let units: Vec<f64> = (0..n * g).map(|i| a[i % g] * data[i] + b[i % g]).collect();
        let after = combat(&units, n, g, &batch, None, &ComBatOptions::default()).unwrap();
        for i in 0..n * g {
            let want = a[i % g] * base.adjusted[i] + b[i % g];
            assert!((after.adjusted[i] - want).abs() < 1e-9 * (1.0 + want.abs()), "value {i}: {} vs {want}", after.adjusted[i]);
        }
        let order: Vec<usize> = (0..n).rev().collect();
        let shuffled: Vec<f64> = order.iter().flat_map(|&r| data[r * g..(r + 1) * g].to_vec()).collect();
        let sb: Vec<usize> = order.iter().map(|&r| batch[r]).collect();
        let res = combat(&shuffled, n, g, &sb, None, &ComBatOptions::default()).unwrap();
        for (k, &r) in order.iter().enumerate() {
            for f in 0..g {
                assert!((res.adjusted[k * g + f] - base.adjusted[r * g + f]).abs() < 1e-10);
            }
        }
    }

    #[test]
    fn scaling_and_shifting_all_data_carries_through_exactly() {
        let (data, batch, n, g) = batches(12);
        let base = combat(&data, n, g, &batch, None, &ComBatOptions::default()).unwrap();
        let lin: Vec<f64> = data.iter().map(|v| 3.0 * v - 40.0).collect();
        let after = combat(&lin, n, g, &batch, None, &ComBatOptions::default()).unwrap();
        for (a, b) in after.adjusted.iter().zip(&base.adjusted) {
            assert!((a - (3.0 * b - 40.0)).abs() < 1e-9, "{a} vs {}", 3.0 * b - 40.0);
        }
        assert_eq!(after.gamma_star.len(), base.gamma_star.len());
        for (a, b) in after.gamma_star.iter().zip(&base.gamma_star) {
            assert!((a - b).abs() < 1e-9, "standardised shifts do not depend on units");
        }
    }

    #[test]
    fn batch_differences_shrink_and_the_posterior_satisfies_its_own_equations() {
        let (data, batch, n, g) = batches(13);
        let opt = ComBatOptions::default();
        let res = combat(&data, n, g, &batch, None, &opt).unwrap();
        for f in 0..g {
            let before = (batch_mean(&data, &batch, g, 3, f) - batch_mean(&data, &batch, g, 23, f)).abs();
            let after = (batch_mean(&res.adjusted, &batch, g, 3, f) - batch_mean(&res.adjusted, &batch, g, 23, f)).abs();
            assert!(after < 0.25 * before, "feature {f}: batch gap {before} -> {after}");
        }
        // the fixed point holds at the returned values
        for (i, pr) in res.priors.iter().enumerate() {
            for f in 0..g {
                let q = i * g + f;
                let (gs, ds, ni) = (res.gamma_star[q], res.delta2_star[q], pr.n as f64);
                let g_want = (ni * pr.tau2 * res.gamma_hat[q] + ds * pr.gamma_bar) / (ni * pr.tau2 + ds);
                assert!((gs - g_want).abs() < 1e-10);
            }
        }
    }

    #[test]
    fn a_protected_covariate_survives_correction() {
        // group 1 rows are 4 units higher in feature 0, spread unevenly over the batches
        let (mut data, batch, n, g) = batches(14);
        let groups: Vec<usize> = (0..n).map(|r| usize::from(r % 3 == 0 || r % 7 == 0)).collect();
        for r in 0..n {
            data[r * g] += 4.0 * groups[r] as f64;
        }
        let (cov, p) = one_hot(&groups);
        assert_eq!(p, 1);
        let res = combat(&data, n, g, &batch, Some((&cov, p)), &ComBatOptions::default()).unwrap();
        assert!((res.covariate_coef[0] - 4.0).abs() < 1.0, "{}", res.covariate_coef[0]);
        let mean_of = |grp: usize| {
            let rows: Vec<usize> = (0..n).filter(|&r| groups[r] == grp).collect();
            rows.iter().map(|&r| res.adjusted[r * g]).sum::<f64>() / rows.len() as f64
        };
        let gap = mean_of(1) - mean_of(0);
        assert!((gap - 4.0).abs() < 1.0, "the group difference should remain about 4, got {gap}");
    }

    #[test]
    fn same_input_same_output() {
        let (data, batch, n, g) = batches(15);
        let a = combat(&data, n, g, &batch, None, &ComBatOptions::default()).unwrap();
        let b = combat(&data, n, g, &batch, None, &ComBatOptions::default()).unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn confounded_designs_are_refused_with_the_reason() {
        let (data, batch, n, g) = batches(16);
        // a covariate that is constant within every batch (e.g. each batch is one disease group)
        let cov: Vec<f64> = batch.iter().map(|&b| if b == 3 { 1.0 } else { 0.0 }).collect();
        let e = combat(&data, n, g, &batch, Some((&cov, 1)), &ComBatOptions::default()).unwrap_err();
        assert!(e.contains("confounded") && e.contains("covariate 1"), "{e}");
        // an intercept column is in the span of the batch indicators
        let ones = vec![1.0; n];
        assert!(combat(&data, n, g, &batch, Some((&ones, 1)), &ComBatOptions::default()).unwrap_err().contains("confounded"));
        // two covariates that vary within batches but are each other's double
        let mut r = Rng::new(3);
        let c1: Vec<f64> = (0..n).map(|_| normal(&mut r)).collect();
        let two: Vec<f64> = c1.iter().flat_map(|v| [*v, 2.0 * v]).collect();
        let e = combat(&data, n, g, &batch, Some((&two, 2)), &ComBatOptions::default()).unwrap_err();
        assert!(e.contains("linearly dependent"), "{e}");
        // a covariate that is a combination of batch indicators but not constant per batch cannot exist; a sum of a
        // within-batch-constant and a free covariate is confounded as a combination
        let mix: Vec<f64> = (0..n).flat_map(|i| [c1[i], c1[i] + if batch[i] == 23 { 5.0 } else { 0.0 }]).collect();
        let e = combat(&data, n, g, &batch, Some((&mix, 2)), &ComBatOptions::default()).unwrap_err();
        assert!(e.contains("confounded"), "{e}");
    }

    #[test]
    fn bad_input_is_an_error_not_a_panic() {
        let (data, batch, n, g) = batches(17);
        let o = ComBatOptions::default();
        assert!(combat(&[], 0, 0, &[], None, &o).is_err());
        assert!(combat(&data[1..], n, g, &batch, None, &o).unwrap_err().contains("should hold"));
        assert!(combat(&data, n, g, &batch[1..], None, &o).unwrap_err().contains("batch labels"));
        let mut nan = data.clone();
        nan[7] = f64::NAN;
        assert!(combat(&nan, n, g, &batch, None, &o).unwrap_err().contains("row 2 feature 2"));
        assert!(combat(&data, n, g, &vec![1; n], None, &o).unwrap_err().contains("one batch"));
        let mut lone = batch.clone();
        lone[0] = 99;
        assert!(combat(&data, n, g, &lone, None, &o).unwrap_err().contains("single observation"));
        let one_feature: Vec<f64> = (0..n).map(|r| data[r * g]).collect();
        assert!(combat(&one_feature, n, 1, &batch, None, &o).unwrap_err().contains("two features"));
        let mut flat = data.clone();
        for r in 0..n {
            flat[r * g + 4] = 2.0;
        }
        assert!(combat(&flat, n, g, &batch, None, &o).unwrap_err().contains("feature 5"));
        let wide = vec![0.5; n * 50];
        assert!(combat(&data, n, g, &batch, Some((&wide, 50)), &o).unwrap_err().contains("cannot fit"));
        assert!(combat(&data, n, g, &batch, None, &ComBatOptions { tol: f64::NAN, max_iter: 10 }).is_err());
    }

    #[test]
    fn real_looking_edge_cases() {
        let (data, batch, n, g) = batches(21);
        let o = ComBatOptions::default();
        // zero column, constant column, constant within each batch only: refused by name, never NaN
        for (what, f) in [("zero", 0usize), ("constant", 1), ("constant per batch", 2)] {
            let mut x = data.clone();
            for r in 0..n {
                x[r * g + f] = [0.0, 0.1, batch[r] as f64 * 0.1][f];
            }
            let e = combat(&x, n, g, &batch, None, &o).unwrap_err();
            assert!(e.contains(&format!("feature {}", f + 1)), "{what}: {e}");
        }
        // one event, one batch
        assert!(combat(&data[..g], 1, g, &batch[..1], None, &o).unwrap_err().contains("one batch"));
        // a feature that is constant (saturated) in one batch only: finite, and that batch's values stay equal
        let mut x = data.clone();
        for r in 0..n {
            if batch[r] == 13 {
                x[r * g + 3] = 7.0;
            }
        }
        let res = combat(&x, n, g, &batch, None, &o).unwrap();
        assert!(res.adjusted.iter().all(|v| v.is_finite()));
        let flat: Vec<f64> = (0..n).filter(|&r| batch[r] == 13).map(|r| res.adjusted[r * g + 3]).collect();
        assert!(flat.iter().all(|v| (v - flat[0]).abs() < 1e-9), "{flat:?}");
        // every feature constant in one batch: no spread to estimate the prior from, said so
        let mut dead = data.clone();
        for r in 0..n {
            if batch[r] == 13 {
                dead[r * g..(r + 1) * g].fill(1.0);
            }
        }
        assert!(combat(&dead, n, g, &batch, None, &o).unwrap_err().contains("batch 13"));
        // two features that are copies of each other (an exact tie of the spreads over features)
        let twin: Vec<f64> = (0..n).flat_map(|r| [data[r * g], data[r * g]]).collect();
        match combat(&twin, n, 2, &batch, None, &o) {
            Ok(r) => assert!(r.adjusted.iter().all(|v| v.is_finite())),
            Err(e) => assert!(e.contains("same spread"), "{e}"),
        }
        // integer readings and a channel on a large offset (time-like)
        let ints: Vec<f64> = data.iter().enumerate().map(|(i, v)| if i % g == 5 { 1e7 + v } else { (v * 10.0).round() }).collect();
        assert!(combat(&ints, n, g, &batch, None, &o).unwrap().adjusted.iter().all(|v| v.is_finite()));
    }

    #[test]
    fn one_hot_uses_the_lowest_level_as_reference() {
        let (m, k) = one_hot(&[2, 5, 2, 9]);
        assert_eq!(k, 2);
        assert_eq!(m, vec![0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0]);
        assert_eq!(one_hot(&[4, 4]).1, 0);
    }
}
