//! Generalised linear models for sample-level cytometry statistics: differential abundance (a population's count out
//! of its parent count, per sample) and differential state (a per-sample marker summary), with covariates such as
//! age, sex and batch. The experimental unit is the sample or subject, never the cell: cells of one sample are not
//! independent replicates, so every model here has one row per sample (the point made by diffcyt, Weber et al. 2019,
//! Commun Biol 2:183, and by MASC, Fonseka et al. 2018, Sci Transl Med 10:eaaq0305).
//!
//! Written from textbook GLM theory (McCullagh & Nelder 1989, *Generalized Linear Models*, 2nd ed.; Agresti 2015,
//! *Foundations of Linear and Generalized Linear Models*) and, for the moderated t, from the formulas of Smyth 2004
//! (Stat Appl Genet Mol Biol 3:3). No code was taken from edgeR, limma or diffcyt (all GPL).
//!
//! * [`Design`] builds the model matrix from named columns: intercept, numeric covariates, factors in treatment coding
//!   with patsy/statsmodels column names (`group[T.B]`). A rank-deficient design is refused with the aliased columns
//!   named, because a fit that silently drops a column reports a coefficient that means something else.
//! * [`fit_glm`] is iteratively reweighted least squares (Fisher scoring). Each weighted least-squares step is solved
//!   by Householder QR, never the normal equations, which square the condition number of a design that mixes an
//!   intercept with an uncentred covariate such as age. Families: Gaussian (identity), binomial (logit, counts out of
//!   per-sample totals), Poisson (log, offset = log total), negative binomial (log; Var = mu + alpha mu^2) with fixed
//!   alpha or alpha estimated by maximum likelihood, and quasi-binomial / quasi-Poisson (dispersion = Pearson
//!   chi-square / (n - p)).
//! * Standard errors are `sqrt(phi diag((X' W X)^-1))` with the expected information - the usual GLM choice, and the
//!   one statsmodels' GLM makes. Wald p-values use Student t with n - p degrees of freedom where the dispersion is
//!   estimated (Gaussian, quasi) and the normal distribution otherwise.
//! * [`wald_contrast`], [`wald_test`], [`lr_test`] and [`f_test`] test single contrasts, several at once, and nested
//!   models; [`moderated_t`] shares variance information across populations (Smyth 2004); [`abundance_test`] runs a
//!   whole differential-abundance analysis.
//!
//! Multiple-testing adjustment is left to the caller ([`crate::ptest::p_adjust`]). Pinned to statsmodels 0.14 and to a
//! numpy transcription of Smyth's formulas in `tests/glm_reference.rs`.

use crate::distrib::{chi2_sf, f_sf, norm_ppf, t_ppf, t_two_sided};
use crate::htest::{ln_gamma, normal_sf};
use std::f64::consts::PI;

// ---- special functions ------------------------------------------------------------------------------------------
//
// psi, psi' and psi'' by the recurrence psi(x) = psi(x + 1) - 1/x (and its derivatives) up to x >= 12, then the
// asymptotic (Stirling) series with Bernoulli-number coefficients (Abramowitz & Stegun 6.3.18, 6.4.12). At x = 12
// the first omitted term is below 1e-18 relative, so the series is accurate to rounding.

/// Digamma `psi(x) = d/dx ln Gamma(x)`. Poles (0, -1, -2, ...) give NaN.
pub fn digamma(x: f64) -> f64 {
    if x.is_nan() || x == f64::NEG_INFINITY {
        return f64::NAN;
    }
    if x == f64::INFINITY {
        return f64::INFINITY;
    }
    if x <= 0.0 {
        if x == x.floor() {
            return f64::NAN;
        }
        // reflection: psi(1 - x) - psi(x) = pi cot(pi x)
        return digamma(1.0 - x) - PI / (PI * x).tan();
    }
    let (mut x, mut acc) = (x, 0.0);
    while x < 12.0 {
        acc -= 1.0 / x;
        x += 1.0;
    }
    let r2 = 1.0 / (x * x);
    let series = r2 * (1.0 / 12.0 - r2 * (1.0 / 120.0 - r2 * (1.0 / 252.0 - r2 * (1.0 / 240.0 - r2 * (1.0 / 132.0 - r2 * (691.0 / 32760.0 - r2 / 12.0))))));
    acc + x.ln() - 0.5 / x - series
}

/// Trigamma `psi'(x)`. Poles give NaN.
pub fn trigamma(x: f64) -> f64 {
    if x.is_nan() || x == f64::NEG_INFINITY {
        return f64::NAN;
    }
    if x == f64::INFINITY {
        return 0.0;
    }
    if x <= 0.0 {
        if x == x.floor() {
            return f64::NAN;
        }
        // reflection: psi'(1 - x) + psi'(x) = pi^2 / sin^2(pi x)
        let s = (PI * x).sin();
        return PI * PI / (s * s) - trigamma(1.0 - x);
    }
    let (mut x, mut acc) = (x, 0.0);
    while x < 12.0 {
        acc += 1.0 / (x * x);
        x += 1.0;
    }
    let r = 1.0 / x;
    let r2 = r * r;
    let series = r * r2 * (1.0 / 6.0 - r2 * (1.0 / 30.0 - r2 * (1.0 / 42.0 - r2 * (1.0 / 30.0 - r2 * (5.0 / 66.0 - r2 * (691.0 / 2730.0 - r2 * 7.0 / 6.0))))));
    acc + r + 0.5 * r2 + series
}

/// Tetragamma `psi''(x)` for `x > 0` (NaN otherwise); needed only by the Newton step of [`trigamma_inverse`].
pub fn tetragamma(x: f64) -> f64 {
    if !(x > 0.0) {
        return f64::NAN;
    }
    if x == f64::INFINITY {
        return 0.0;
    }
    let (mut x, mut acc) = (x, 0.0);
    while x < 12.0 {
        acc -= 2.0 / (x * x * x);
        x += 1.0;
    }
    let r = 1.0 / x;
    let r2 = r * r;
    let series = r2 * r2 * (0.5 - r2 * (1.0 / 6.0 - r2 * (1.0 / 6.0 - r2 * (0.3 - r2 * (5.0 / 6.0 - r2 * (691.0 / 210.0 - r2 * 17.5))))));
    acc - r2 - r * r2 - series
}

/// The `y > 0` with `psi'(y) = x`, for `x > 0` (NaN otherwise). Newton's method on `1 / psi'(y)`, which is close to
/// linear in `y`, from `y = 0.5 + 1/x` (the scheme in the appendix of Smyth 2004): the step is
/// `psi'(y) (1 - psi'(y)/x) / psi''(y)`, and from that start the iterates approach the root monotonically.
pub fn trigamma_inverse(x: f64) -> f64 {
    if !(x > 0.0) {
        return f64::NAN;
    }
    if x == f64::INFINITY {
        return 0.0;
    }
    let mut y = 0.5 + 1.0 / x;
    for _ in 0..200 {
        let tri = trigamma(y);
        let step = tri * (1.0 - tri / x) / tetragamma(y);
        let next = if y + step > 0.0 { y + step } else { 0.5 * y }; // never leave the domain
        if !next.is_finite() {
            return f64::NAN;
        }
        if (next - y).abs() <= 1e-15 * next {
            return next;
        }
        y = next;
    }
    y
}

/// `psi(y + r) - psi(r)`. For a whole count `y` this is exactly `sum 1/(r + k)`, `k < y`, which keeps full precision
/// when `r` is large (a nearly-Poisson negative binomial), where the difference of two digammas would cancel. Above
/// 2e4 events the sum would cost more than it saves (the profile search evaluates this ~70 times per sample), and
/// there `y` is no longer small against `r` for any alpha above 1e-4, so the plain difference keeps its digits.
fn digamma_diff(y: f64, r: f64) -> f64 {
    if y >= 0.0 && y == y.floor() && y <= 2e4 {
        (0..y as usize).map(|k| 1.0 / (r + k as f64)).sum()
    } else {
        digamma(y + r) - digamma(r)
    }
}

/// `ln Gamma(y + r) - ln Gamma(r)`, by the same exact sum for a whole count.
fn ln_gamma_diff(y: f64, r: f64) -> f64 {
    if y >= 0.0 && y == y.floor() && y <= 2e4 {
        (0..y as usize).map(|k| (r + k as f64).ln()).sum()
    } else {
        ln_gamma(y + r) - ln_gamma(r)
    }
}

/// `ln(1 + e^t)` without overflow or loss of precision.
fn softplus(t: f64) -> f64 {
    if t > 0.0 {
        t + (-t).exp().ln_1p()
    } else {
        t.exp().ln_1p()
    }
}

fn logistic(t: f64) -> f64 {
    if t >= 0.0 {
        1.0 / (1.0 + (-t).exp())
    } else {
        let e = t.exp();
        e / (1.0 + e)
    }
}

/// Two-sided p of a z (df infinite) or t statistic. Above 1e7 df, t and normal agree to better than 1e-7 relative,
/// and the incomplete beta is slow there, so the normal tail is used.
fn two_sided(stat: f64, df: f64) -> f64 {
    if stat.is_nan() {
        return f64::NAN;
    }
    if df.is_infinite() || df > 1e7 {
        (2.0 * normal_sf(stat.abs())).min(1.0)
    } else {
        t_two_sided(stat, df)
    }
}

/// Two-sided critical value for a confidence `level`.
fn critical(level: f64, df: f64) -> f64 {
    let q = 0.5 + level / 2.0;
    if df.is_infinite() || df > 1e7 {
        norm_ppf(q)
    } else {
        t_ppf(q, df)
    }
}

fn check_level(level: f64) -> Result<(), String> {
    if level > 0.0 && level < 1.0 {
        Ok(())
    } else {
        Err(format!("the confidence level must lie between 0 and 1 (got {level})"))
    }
}

// ---- dense linear algebra ------------------------------------------------------------------------------------------

fn norm2(v: &[f64]) -> f64 {
    // scaled, so a column of large counts cannot overflow the sum of squares
    let s = v.iter().fold(0.0f64, |m, x| m.max(x.abs()));
    if s == 0.0 || !s.is_finite() {
        return s;
    }
    s * v.iter().map(|x| (x / s) * (x / s)).sum::<f64>().sqrt()
}

fn reflect(x: &mut [f64], start: usize, v: &[f64], vv: f64) {
    if vv == 0.0 {
        return;
    }
    let d: f64 = v.iter().zip(&x[start..]).map(|(a, b)| a * b).sum();
    let f = 2.0 * d / vv;
    for (xi, vi) in x[start..].iter_mut().zip(v) {
        *xi -= f * vi;
    }
}

/// Householder QR of an `m x n` row-major matrix with limited pivoting (as LINPACK's `dqrdc2`): a column whose part
/// orthogonal to the columns already accepted is below `tol` times its own norm is set aside as aliased, and the
/// others keep the caller's order - so an aliased column can be reported by name rather than silently dropped.
pub struct Qr {
    /// Indices of the accepted (linearly independent) columns, in order.
    pub kept: Vec<usize>,
    /// Indices of the columns that are (numerically) combinations of earlier ones.
    pub aliased: Vec<usize>,
    /// `k x k` upper-triangular R of the kept columns, row-major.
    r: Vec<f64>,
    reflectors: Vec<(usize, Vec<f64>, f64)>,
}

impl Qr {
    pub fn new(a: &[f64], m: usize, n: usize, tol: f64) -> Qr {
        let mut reflectors: Vec<(usize, Vec<f64>, f64)> = Vec::new();
        let (mut kept, mut aliased, mut rcols) = (Vec::new(), Vec::new(), Vec::<Vec<f64>>::new());
        for j in 0..n {
            let mut col: Vec<f64> = (0..m).map(|i| a.get(i * n + j).copied().unwrap_or(f64::NAN)).collect();
            let orig = norm2(&col);
            for (s, v, vv) in &reflectors {
                reflect(&mut col, *s, v, *vv);
            }
            let k = reflectors.len();
            let rest = if k < m { norm2(&col[k..]) } else { 0.0 };
            if !(orig > 0.0) || !orig.is_finite() || !(rest > tol * orig) {
                aliased.push(j);
                continue;
            }
            let alpha = if col[k] > 0.0 { -rest } else { rest };
            let mut v = col[k..].to_vec();
            v[0] -= alpha;
            let vv = v.iter().map(|t| t * t).sum::<f64>();
            let mut rc = col[..k].to_vec();
            rc.push(alpha);
            rcols.push(rc);
            kept.push(j);
            reflectors.push((k, v, vv));
        }
        let kk = kept.len();
        let mut r = vec![0.0; kk * kk];
        for (c, rc) in rcols.iter().enumerate() {
            for (i, val) in rc.iter().enumerate() {
                r[i * kk + c] = *val;
            }
        }
        Qr { kept, aliased, r, reflectors }
    }

    /// `Q' b`.
    pub fn qt(&self, b: &[f64]) -> Vec<f64> {
        let mut out = b.to_vec();
        for (s, v, vv) in &self.reflectors {
            reflect(&mut out, *s, v, *vv);
        }
        out
    }

    /// Least-squares coefficients of the kept columns for right-hand side `b`.
    pub fn solve(&self, b: &[f64]) -> Vec<f64> {
        let k = self.kept.len();
        let qtb = self.qt(b);
        let mut x = vec![0.0; k];
        for i in (0..k).rev() {
            let mut s = qtb[i];
            for j in i + 1..k {
                s -= self.r[i * k + j] * x[j];
            }
            x[i] = s / self.r[i * k + i];
        }
        x
    }

    /// `R^-1` (upper triangular, `k x k` row-major), by back substitution column by column.
    pub fn r_inverse(&self) -> Vec<f64> {
        let k = self.kept.len();
        let mut u = vec![0.0; k * k];
        for j in 0..k {
            u[j * k + j] = 1.0 / self.r[j * k + j];
            for i in (0..j).rev() {
                let s: f64 = (i + 1..=j).map(|l| self.r[i * k + l] * u[l * k + j]).sum();
                u[i * k + j] = -s / self.r[i * k + i];
            }
        }
        u
    }

    /// `(A' A)^-1 = R^-1 R^-T` for the kept columns: the unscaled covariance of least-squares coefficients.
    pub fn ata_inverse(&self) -> Vec<f64> {
        let k = self.kept.len();
        let u = self.r_inverse();
        let mut out = vec![0.0; k * k];
        for i in 0..k {
            for j in i..k {
                let s: f64 = (j..k).map(|l| u[i * k + l] * u[j * k + l]).sum();
                out[i * k + j] = s;
                out[j * k + i] = s;
            }
        }
        out
    }
}

/// Cholesky factor `L` (lower triangular, row-major) of a symmetric positive-definite `n x n` matrix.
pub fn cholesky(a: &[f64], n: usize) -> Result<Vec<f64>, String> {
    if a.len() != n * n {
        return Err(format!("cholesky needs an {n} x {n} matrix ({} values given)", a.len()));
    }
    let scale = (0..n).map(|i| a[i * n + i].abs()).fold(0.0f64, f64::max);
    let mut l = vec![0.0; n * n];
    for j in 0..n {
        let d = a[j * n + j] - (0..j).map(|k| l[j * n + k] * l[j * n + k]).sum::<f64>();
        if !(d > scale * n as f64 * f64::EPSILON) {
            return Err("the matrix is not positive definite (its rows are linearly dependent)".into());
        }
        let d = d.sqrt();
        l[j * n + j] = d;
        for i in j + 1..n {
            let s = a[i * n + j] - (0..j).map(|k| l[i * n + k] * l[j * n + k]).sum::<f64>();
            l[i * n + j] = s / d;
        }
    }
    Ok(l)
}

/// Solve `L L' x = b` given the Cholesky factor `L`.
pub fn cholesky_solve(l: &[f64], n: usize, b: &[f64]) -> Vec<f64> {
    let mut y = vec![0.0; n];
    for i in 0..n {
        y[i] = (b[i] - (0..i).map(|k| l[i * n + k] * y[k]).sum::<f64>()) / l[i * n + i];
    }
    for i in (0..n).rev() {
        y[i] = (y[i] - (i + 1..n).map(|k| l[k * n + i] * y[k]).sum::<f64>()) / l[i * n + i];
    }
    y
}

/// `(X' W X)^-1` for an `n x p` row-major `X` and non-negative weights `w`, through the QR of `sqrt(W) X` (accurate
/// even when `X' W X` itself would be badly conditioned).
pub fn xtwx_inverse(x: &[f64], n: usize, p: usize, w: &[f64]) -> Result<Vec<f64>, String> {
    if x.len() != n * p || w.len() != n {
        return Err(format!("xtwx_inverse needs X {n} x {p} and {n} weights"));
    }
    if w.iter().any(|v| !(*v >= 0.0) || !v.is_finite()) {
        return Err("weights must be finite and non-negative".into());
    }
    let a: Vec<f64> = (0..n * p).map(|k| x[k] * w[k / p].sqrt()).collect();
    let qr = Qr::new(&a, n, p, 1e-10);
    if !qr.aliased.is_empty() {
        return Err("X' W X is singular: the weighted columns are linearly dependent".into());
    }
    Ok(qr.ata_inverse())
}

// ---- design matrix ------------------------------------------------------------------------------------------------

/// A model matrix: `n` rows (samples) by `p` named columns, row-major.
#[derive(Debug, Clone, PartialEq)]
pub struct Design {
    n: usize,
    p: usize,
    x: Vec<f64>,
    names: Vec<String>,
}

enum Term {
    Numeric(String, Vec<f64>),
    Factor(String, Vec<String>, Option<String>),
}

/// Builds a [`Design`] column by column; errors are collected and reported by [`DesignBuilder::build`].
pub struct DesignBuilder {
    n: usize,
    intercept: bool,
    terms: Vec<Term>,
}

impl Design {
    /// Start a design for `n` samples, with an intercept (call [`DesignBuilder::no_intercept`] to drop it).
    pub fn builder(n: usize) -> DesignBuilder {
        DesignBuilder { n, intercept: true, terms: Vec::new() }
    }

    /// A design from explicit columns (each of length `n`), checked for rank like a built one.
    pub fn from_columns(names: &[&str], columns: &[Vec<f64>]) -> Result<Design, String> {
        if names.len() != columns.len() {
            return Err(format!("{} column names for {} columns", names.len(), columns.len()));
        }
        let n = columns.first().map_or(0, |c| c.len());
        for (name, c) in names.iter().zip(columns) {
            if c.len() != n {
                return Err(format!("column '{name}' has {} values; the first column has {n}", c.len()));
            }
            if c.iter().any(|v| !v.is_finite()) {
                return Err(format!("column '{name}' contains a missing or non-finite value"));
            }
        }
        let p = columns.len();
        let x = (0..n * p).map(|k| columns[k % p][k / p]).collect();
        let d = Design { n, p, x, names: names.iter().map(|s| s.to_string()).collect() };
        d.check()?;
        Ok(d)
    }

    pub fn n(&self) -> usize {
        self.n
    }
    pub fn p(&self) -> usize {
        self.p
    }
    pub fn names(&self) -> &[String] {
        &self.names
    }
    /// The matrix, row-major `n x p`.
    pub fn matrix(&self) -> &[f64] {
        &self.x
    }
    pub fn index_of(&self, name: &str) -> Option<usize> {
        self.names.iter().position(|s| s == name)
    }

    /// A contrast vector from `(column name, weight)` pairs, e.g. `[("batch[T.b2]", 1.0), ("batch[T.b3]", -1.0)]`.
    pub fn contrast(&self, terms: &[(&str, f64)]) -> Result<Vec<f64>, String> {
        let mut c = vec![0.0; self.p];
        for (name, w) in terms {
            match self.index_of(name) {
                Some(j) => c[j] += w,
                None => return Err(format!("the design has no column '{name}' (columns: {})", self.names.join(", "))),
            }
        }
        Ok(c)
    }

    /// The design with the named columns removed (for a reduced model in a likelihood-ratio test).
    pub fn without(&self, drop: &[&str]) -> Result<Design, String> {
        for d in drop {
            if self.index_of(d).is_none() {
                return Err(format!("the design has no column '{d}'"));
            }
        }
        let keep: Vec<usize> = (0..self.p).filter(|&j| !drop.contains(&self.names[j].as_str())).collect();
        let names: Vec<&str> = keep.iter().map(|&j| self.names[j].as_str()).collect();
        let cols: Vec<Vec<f64>> = keep.iter().map(|&j| (0..self.n).map(|i| self.x[i * self.p + j]).collect()).collect();
        if cols.is_empty() {
            return Err("removing those columns leaves an empty design".into());
        }
        Design::from_columns(&names, &cols)
    }

    /// Refuse a design whose columns are linearly dependent, naming each aliased column and what it equals.
    fn check(&self) -> Result<(), String> {
        let (n, p) = (self.n, self.p);
        if p == 0 {
            return Err("the design has no columns".into());
        }
        if n == 0 {
            return Err("the design has no samples".into());
        }
        if p > n {
            return Err(format!("too few samples: {n} samples cannot support {p} coefficients ({})", self.names.join(", ")));
        }
        // 1e-7 relative, as the usual lm/glm tolerance: a column within 1e-7 of the span of the others carries no
        // usable information, and exact confounding gives about 1e-15.
        let qr = Qr::new(&self.x, n, p, 1e-7);
        if qr.aliased.is_empty() {
            return Ok(());
        }
        let mut parts = Vec::new();
        for &j in &qr.aliased {
            let col: Vec<f64> = (0..n).map(|i| self.x[i * p + j]).collect();
            if col.iter().all(|v| *v == 0.0) {
                parts.push(format!("'{}' is all zeros", self.names[j]));
                continue;
            }
            let earlier: Vec<usize> = qr.kept.iter().copied().filter(|&k| k < j).collect();
            let sub: Vec<f64> = (0..n).flat_map(|i| earlier.iter().map(move |&k| (i, k))).map(|(i, k)| self.x[i * p + k]).collect();
            let what = if earlier.is_empty() {
                String::new()
            } else {
                let q = Qr::new(&sub, n, earlier.len(), 1e-7);
                let coef = q.solve(&col);
                let big = coef.iter().fold(0.0f64, |m, c| m.max(c.abs()));
                let named: Vec<String> = earlier.iter().zip(&coef).filter(|(_, c)| c.abs() > 1e-6 * big).map(|(&k, _)| format!("'{}'", self.names[k])).collect();
                named.join(", ")
            };
            if what.is_empty() {
                parts.push(format!("'{}' is a combination of earlier columns", self.names[j]));
            } else {
                parts.push(format!("'{}' is a combination of {what}", self.names[j]));
            }
        }
        Err(format!(
            "the design is rank-deficient, so these coefficients cannot be estimated separately: {}. A factor is \
             probably confounded with another (for example every sample of one batch is in one group) or a covariate \
             is constant; remove or merge the aliased terms.",
            parts.join("; ")
        ))
    }
}

impl DesignBuilder {
    /// Leave out the intercept. As in patsy, the first factor is then coded with one column per level.
    pub fn no_intercept(mut self) -> Self {
        self.intercept = false;
        self
    }

    /// A numeric covariate (used as given: not centred or scaled).
    pub fn numeric(mut self, name: &str, values: &[f64]) -> Self {
        self.terms.push(Term::Numeric(name.to_string(), values.to_vec()));
        self
    }

    /// A categorical factor in treatment coding; the reference level is the first in sorted order.
    pub fn factor<S: AsRef<str>>(mut self, name: &str, labels: &[S]) -> Self {
        self.terms.push(Term::Factor(name.to_string(), labels.iter().map(|s| s.as_ref().to_string()).collect(), None));
        self
    }

    /// A categorical factor with the given reference level.
    pub fn factor_with_reference<S: AsRef<str>>(mut self, name: &str, labels: &[S], reference: &str) -> Self {
        self.terms.push(Term::Factor(name.to_string(), labels.iter().map(|s| s.as_ref().to_string()).collect(), Some(reference.to_string())));
        self
    }

    /// Columns come in the order the terms were added, after `Intercept`. Factor columns are named `name[T.level]`
    /// (patsy's naming; patsy itself would also move categorical terms before numeric ones).
    pub fn build(self) -> Result<Design, String> {
        let n = self.n;
        let mut names: Vec<String> = Vec::new();
        let mut cols: Vec<Vec<f64>> = Vec::new();
        if self.intercept {
            names.push("Intercept".into());
            cols.push(vec![1.0; n]);
        }
        let mut full_coded = self.intercept; // without an intercept, the first factor takes every level
        for t in &self.terms {
            match t {
                Term::Numeric(name, v) => {
                    if v.len() != n {
                        return Err(format!("'{name}' has {} values for {n} samples", v.len()));
                    }
                    if let Some(i) = v.iter().position(|x| !x.is_finite()) {
                        return Err(format!("'{name}' is missing or non-finite for sample {i}"));
                    }
                    names.push(name.clone());
                    cols.push(v.clone());
                }
                Term::Factor(name, labels, reference) => {
                    if labels.len() != n {
                        return Err(format!("'{name}' has {} labels for {n} samples", labels.len()));
                    }
                    let mut levels: Vec<String> = labels.clone();
                    levels.sort();
                    levels.dedup();
                    if levels.len() < 2 {
                        return Err(format!(
                            "factor '{name}' has only one level ('{}'), so it carries no information; leave it out",
                            levels.first().map_or("", |s| s.as_str())
                        ));
                    }
                    let reference = match reference {
                        Some(r) if levels.contains(r) => r.clone(),
                        Some(r) => return Err(format!("reference level '{r}' does not occur in factor '{name}' (levels: {})", levels.join(", "))),
                        None => levels[0].clone(),
                    };
                    if !full_coded {
                        full_coded = true;
                        for lv in &levels {
                            names.push(format!("{name}[{lv}]"));
                            cols.push(labels.iter().map(|l| if l == lv { 1.0 } else { 0.0 }).collect());
                        }
                    } else {
                        for lv in levels.iter().filter(|l| **l != reference) {
                            names.push(format!("{name}[T.{lv}]"));
                            cols.push(labels.iter().map(|l| if l == lv { 1.0 } else { 0.0 }).collect());
                        }
                    }
                }
            }
        }
        let p = cols.len();
        if p == 0 {
            return Err("the design has no columns".into());
        }
        let x = (0..n * p).map(|k| cols[k % p][k / p]).collect();
        let d = Design { n, p, x, names };
        d.check()?;
        Ok(d)
    }
}

// ---- families -----------------------------------------------------------------------------------------------------

/// Error distribution and link.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Family {
    /// Normal errors, identity link; dispersion = residual sum of squares / (n - p); t tests.
    Gaussian,
    /// Counts out of per-sample totals (`GlmOptions::trials`), logit link; dispersion fixed at 1.
    Binomial,
    /// Binomial mean and variance function, dispersion = Pearson chi-square / (n - p); t tests.
    QuasiBinomial,
    /// Counts, log link (give log totals as the offset to model a rate); dispersion fixed at 1.
    Poisson,
    /// Poisson mean and variance function, dispersion = Pearson chi-square / (n - p); t tests.
    QuasiPoisson,
    /// Negative binomial (NB2) with fixed `alpha`: Var = mu + alpha mu^2; log link.
    NegativeBinomial(f64),
    /// Negative binomial with `alpha` estimated by maximum likelihood.
    NegativeBinomialMl,
}

impl Family {
    pub fn label(&self) -> String {
        match self {
            Family::Gaussian => "Gaussian (identity link)".into(),
            Family::Binomial => "binomial (logit link)".into(),
            Family::QuasiBinomial => "quasi-binomial (logit link)".into(),
            Family::Poisson => "Poisson (log link)".into(),
            Family::QuasiPoisson => "quasi-Poisson (log link)".into(),
            Family::NegativeBinomial(a) => format!("negative binomial, alpha = {a} (log link)"),
            Family::NegativeBinomialMl => "negative binomial, alpha by maximum likelihood (log link)".into(),
        }
    }
    fn is_quasi(&self) -> bool {
        matches!(self, Family::QuasiBinomial | Family::QuasiPoisson)
    }
    fn uses_t(&self) -> bool {
        matches!(self, Family::Gaussian | Family::QuasiBinomial | Family::QuasiPoisson)
    }
    fn is_binomial(&self) -> bool {
        matches!(self, Family::Binomial | Family::QuasiBinomial)
    }
}

/// The mean/variance/link triple underneath a family (quasi families share their parent's).
#[derive(Debug, Clone, Copy, PartialEq)]
enum Base {
    Gaussian,
    Binomial,
    Poisson,
    NegBin(f64),
}

impl Base {
    /// Linear predictor at the usual starting means (binomial `(y + 1/2)/(m + 1)`, counts `y + 0.1`).
    fn start_eta(self, y: f64, m: f64) -> f64 {
        match self {
            Base::Gaussian => y,
            Base::Binomial => {
                let mu = (y + 0.5) / (m + 1.0);
                (mu / (1.0 - mu)).ln()
            }
            Base::Poisson | Base::NegBin(_) => (y + 0.1).ln(),
        }
    }

    /// Mean of one observation on the count scale (binomial: `m * p`).
    fn fitted(self, m: f64, eta: f64) -> f64 {
        match self {
            Base::Gaussian => eta,
            Base::Binomial => m * logistic(eta),
            Base::Poisson | Base::NegBin(_) => eta.exp(),
        }
    }

    /// IRLS working weight and working response: `w = m (dmu/deta)^2 / V(mu)`,
    /// `z = eta - offset + (y - mu) / (dmu/deta)`.
    fn work(self, y: f64, m: f64, eta: f64, off: f64) -> (f64, f64) {
        match self {
            Base::Gaussian => (1.0, y - off),
            Base::Binomial => {
                let (mu, q) = (logistic(eta), logistic(-eta));
                let d = mu * q;
                if !(d > 0.0) {
                    return (0.0, eta - off);
                }
                (m * d, eta - off + (y / m - mu) / d)
            }
            Base::Poisson | Base::NegBin(_) => {
                let mu = eta.exp();
                if !(mu > 0.0) || !mu.is_finite() {
                    return (0.0, eta - off);
                }
                let w = match self {
                    Base::NegBin(a) => mu / (1.0 + a * mu),
                    _ => mu,
                };
                (w, eta - off + (y - mu) / mu)
            }
        }
    }

    /// Newton-Raphson weight and working response: the observed rather than the expected information. Identical to
    /// [`Base::work`] for the canonical links (Gaussian, binomial logit, Poisson log). For the negative binomial with
    /// a log link, `-d2l/deta2 = mu (1 + alpha y) / (1 + alpha mu)^2` (positive for every y >= 0) and the score is
    /// `(y - mu) / (1 + alpha mu)`. Fisher scoring converges only linearly there - slowly when alpha is large (85
    /// iterations at alpha = 0.3 on 10 samples) - while Newton converges quadratically.
    fn newton_work(self, y: f64, m: f64, eta: f64, off: f64) -> (f64, f64) {
        match self {
            Base::NegBin(a) => {
                let mu = eta.exp();
                if !(mu > 0.0) || !mu.is_finite() {
                    return (0.0, eta - off);
                }
                let s = 1.0 + a * mu;
                let w = mu * (1.0 + a * y) / (s * s);
                (w, eta - off + (y - mu) / s / w)
            }
            _ => self.work(y, m, eta, off),
        }
    }

    /// Unit deviance of one observation.
    fn dev(self, y: f64, m: f64, eta: f64) -> f64 {
        match self {
            Base::Gaussian => (y - eta) * (y - eta),
            Base::Binomial => {
                // y ln(y / (m mu)) + (m - y) ln((m - y) / (m (1 - mu))), with ln mu = -softplus(-eta)
                let a = if y > 0.0 { y * ((y / m).ln() + softplus(-eta)) } else { 0.0 };
                let b = if m - y > 0.0 { (m - y) * (((m - y) / m).ln() + softplus(eta)) } else { 0.0 };
                2.0 * (a + b)
            }
            Base::Poisson => {
                let mu = eta.exp();
                let a = if y > 0.0 { y * (y.ln() - eta) } else { 0.0 };
                2.0 * (a - (y - mu))
            }
            Base::NegBin(alpha) => {
                let mu = eta.exp();
                let a = if y > 0.0 { y * (y.ln() - eta) } else { 0.0 };
                2.0 * (a - (y + 1.0 / alpha) * ((alpha * y).ln_1p() - (alpha * mu).ln_1p()))
            }
        }
    }

    /// Pearson contribution `(y - mu)^2 / (m V(mu))` on the count scale.
    fn pearson(self, y: f64, m: f64, eta: f64) -> f64 {
        match self {
            Base::Gaussian => (y - eta) * (y - eta),
            Base::Binomial => {
                let (mu, q) = (logistic(eta), logistic(-eta));
                (y - m * mu) * (y - m * mu) / (m * mu * q)
            }
            Base::Poisson => {
                let mu = eta.exp();
                (y - mu) * (y - mu) / mu
            }
            Base::NegBin(a) => {
                let mu = eta.exp();
                (y - mu) * (y - mu) / (mu * (1.0 + a * mu))
            }
        }
    }

    /// Log-likelihood of one observation (not used for Gaussian, whose likelihood needs the variance).
    fn llf(self, y: f64, m: f64, eta: f64) -> f64 {
        match self {
            Base::Gaussian => f64::NAN,
            Base::Binomial => {
                let mut l = ln_gamma(m + 1.0) - ln_gamma(y + 1.0) - ln_gamma(m - y + 1.0);
                if y > 0.0 {
                    l -= y * softplus(-eta);
                }
                if m - y > 0.0 {
                    l -= (m - y) * softplus(eta);
                }
                l
            }
            Base::Poisson => y * eta - eta.exp() - ln_gamma(y + 1.0),
            Base::NegBin(alpha) => {
                let mu = eta.exp();
                let r = 1.0 / alpha;
                let lam = (alpha * mu).ln_1p();
                ln_gamma_diff(y, r) - ln_gamma(y + 1.0) + y * (alpha.ln() + eta - lam) - r * lam
            }
        }
    }
}

// ---- fitting ------------------------------------------------------------------------------------------------------

/// Inputs beyond the response.
#[derive(Debug, Clone, Copy)]
pub struct GlmOptions<'a> {
    /// Binomial families: the number of trials per sample (the parent count). Required there, refused elsewhere.
    pub trials: Option<&'a [f64]>,
    /// Added to the linear predictor with coefficient 1 (for count families: log of the parent count).
    pub offset: Option<&'a [f64]>,
    /// IRLS iteration limit (default 200; a well-posed fit needs well under 30).
    pub max_iter: usize,
}

impl Default for GlmOptions<'_> {
    fn default() -> Self {
        GlmOptions { trials: None, offset: None, max_iter: 200 }
    }
}

/// A fitted GLM.
#[derive(Debug, Clone)]
pub struct GlmFit {
    pub family: Family,
    pub names: Vec<String>,
    pub coef: Vec<f64>,
    pub se: Vec<f64>,
    /// `coef / se`: z, or t when [`GlmFit::uses_t`].
    pub statistic: Vec<f64>,
    pub p: Vec<f64>,
    /// Covariance of the coefficients, `dispersion * (X' W X)^-1`, `p x p` row-major.
    pub cov: Vec<f64>,
    /// `(X' W X)^-1` without the dispersion.
    pub cov_unscaled: Vec<f64>,
    /// t with `df_resid` degrees of freedom (Gaussian, quasi) rather than the normal distribution.
    pub uses_t: bool,
    /// 1 for binomial, Poisson and negative binomial; estimated for Gaussian and quasi families.
    pub dispersion: f64,
    pub deviance: f64,
    /// Deviance of the intercept-only model (with the same offset and trials), as statsmodels and R report it.
    pub null_deviance: f64,
    pub pearson_chi2: f64,
    /// Log-likelihood (NaN for quasi families, which have none). Gaussian uses the maximum-likelihood variance.
    pub llf: f64,
    /// `-2 llf + 2 k`, k = number of coefficients (+1 when alpha is estimated). NaN for quasi families.
    pub aic: f64,
    pub df_resid: f64,
    /// Negative binomial alpha (fixed or estimated).
    pub alpha: Option<f64>,
    pub converged: bool,
    pub iterations: usize,
    /// Fitted means on the response scale (binomial: expected counts).
    pub fitted: Vec<f64>,
    /// Plain-English remarks (non-convergence, alpha at a boundary).
    pub notes: Vec<String>,
    // kept for nested-model tests
    x: Vec<f64>,
    n: usize,
    y: Vec<f64>,
    m: Vec<f64>,
    off: Vec<f64>,
}

impl GlmFit {
    /// Wald confidence intervals for every coefficient.
    pub fn conf_int(&self, level: f64) -> Vec<(f64, f64)> {
        let df = if self.uses_t { self.df_resid } else { f64::INFINITY };
        let q = critical(level, df);
        self.coef.iter().zip(&self.se).map(|(b, s)| (b - q * s, b + q * s)).collect()
    }
    fn df(&self) -> f64 {
        if self.uses_t {
            self.df_resid
        } else {
            f64::INFINITY
        }
    }
}

struct Prob<'a> {
    x: &'a [f64],
    n: usize,
    p: usize,
    y: &'a [f64],
    m: &'a [f64],
    off: &'a [f64],
    base: Base,
}

struct Irls {
    beta: Vec<f64>,
    eta: Vec<f64>,
    iterations: usize,
    converged: bool,
}

impl Prob<'_> {
    fn eta_of(&self, beta: &[f64]) -> Vec<f64> {
        (0..self.n).map(|i| (0..self.p).map(|j| self.x[i * self.p + j] * beta[j]).sum::<f64>() + self.off[i]).collect()
    }
    fn deviance(&self, eta: &[f64]) -> f64 {
        (0..self.n).map(|i| self.base.dev(self.y[i], self.m[i], eta[i])).sum()
    }
    /// The fit has run off to the edge of the parameter space: fitted proportions within 1e-10 of 0 or 1, or fitted
    /// counts below 1e-10 of the mean count - what (quasi-)complete separation looks like while IRLS chases an
    /// infinite coefficient.
    fn at_boundary(&self, eta: &[f64]) -> bool {
        match self.base {
            Base::Gaussian => false,
            Base::Binomial => eta.iter().any(|e| e.abs() > 23.0),
            Base::Poisson | Base::NegBin(_) => {
                let ybar = (self.y.iter().sum::<f64>() / self.n as f64).max(1.0);
                eta.iter().any(|e| !(e.exp() >= 1e-10 * ybar))
            }
        }
    }
    fn separation_message(&self) -> String {
        match self.base {
            Base::Binomial => "perfect separation: the fitted proportion goes to 0 or 1 in some samples (for example the \
                population is absent, or is the whole parent, in every sample of one group), so the log odds ratio is \
                infinite and has no finite estimate, standard error or p-value"
                .into(),
            _ => "the fitted count goes to 0 in some samples (for example the population is absent in every sample of \
                one group), so the log fold change is infinite and has no finite estimate, standard error or p-value"
                .into(),
        }
    }
}

/// Iteratively reweighted least squares with Newton-Raphson weights (= Fisher scoring for the canonical links; see
/// [`Base::newton_work`]). Steps that raise the deviance are halved towards the previous coefficients. Convergence:
/// the relative deviance change falls below 1e-13, then three more iterations polish the estimate - the deviance is
/// flat at its minimum, so its change alone would stop with the coefficients a few digits short of rounding level.
fn irls(pr: &Prob, start: Option<&[f64]>, max_iter: usize) -> Result<Irls, String> {
    let (n, p) = (pr.n, pr.p);
    let mut eta: Vec<f64> = match start {
        Some(e) => e.to_vec(),
        None => (0..n).map(|i| pr.base.start_eta(pr.y[i], pr.m[i])).collect(),
    };
    let mut dev = pr.deviance(&eta);
    let mut beta_prev: Option<Vec<f64>> = None;
    let (mut met, mut converged, mut it) = (None::<usize>, false, 0);
    let (mut a, mut b) = (vec![0.0; n * p], vec![0.0; n]);
    while it < max_iter.max(1) {
        it += 1;
        for i in 0..n {
            let (w, z) = pr.base.newton_work(pr.y[i], pr.m[i], eta[i], pr.off[i]);
            let sw = if w > 0.0 && w.is_finite() { w.sqrt() } else { 0.0 };
            for j in 0..p {
                a[i * p + j] = sw * pr.x[i * p + j];
            }
            b[i] = if sw > 0.0 { sw * z } else { 0.0 };
        }
        let qr = Qr::new(&a, n, p, 1e-10);
        if !qr.aliased.is_empty() {
            return Err(if pr.at_boundary(&eta) { pr.separation_message() } else { "the weighted design became singular while fitting; the model cannot be estimated from these data".into() });
        }
        let mut beta = qr.solve(&b);
        let mut eta_new = pr.eta_of(&beta);
        let mut dev_new = pr.deviance(&eta_new);
        if let Some(bp) = &beta_prev {
            let mut halvings = 0;
            while !dev_new.is_finite() || dev_new > dev + 1e-7 * (dev.abs() + 1.0) {
                if halvings >= 60 {
                    return Err("the fit diverged (step halving could not reduce the deviance)".into());
                }
                for j in 0..p {
                    beta[j] = 0.5 * (beta[j] + bp[j]);
                }
                eta_new = pr.eta_of(&beta);
                dev_new = pr.deviance(&eta_new);
                halvings += 1;
            }
        } else if !dev_new.is_finite() {
            return Err(if pr.at_boundary(&eta_new) { pr.separation_message() } else { "the first fitting step produced a non-finite deviance".into() });
        }
        let change = (dev_new - dev).abs() / (dev_new.abs() + 0.1);
        // The deviance is a sum of terms like y ln(y/mu) that are each far larger than the total, so with counts in
        // the thousands its rounding noise can exceed 1e-13 of itself; the step in the coefficients, measured against
        // the larger of the coefficient and its (unscaled) standard error, is the second, noise-proof signal.
        let small_step = beta_prev.as_ref().is_some_and(|bp| {
            let v = qr.ata_inverse();
            (0..p).all(|j| (beta[j] - bp[j]).abs() <= 1e-10 * beta[j].abs().max(v[j * p + j].sqrt()))
        });
        dev = dev_new;
        eta = eta_new;
        beta_prev = Some(beta);
        if met.is_none() && it > 1 && (change < 1e-13 || small_step) {
            met = Some(it);
        }
        if met.is_some_and(|mi| it >= mi + 3) {
            converged = true;
            break;
        }
    }
    if pr.at_boundary(&eta) {
        return Err(pr.separation_message());
    }
    Ok(Irls { beta: beta_prev.unwrap_or_else(|| vec![0.0; p]), eta, iterations: it, converged })
}

/// Fit a GLM of `y` on `design`.
///
/// Binomial families take `y` as counts and `opts.trials` as the per-sample totals; count families take `y` as
/// counts and usually `opts.offset = ln(total)`. Errors (plain English): mismatched lengths, missing values, counts
/// outside `0..=total`, a total of zero, too few samples (n <= p), perfect separation, an exact fit.
pub fn fit_glm(design: &Design, y: &[f64], family: Family, opts: &GlmOptions) -> Result<GlmFit, String> {
    let (n, p) = (design.n, design.p);
    if y.len() != n {
        return Err(format!("{} responses for a design with {n} samples", y.len()));
    }
    if n <= p {
        return Err(format!(
            "too few samples: {n} samples for {p} coefficients; a test needs more samples than coefficients (residual degrees of freedom)"
        ));
    }
    if let Some(i) = y.iter().position(|v| !v.is_finite()) {
        return Err(format!("the response is missing or non-finite for sample {i}"));
    }
    if opts.max_iter == 0 {
        return Err("max_iter must be at least 1".into());
    }
    let ones = vec![1.0; n];
    let zeros = vec![0.0; n];
    let m: &[f64] = match (family.is_binomial(), opts.trials) {
        (true, Some(t)) => {
            if t.len() != n {
                return Err(format!("{} totals for {n} samples", t.len()));
            }
            for i in 0..n {
                if !t[i].is_finite() {
                    return Err(format!("the total for sample {i} is missing or non-finite"));
                }
                if !(t[i] > 0.0) {
                    return Err(format!("sample {i} has a total (parent count) of {}; a proportion needs a positive total", t[i]));
                }
                if y[i] < 0.0 || y[i] > t[i] {
                    return Err(format!("sample {i}: count {} is outside 0..{} (its total)", y[i], t[i]));
                }
            }
            t
        }
        (true, None) => return Err("binomial families need the per-sample totals (trials)".into()),
        (false, Some(_)) => return Err("trials (totals) apply only to binomial families; for counts pass ln(total) as the offset".into()),
        (false, None) => &ones,
    };
    if matches!(family, Family::Poisson | Family::QuasiPoisson | Family::NegativeBinomial(_) | Family::NegativeBinomialMl) {
        if let Some(i) = y.iter().position(|v| *v < 0.0) {
            return Err(format!("sample {i} has a negative count ({})", y[i]));
        }
    }
    let off: &[f64] = match opts.offset {
        Some(o) => {
            if o.len() != n {
                return Err(format!("{} offsets for {n} samples", o.len()));
            }
            if let Some(i) = o.iter().position(|v| !v.is_finite()) {
                return Err(format!("the offset for sample {i} is missing or non-finite (a total of 0 gives ln 0)"));
            }
            o
        }
        None => &zeros,
    };
    let base = match family {
        Family::Gaussian => Base::Gaussian,
        Family::Binomial | Family::QuasiBinomial => Base::Binomial,
        Family::Poisson | Family::QuasiPoisson => Base::Poisson,
        Family::NegativeBinomial(a) => {
            if !(a > 0.0 && a.is_finite()) {
                return Err(format!("the negative binomial alpha must be positive and finite (got {a})"));
            }
            Base::NegBin(a)
        }
        Family::NegativeBinomialMl => Base::NegBin(1.0),
    };
    let pr = Prob { x: &design.x, n, p, y, m, off, base };
    let mut notes = Vec::new();
    let (ir, base) = if family == Family::NegativeBinomialMl {
        let (alpha, ir) = nb_ml(&pr, opts.max_iter, &mut notes)?;
        (ir, Base::NegBin(alpha))
    } else {
        (irls(&pr, None, opts.max_iter)?, base)
    };
    let pr = Prob { base, ..pr };
    if !ir.converged {
        notes.push(format!("IRLS did not converge in {} iterations; the estimates may be inaccurate", ir.iterations));
    }
    finish(&pr, ir, family, design.names.clone(), notes)
}

fn finish(pr: &Prob, ir: Irls, family: Family, names: Vec<String>, notes: Vec<String>) -> Result<GlmFit, String> {
    let (n, p) = (pr.n, pr.p);
    let eta = &ir.eta;
    // covariance from the weights at the final means
    let mut a = vec![0.0; n * p];
    for i in 0..n {
        let (w, _) = pr.base.work(pr.y[i], pr.m[i], eta[i], pr.off[i]);
        let sw = if w > 0.0 && w.is_finite() { w.sqrt() } else { 0.0 };
        for j in 0..p {
            a[i * p + j] = sw * pr.x[i * p + j];
        }
    }
    let qr = Qr::new(&a, n, p, 1e-10);
    if !qr.aliased.is_empty() {
        return Err(if pr.at_boundary(eta) { pr.separation_message() } else { "the information matrix is singular at the fitted values".into() });
    }
    let cov_unscaled = qr.ata_inverse();
    let deviance = pr.deviance(eta);
    let pearson_chi2: f64 = (0..n).map(|i| pr.base.pearson(pr.y[i], pr.m[i], eta[i])).sum();
    let df_resid = (n - p) as f64;
    let dispersion = match family {
        Family::Gaussian => deviance / df_resid,
        Family::QuasiBinomial | Family::QuasiPoisson => pearson_chi2 / df_resid,
        _ => 1.0,
    };
    if !(dispersion > 0.0) {
        return Err("the model fits the data exactly (zero residual variation), so no standard error or test is possible".into());
    }
    let uses_t = family.uses_t();
    let df = if uses_t { df_resid } else { f64::INFINITY };
    let cov: Vec<f64> = cov_unscaled.iter().map(|v| v * dispersion).collect();
    let se: Vec<f64> = (0..p).map(|j| cov[j * p + j].sqrt()).collect();
    let statistic: Vec<f64> = ir.beta.iter().zip(&se).map(|(b, s)| b / s).collect();
    let pv: Vec<f64> = statistic.iter().map(|t| two_sided(*t, df)).collect();
    let llf = if family.is_quasi() {
        f64::NAN
    } else if family == Family::Gaussian {
        -(n as f64) / 2.0 * ((2.0 * PI * deviance / n as f64).ln() + 1.0)
    } else {
        (0..n).map(|i| pr.base.llf(pr.y[i], pr.m[i], eta[i])).sum()
    };
    let k = p + usize::from(family == Family::NegativeBinomialMl);
    let aic = -2.0 * llf + 2.0 * k as f64;
    // the intercept-only model with the same offset/totals
    let ones = vec![1.0; n];
    let null_pr = Prob { x: &ones, n, p: 1, y: pr.y, m: pr.m, off: pr.off, base: pr.base };
    let null_deviance = irls(&null_pr, None, 200).map(|r| null_pr.deviance(&r.eta)).unwrap_or(f64::NAN);
    let alpha = match pr.base {
        Base::NegBin(a) => Some(a),
        _ => None,
    };
    Ok(GlmFit {
        family,
        names,
        coef: ir.beta,
        se,
        statistic,
        p: pv,
        cov,
        cov_unscaled,
        uses_t,
        dispersion,
        deviance,
        null_deviance,
        pearson_chi2,
        llf,
        aic,
        df_resid,
        alpha,
        converged: ir.converged,
        iterations: ir.iterations,
        fitted: (0..n).map(|i| pr.base.fitted(pr.m[i], eta[i])).collect(),
        notes,
        x: pr.x.to_vec(),
        n,
        y: pr.y.to_vec(),
        m: pr.m.to_vec(),
        off: pr.off.to_vec(),
    })
}

/// Negative binomial alpha by maximum likelihood: the profile log-likelihood `max_beta l(beta, alpha)` is scanned on
/// a grid of ln alpha from 1e-8 to 1e4, then the maximum is located by Brent's root finder on the profile score.
/// By the envelope theorem the profile score is the partial derivative `dl/d ln alpha` at `beta_hat(alpha)`:
/// `-r sum [psi(y + r) - psi(r) - ln(1 + mu/r) + (mu - y)/(r + mu)]`, `r = 1/alpha`. Locating the zero of the score
/// keeps full precision; maximising the likelihood directly finds alpha only to about the square root of rounding.
fn nb_ml(pr0: &Prob, max_iter: usize, notes: &mut Vec<String>) -> Result<(f64, Irls), String> {
    let (lo, hi, steps) = ((1e-8f64).ln(), (1e4f64).ln(), 50usize);
    let mut warm: Option<Vec<f64>> = None;
    let fit_at = |la: f64, warm: &mut Option<Vec<f64>>| -> Result<Irls, String> {
        let pr = Prob { base: Base::NegBin(la.exp()), ..*pr0 };
        let ir = irls(&pr, warm.as_deref(), max_iter)?;
        *warm = Some(ir.eta.clone());
        Ok(ir)
    };
    let llf_of = |la: f64, eta: &[f64]| -> f64 { (0..pr0.n).map(|i| Base::NegBin(la.exp()).llf(pr0.y[i], pr0.m[i], eta[i])).sum() };
    let score_of = |la: f64, eta: &[f64]| -> f64 {
        let r = (-la).exp();
        -r * (0..pr0.n)
            .map(|i| {
                let (y, mu) = (pr0.y[i], eta[i].exp());
                digamma_diff(y, r) - (mu / r).ln_1p() + (mu - y) / (r + mu)
            })
            .sum::<f64>()
    };
    let mut grid = Vec::with_capacity(steps + 1);
    for k in 0..=steps {
        let la = lo + (hi - lo) * k as f64 / steps as f64;
        let ir = fit_at(la, &mut warm)?;
        grid.push((la, llf_of(la, &ir.eta)));
    }
    let best = (0..grid.len()).max_by(|&a, &b| grid[a].1.total_cmp(&grid[b].1)).unwrap_or(0);
    if best == 0 {
        notes.push("no overdispersion beyond Poisson: alpha reached its lower bound 1e-8, so the fit is effectively Poisson".into());
        let mut w = None;
        let ir = fit_at(lo, &mut w)?;
        return Ok((lo.exp(), ir));
    }
    if best == steps {
        return Err("the counts are so overdispersed that alpha exceeds 1e4; a negative binomial model does not describe them".into());
    }
    let (a, b) = (grid[best - 1].0, grid[best + 1].0);
    let mut eval_score = |la: f64| -> Result<f64, String> {
        let ir = fit_at(la, &mut warm)?;
        Ok(score_of(la, &ir.eta))
    };
    let (fa, fb) = (eval_score(a)?, eval_score(b)?);
    let la = if fa > 0.0 && fb < 0.0 {
        brent_root(&mut eval_score, a, b, fa, fb, 1e-13)?
    } else {
        // the score lost its sign change to rounding (an extremely flat profile): maximise the profile instead
        let mut eval_llf = |la: f64| -> Result<f64, String> {
            let ir = fit_at(la, &mut warm)?;
            Ok(llf_of(la, &ir.eta))
        };
        golden_max(&mut eval_llf, a, b, 1e-10)?
    };
    let ir = fit_at(la, &mut warm)?;
    Ok((la.exp(), ir))
}

/// Brent's root finder (Brent 1973, *Algorithms for Minimization without Derivatives*, ch. 4): bisection safeguarding
/// inverse quadratic interpolation, on a bracket `[a, b]` with `f(a)`, `f(b)` of opposite signs.
fn brent_root(f: &mut dyn FnMut(f64) -> Result<f64, String>, a: f64, b: f64, fa: f64, fb: f64, tol: f64) -> Result<f64, String> {
    let (mut a, mut b, mut fa, mut fb) = (a, b, fa, fb);
    let (mut c, mut fc) = (a, fa);
    let (mut d, mut e) = (b - a, b - a);
    for _ in 0..200 {
        if (fb > 0.0 && fc > 0.0) || (fb < 0.0 && fc < 0.0) {
            c = a;
            fc = fa;
            d = b - a;
            e = d;
        }
        if fc.abs() < fb.abs() {
            a = b;
            b = c;
            c = a;
            fa = fb;
            fb = fc;
            fc = fa;
        }
        let tol1 = 2.0 * f64::EPSILON * b.abs() + 0.5 * tol;
        let xm = 0.5 * (c - b);
        if xm.abs() <= tol1 || fb == 0.0 {
            return Ok(b);
        }
        if e.abs() >= tol1 && fa.abs() > fb.abs() {
            let s = fb / fa;
            let (mut p, mut q);
            if a == c {
                p = 2.0 * xm * s;
                q = 1.0 - s;
            } else {
                let qq = fa / fc;
                let r = fb / fc;
                p = s * (2.0 * xm * qq * (qq - r) - (b - a) * (r - 1.0));
                q = (qq - 1.0) * (r - 1.0) * (s - 1.0);
            }
            if p > 0.0 {
                q = -q;
            } else {
                p = -p;
            }
            if 2.0 * p < (3.0 * xm * q - (tol1 * q).abs()).min((e * q).abs()) {
                e = d;
                d = p / q;
            } else {
                d = xm;
                e = d;
            }
        } else {
            d = xm;
            e = d;
        }
        a = b;
        fa = fb;
        b += if d.abs() > tol1 { d } else { tol1.copysign(xm) };
        fb = f(b)?;
    }
    Ok(b)
}

/// Golden-section search for the maximum of a unimodal function on `[a, b]`.
fn golden_max(f: &mut dyn FnMut(f64) -> Result<f64, String>, a: f64, b: f64, tol: f64) -> Result<f64, String> {
    let g = (5f64.sqrt() - 1.0) / 2.0;
    let (mut a, mut b) = (a, b);
    let (mut c, mut d) = (b - g * (b - a), a + g * (b - a));
    let (mut fc, mut fd) = (f(c)?, f(d)?);
    while (b - a).abs() > tol {
        if fc > fd {
            b = d;
            d = c;
            fd = fc;
            c = b - g * (b - a);
            fc = f(c)?;
        } else {
            a = c;
            c = d;
            fc = fd;
            d = a + g * (b - a);
            fd = f(d)?;
        }
    }
    Ok(0.5 * (a + b))
}

// ---- tests on fitted models ---------------------------------------------------------------------------------------

/// One linear combination `c' beta` of the coefficients.
#[derive(Debug, Clone, PartialEq)]
pub struct ContrastTest {
    pub estimate: f64,
    pub se: f64,
    /// z, or t when `df` is finite.
    pub statistic: f64,
    /// Infinite for a z test.
    pub df: f64,
    pub p: f64,
    pub ci_low: f64,
    pub ci_high: f64,
}

/// A test of several restrictions or of nested models.
#[derive(Debug, Clone, PartialEq)]
pub struct NestedTest {
    /// Chi-square or F statistic.
    pub statistic: f64,
    pub df_num: f64,
    /// Infinite for a chi-square test.
    pub df_denom: f64,
    pub p: f64,
    pub kind: &'static str,
}

/// Wald test of `c' beta = 0` with a confidence interval for `c' beta`: `t = c'b / sqrt(c' V c)`.
pub fn wald_contrast(fit: &GlmFit, c: &[f64], level: f64) -> Result<ContrastTest, String> {
    check_level(level)?;
    let p = fit.coef.len();
    if c.len() != p {
        return Err(format!("the contrast has {} weights for {p} coefficients ({})", c.len(), fit.names.join(", ")));
    }
    if c.iter().any(|v| !v.is_finite()) {
        return Err("the contrast contains a non-finite weight".into());
    }
    if c.iter().all(|v| *v == 0.0) {
        return Err("the contrast is all zeros".into());
    }
    let estimate: f64 = c.iter().zip(&fit.coef).map(|(a, b)| a * b).sum();
    let var: f64 = (0..p).map(|i| (0..p).map(|j| c[i] * fit.cov[i * p + j] * c[j]).sum::<f64>()).sum();
    if !(var > 0.0) {
        return Err("the contrast has zero variance".into());
    }
    let se = var.sqrt();
    let df = fit.df();
    let statistic = estimate / se;
    let q = critical(level, df);
    Ok(ContrastTest { estimate, se, statistic, df, p: two_sided(statistic, df), ci_low: estimate - q * se, ci_high: estimate + q * se })
}

/// Joint Wald test of `L beta = 0` for the rows of `L` (e.g. every level of a batch factor):
/// `W = (L b)' (L V L')^-1 (L b)`, chi-square with q = rows degrees of freedom, or `F = W / q` on (q, n - p) when the
/// dispersion is estimated.
pub fn wald_test(fit: &GlmFit, rows: &[Vec<f64>]) -> Result<NestedTest, String> {
    let p = fit.coef.len();
    let q = rows.len();
    if q == 0 {
        return Err("the Wald test needs at least one contrast row".into());
    }
    for r in rows {
        if r.len() != p {
            return Err(format!("a contrast row has {} weights for {p} coefficients", r.len()));
        }
        if r.iter().any(|v| !v.is_finite()) {
            return Err("a contrast row contains a non-finite weight".into());
        }
    }
    let lb: Vec<f64> = rows.iter().map(|r| r.iter().zip(&fit.coef).map(|(a, b)| a * b).sum()).collect();
    let mut m = vec![0.0; q * q];
    for a in 0..q {
        for b in 0..q {
            m[a * q + b] = (0..p).map(|i| (0..p).map(|j| rows[a][i] * fit.cov[i * p + j] * rows[b][j]).sum::<f64>()).sum();
        }
    }
    let l = cholesky(&m, q).map_err(|_| "the contrast rows are linearly dependent (or one is all zeros); drop the redundant rows".to_string())?;
    let sol = cholesky_solve(&l, q, &lb);
    let w: f64 = lb.iter().zip(&sol).map(|(a, b)| a * b).sum();
    if fit.uses_t {
        let f = w / q as f64;
        Ok(NestedTest { statistic: f, df_num: q as f64, df_denom: fit.df_resid, p: f_sf(f, q as f64, fit.df_resid), kind: "Wald F" })
    } else {
        Ok(NestedTest { statistic: w, df_num: q as f64, df_denom: f64::INFINITY, p: chi2_sf(w, q as f64), kind: "Wald chi-square" })
    }
}

fn check_nested(full: &GlmFit, reduced: &GlmFit) -> Result<(), String> {
    let same_family = match (full.family, reduced.family) {
        (Family::NegativeBinomial(a), Family::NegativeBinomial(b)) => a == b,
        (a, b) => a == b,
    };
    if !same_family {
        return Err(format!("the two models have different families ({} and {})", full.family.label(), reduced.family.label()));
    }
    if full.n != reduced.n || full.y != reduced.y || full.m != reduced.m || full.off != reduced.off {
        return Err("the two models were not fitted to the same data (responses, totals and offset must match)".into());
    }
    let (pf, pr) = (full.coef.len(), reduced.coef.len());
    if pr >= pf {
        return Err(format!("the reduced model must have fewer coefficients than the full model ({pr} vs {pf})"));
    }
    // every reduced column must lie in the span of the full design
    let n = full.n;
    let qr = Qr::new(&full.x, n, pf, 1e-7);
    for j in 0..pr {
        let col: Vec<f64> = (0..n).map(|i| reduced.x[i * pr + j]).collect();
        let qt = qr.qt(&col);
        let resid = norm2(&qt[qr.kept.len()..]);
        if resid > 1e-8 * norm2(&col).max(f64::MIN_POSITIVE) {
            return Err(format!("the models are not nested: reduced-model column '{}' is not a combination of the full model's columns", reduced.names[j]));
        }
    }
    Ok(())
}

/// Likelihood-ratio test of a reduced model nested in a full one: `2 (llf_full - llf_reduced)`, chi-square with the
/// difference in the number of coefficients. Not for quasi families (no likelihood): use [`f_test`].
pub fn lr_test(full: &GlmFit, reduced: &GlmFit) -> Result<NestedTest, String> {
    if full.family.is_quasi() {
        return Err("quasi families have no likelihood, so a likelihood-ratio test is not defined; use the F test".into());
    }
    check_nested(full, reduced)?;
    let stat = (2.0 * (full.llf - reduced.llf)).max(0.0);
    let df = (full.coef.len() - reduced.coef.len()) as f64;
    Ok(NestedTest { statistic: stat, df_num: df, df_denom: f64::INFINITY, p: chi2_sf(stat, df), kind: "likelihood-ratio chi-square" })
}

/// F test of nested models when the dispersion is estimated (Gaussian, quasi-binomial, quasi-Poisson):
/// `F = ((D_reduced - D_full) / q) / phi_full` on (q, n - p_full), `phi_full` the full model's dispersion.
pub fn f_test(full: &GlmFit, reduced: &GlmFit) -> Result<NestedTest, String> {
    if !full.family.uses_t() {
        return Err(format!("the {} family has a fixed dispersion; use the likelihood-ratio test", full.family.label()));
    }
    check_nested(full, reduced)?;
    let q = (full.coef.len() - reduced.coef.len()) as f64;
    let f = ((reduced.deviance - full.deviance) / q / full.dispersion).max(0.0);
    Ok(NestedTest { statistic: f, df_num: q, df_denom: full.df_resid, p: f_sf(f, q, full.df_resid), kind: "F" })
}

// ---- empirical-Bayes moderated t (Smyth 2004) --------------------------------------------------------------------

/// Moderated t statistics for many parallel fits (one per population) that share a scaled-inverse-chi-square prior
/// on their residual variances.
#[derive(Debug, Clone, PartialEq)]
pub struct ModeratedT {
    /// Prior degrees of freedom (infinite when the sample variances vary no more than chance alone would make them).
    pub d0: f64,
    /// Prior variance.
    pub s0_sq: f64,
    pub t: Vec<f64>,
    pub p: Vec<f64>,
    /// `d0 + d_g` (infinite when `d0` is).
    pub df_total: Vec<f64>,
    /// Posterior variances `(d0 s0^2 + d_g s_g^2) / (d0 + d_g)`.
    pub s2_post: Vec<f64>,
}

/// Fit the prior `(d0, s0^2)` to residual variances `s2` with `df` degrees of freedom, by matching the moments of
/// `ln s^2` (Smyth 2004, section 6.2): with `e_g = ln s_g^2 - psi(d_g/2) + ln(d_g/2)`,
/// `psi'(d0/2) = mean[(e_g - e_bar)^2 G/(G-1) - psi'(d_g/2)]` and `s0^2 = exp(e_bar + psi(d0/2) - ln(d0/2))`.
/// When the right side is not positive the variances are no more spread than chi-square sampling alone explains, so
/// `d0 = infinity` and `s0^2 = exp(e_bar)`.
pub fn fit_f_prior(s2: &[f64], df: &[f64]) -> Result<(f64, f64), String> {
    let g = s2.len();
    if g < 2 {
        return Err("the empirical-Bayes prior needs at least two populations to borrow strength from".into());
    }
    if df.len() != g {
        return Err(format!("{} variances but {} degrees of freedom", g, df.len()));
    }
    for i in 0..g {
        if !(df[i] > 0.0) || !df[i].is_finite() {
            return Err(format!("population {i} has {} residual degrees of freedom; at least one is needed", df[i]));
        }
        if !(s2[i] > 0.0) || !s2[i].is_finite() {
            return Err(format!("population {i} has residual variance {}; moderation needs a positive, finite variance", s2[i]));
        }
    }
    let e: Vec<f64> = (0..g).map(|i| s2[i].ln() - digamma(df[i] / 2.0) + (df[i] / 2.0).ln()).collect();
    let ebar = e.iter().sum::<f64>() / g as f64;
    let gf = g as f64;
    let rhs = (0..g).map(|i| (e[i] - ebar) * (e[i] - ebar) * gf / (gf - 1.0) - trigamma(df[i] / 2.0)).sum::<f64>() / gf;
    if rhs > 0.0 {
        let d0 = 2.0 * trigamma_inverse(rhs);
        let s0 = (ebar + digamma(d0 / 2.0) - (d0 / 2.0).ln()).exp();
        Ok((d0, s0))
    } else {
        Ok((f64::INFINITY, ebar.exp()))
    }
}

/// Empirical-Bayes moderated t (Smyth 2004): for each fit, the estimate `b_g` of a contrast, its unscaled standard
/// deviation `u_g = sqrt(c' (X'X)^-1 c)` (the standard error divided by the residual SD), the residual variance
/// `s_g^2` and its degrees of freedom `d_g`. Posterior variance `s~^2 = (d0 s0^2 + d s^2)/(d0 + d)`; moderated
/// `t = b / (s~ u)` on `d0 + d` degrees of freedom (normal when `d0` is infinite).
pub fn moderated_t(estimates: &[f64], stdev_unscaled: &[f64], s2: &[f64], df_resid: &[f64]) -> Result<ModeratedT, String> {
    let g = estimates.len();
    if stdev_unscaled.len() != g || s2.len() != g || df_resid.len() != g {
        return Err("moderated_t needs one estimate, unscaled SD, variance and df per population".into());
    }
    for i in 0..g {
        if !estimates[i].is_finite() {
            return Err(format!("population {i} has a non-finite estimate"));
        }
        if !(stdev_unscaled[i] > 0.0) || !stdev_unscaled[i].is_finite() {
            return Err(format!("population {i} has unscaled SD {}; it must be positive", stdev_unscaled[i]));
        }
    }
    let (d0, s0_sq) = fit_f_prior(s2, df_resid)?;
    let mut out = ModeratedT { d0, s0_sq, t: Vec::with_capacity(g), p: Vec::with_capacity(g), df_total: Vec::with_capacity(g), s2_post: Vec::with_capacity(g) };
    for i in 0..g {
        let (post, dft) = if d0.is_infinite() { (s0_sq, f64::INFINITY) } else { ((d0 * s0_sq + df_resid[i] * s2[i]) / (d0 + df_resid[i]), d0 + df_resid[i]) };
        let t = estimates[i] / (post.sqrt() * stdev_unscaled[i]);
        out.t.push(t);
        out.p.push(two_sided(t, dft));
        out.df_total.push(dft);
        out.s2_post.push(post);
    }
    Ok(out)
}

// ---- differential abundance ---------------------------------------------------------------------------------------

/// How [`abundance_test`] models each population's counts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AbundanceMethod {
    /// Binomial GLM of count out of total; estimate = log odds ratio. Ignores sample-to-sample variation beyond
    /// binomial sampling, so it is anti-conservative for real biological replicates - offered for comparison.
    Binomial,
    /// Quasi-binomial GLM (Pearson dispersion, t tests); estimate = log odds ratio.
    QuasiBinomial,
    /// Negative binomial GLM with offset ln(total) and alpha estimated per population by maximum likelihood;
    /// estimate = log fold change of the population's share.
    NegBin,
    /// Linear model of the empirical logit `ln((y + 0.5)/(total - y + 0.5))` with empirical-Bayes moderated t across
    /// populations (Smyth 2004); estimate = log odds ratio.
    LogitLinear,
}

/// One population's result.
#[derive(Debug, Clone, PartialEq)]
pub struct AbundanceRow {
    pub estimate: f64,
    pub se: f64,
    pub ci_low: f64,
    pub ci_high: f64,
    pub statistic: f64,
    /// Infinite for a z test.
    pub df: f64,
    pub p: f64,
    /// Negative binomial alpha (NegBin only).
    pub alpha: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AbundanceResult {
    pub method: AbundanceMethod,
    /// One entry per population; a population that cannot be tested (separation, exact fit) carries its reason.
    pub rows: Vec<Result<AbundanceRow, String>>,
    /// LogitLinear: the fitted prior `(d0, s0^2)`.
    pub prior: Option<(f64, f64)>,
}

/// Differential abundance with covariates: for each population (row of `counts`, one value per sample), model its
/// count out of the sample's `totals` (parent count) on `design`, and test the contrast `c' beta`. P-values are not
/// adjusted for the number of populations; use [`crate::ptest::p_adjust`].
pub fn abundance_test(counts: &[Vec<f64>], totals: &[f64], design: &Design, contrast: &[f64], method: AbundanceMethod, level: f64) -> Result<AbundanceResult, String> {
    check_level(level)?;
    let (n, p) = (design.n, design.p);
    if counts.is_empty() {
        return Err("no populations to test".into());
    }
    if totals.len() != n {
        return Err(format!("{} totals for a design with {n} samples", totals.len()));
    }
    for (i, t) in totals.iter().enumerate() {
        if !t.is_finite() {
            return Err(format!("the total (parent count) of sample {i} is missing or non-finite"));
        }
        if !(*t > 0.0) {
            return Err(format!("sample {i} has a total (parent count) of {t}; every sample needs a positive total"));
        }
    }
    for (k, row) in counts.iter().enumerate() {
        if row.len() != n {
            return Err(format!("population {k} has {} counts for {n} samples", row.len()));
        }
    }
    if contrast.len() != p {
        return Err(format!("the contrast has {} weights for {p} coefficients ({})", contrast.len(), design.names.join(", ")));
    }
    if n <= p {
        return Err(format!("too few samples: {n} samples for {p} coefficients; a test needs more samples than coefficients"));
    }
    let check_counts = |row: &[f64]| -> Result<(), String> {
        for (i, (y, t)) in row.iter().zip(totals).enumerate() {
            if !y.is_finite() {
                return Err(format!("the count for sample {i} is missing or non-finite"));
            }
            if *y < 0.0 || y > t {
                return Err(format!("sample {i}: count {y} is outside 0..{t} (its total)"));
            }
        }
        Ok(())
    };
    let glm_row = |fit: GlmFit| -> Result<AbundanceRow, String> {
        let c = wald_contrast(&fit, contrast, level)?;
        Ok(AbundanceRow { estimate: c.estimate, se: c.se, ci_low: c.ci_low, ci_high: c.ci_high, statistic: c.statistic, df: c.df, p: c.p, alpha: fit.alpha })
    };
    match method {
        AbundanceMethod::Binomial | AbundanceMethod::QuasiBinomial => {
            let fam = if method == AbundanceMethod::Binomial { Family::Binomial } else { Family::QuasiBinomial };
            let opts = GlmOptions { trials: Some(totals), ..GlmOptions::default() };
            let rows = counts.iter().map(|row| fit_glm(design, row, fam, &opts).and_then(glm_row)).collect();
            Ok(AbundanceResult { method, rows, prior: None })
        }
        AbundanceMethod::NegBin => {
            let off: Vec<f64> = totals.iter().map(|t| t.ln()).collect();
            let opts = GlmOptions { offset: Some(&off), ..GlmOptions::default() };
            let rows = counts
                .iter()
                .map(|row| {
                    check_counts(row)?;
                    fit_glm(design, row, Family::NegativeBinomialMl, &opts).and_then(glm_row)
                })
                .collect();
            Ok(AbundanceResult { method, rows, prior: None })
        }
        AbundanceMethod::LogitLinear => {
            // ordinary least squares per population, then moderate the residual variances across populations
            let qr = Qr::new(&design.x, n, p, 1e-7);
            let u = {
                let v = qr.ata_inverse();
                (0..p).map(|i| (0..p).map(|j| contrast[i] * v[i * p + j] * contrast[j]).sum::<f64>()).sum::<f64>().sqrt()
            };
            if !(u > 0.0) {
                return Err("the contrast has zero variance (is it all zeros?)".into());
            }
            let d = (n - p) as f64;
            let mut fits: Vec<Result<(f64, f64), String>> = Vec::with_capacity(counts.len());
            for row in counts {
                fits.push(check_counts(row).and_then(|_| {
                    let z: Vec<f64> = row.iter().zip(totals).map(|(y, t)| ((y + 0.5) / (t - y + 0.5)).ln()).collect();
                    let beta = qr.solve(&z);
                    let rss: f64 = (0..n).map(|i| {
                        let f: f64 = (0..p).map(|j| design.x[i * p + j] * beta[j]).sum();
                        (z[i] - f) * (z[i] - f)
                    }).sum();
                    let s2 = rss / d;
                    if !(s2 > 0.0) {
                        return Err("the logit proportions are fitted exactly (zero residual variance); nothing to test against".into());
                    }
                    Ok((contrast.iter().zip(&beta).map(|(a, b)| a * b).sum(), s2))
                }));
            }
            let ok: Vec<usize> = (0..fits.len()).filter(|&k| fits[k].is_ok()).collect();
            let est: Vec<f64> = ok.iter().map(|&k| fits[k].as_ref().map_or(f64::NAN, |v| v.0)).collect();
            let s2: Vec<f64> = ok.iter().map(|&k| fits[k].as_ref().map_or(f64::NAN, |v| v.1)).collect();
            let mt = moderated_t(&est, &vec![u; ok.len()], &s2, &vec![d; ok.len()])?;
            let mut rows: Vec<Result<AbundanceRow, String>> = fits.into_iter().map(|f| f.map(|_| AbundanceRow { estimate: 0.0, se: 0.0, ci_low: 0.0, ci_high: 0.0, statistic: 0.0, df: 0.0, p: 0.0, alpha: None })).collect();
            for (slot, &k) in ok.iter().enumerate() {
                let se = mt.s2_post[slot].sqrt() * u;
                let df = mt.df_total[slot];
                let q = critical(level, df);
                let e = est[slot];
                rows[k] = Ok(AbundanceRow { estimate: e, se, ci_low: e - q * se, ci_high: e + q * se, statistic: mt.t[slot], df, p: mt.p[slot], alpha: None });
            }
            Ok(AbundanceResult { method, rows, prior: Some((mt.d0, mt.s0_sq)) })
        }
    }
}

/// One row of [`moderated_linear`].
#[derive(Debug, Clone, PartialEq)]
pub struct LinearRow {
    /// `c' beta`.
    pub estimate: f64,
    /// Moderated standard error `s~ u`.
    pub se: f64,
    pub t: f64,
    /// `d0 + d` (infinite when `d0` is).
    pub df: f64,
    pub p: f64,
    /// Samples with a value in this row.
    pub n: usize,
}

/// A linear model per row with empirical-Bayes moderated t (Smyth 2004), the differential-state test of diffcyt
/// (Weber et al. 2019): `y[row][sample]` (NaN = no value for that sample, e.g. too few events in the cluster) is
/// fitted by least squares on the design rows of the samples that have a value, so each row has its own unscaled
/// SD `u = sqrt(c' (X'X)^-1 c)` and residual df `n - p`; the residual variances of all fitted rows share one prior.
/// A row is not fitted (an `Err` saying why) when its samples leave a design column inestimable or no residual df.
/// Returns the rows and the prior `(d0, s0^2)`.
pub fn moderated_linear(y: &[Vec<f64>], design: &Design, contrast: &[f64]) -> Result<(Vec<Result<LinearRow, String>>, (f64, f64)), String> {
    let (n, p) = (design.n(), design.p());
    if contrast.len() != p {
        return Err(format!("the contrast has {} entries for {p} design columns", contrast.len()));
    }
    let mut fits: Vec<Result<(f64, f64, f64, f64, usize), String>> = Vec::with_capacity(y.len());
    for row in y {
        if row.len() != n {
            return Err(format!("a row has {} values for {n} samples", row.len()));
        }
        fits.push((|| {
            let obs: Vec<usize> = (0..n).filter(|&i| row[i].is_finite()).collect();
            let m = obs.len();
            if m <= p {
                return Err(format!("{m} sample(s) with a value for {p} model coefficient(s): no residual degrees of freedom"));
            }
            let x: Vec<f64> = obs.iter().flat_map(|&i| design.x[i * p..(i + 1) * p].iter().copied()).collect();
            let qr = Qr::new(&x, m, p, 1e-7);
            if !qr.aliased.is_empty() {
                let names: Vec<&str> = qr.aliased.iter().map(|&j| design.names[j].as_str()).collect();
                return Err(format!("the samples with a value leave {} inestimable", names.join(", ")));
            }
            let z: Vec<f64> = obs.iter().map(|&i| row[i]).collect();
            let beta = qr.solve(&z);
            let rss: f64 = (0..m).map(|i| {
                let f: f64 = (0..p).map(|j| x[i * p + j] * beta[j]).sum();
                (z[i] - f) * (z[i] - f)
            }).sum();
            let df = (m - p) as f64;
            let s2 = rss / df;
            if !(s2 > 0.0) {
                return Err("the values are fitted exactly (zero residual variance)".into());
            }
            let v = qr.ata_inverse();
            let u = (0..p).map(|i| (0..p).map(|j| contrast[i] * v[i * p + j] * contrast[j]).sum::<f64>()).sum::<f64>().sqrt();
            if !(u > 0.0) {
                return Err("the contrast has zero variance".into());
            }
            Ok((contrast.iter().zip(&beta).map(|(a, b)| a * b).sum(), u, s2, df, m))
        })());
    }
    let ok: Vec<usize> = (0..fits.len()).filter(|&k| fits[k].is_ok()).collect();
    if ok.len() < 2 {
        return Err(format!("{} row(s) could be fitted; the variance prior needs at least two", ok.len()));
    }
    let get = |k: usize| fits[k].as_ref().map_or((f64::NAN, f64::NAN, f64::NAN, f64::NAN, 0), |v| *v);
    let est: Vec<f64> = ok.iter().map(|&k| get(k).0).collect();
    let us: Vec<f64> = ok.iter().map(|&k| get(k).1).collect();
    let s2: Vec<f64> = ok.iter().map(|&k| get(k).2).collect();
    let dfs: Vec<f64> = ok.iter().map(|&k| get(k).3).collect();
    let mt = moderated_t(&est, &us, &s2, &dfs)?;
    let mut rows: Vec<Result<LinearRow, String>> = fits.iter().map(|f| f.as_ref().map(|_| LinearRow { estimate: 0.0, se: 0.0, t: 0.0, df: 0.0, p: 0.0, n: 0 }).map_err(Clone::clone)).collect();
    for (slot, &k) in ok.iter().enumerate() {
        rows[k] = Ok(LinearRow { estimate: est[slot], se: mt.s2_post[slot].sqrt() * us[slot], t: mt.t[slot], df: mt.df_total[slot], p: mt.p[slot], n: get(k).4 });
    }
    Ok((rows, (mt.d0, mt.s0_sq)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64, tol: f64) -> bool {
        (a - b).abs() <= tol * b.abs().max(1e-12)
    }

    fn two_groups(n: usize) -> Vec<&'static str> {
        (0..n).map(|i| if i < n / 2 { "A" } else { "B" }).collect()
    }

    #[test]
    fn digamma_and_trigamma_hit_known_values() {
        // psi(1) = -Euler gamma; psi'(1) = pi^2/6; psi(1/2) = -gamma - 2 ln 2; psi''(1) = -2 zeta(3)
        let euler = 0.577_215_664_901_532_9;
        assert!(close(digamma(1.0), -euler, 1e-15));
        assert!(close(digamma(0.5), -euler - 2.0 * 2f64.ln(), 1e-15));
        assert!(close(trigamma(1.0), PI * PI / 6.0, 1e-15));
        assert!(close(tetragamma(1.0), -2.0 * 1.202_056_903_159_594_2, 1e-14));
        assert!(digamma(0.0).is_nan() && digamma(-2.0).is_nan());
        for x in [1e-3, 0.3, 2.0, 7.5, 40.0, 1e4] {
            assert!(close(trigamma_inverse(trigamma(x)), x, 1e-12), "x = {x}");
        }
    }

    #[test]
    fn gaussian_glm_equals_ordinary_least_squares() {
        let age = [31.0, 45.0, 52.0, 28.0, 60.0, 39.0, 47.0, 55.0];
        let y = [1.2, 2.0, 2.9, 0.7, 3.8, 1.9, 2.2, 3.1];
        let d = Design::builder(8).factor("group", &two_groups(8)).numeric("age", &age).build().unwrap();
        let fit = fit_glm(&d, &y, Family::Gaussian, &GlmOptions::default()).unwrap();
        let ols = crate::linalg::lstsq(d.matrix(), 8, 3, &y).unwrap();
        for (a, b) in fit.coef.iter().zip(&ols) {
            assert!(close(*a, *b, 1e-12), "{a} vs {b}");
        }
        let rss: f64 = (0..8).map(|i| {
            let f: f64 = (0..3).map(|j| d.matrix()[i * 3 + j] * ols[j]).sum();
            (y[i] - f).powi(2)
        }).sum();
        assert!(close(fit.deviance, rss, 1e-12) && close(fit.dispersion, rss / 5.0, 1e-12));
        assert!(fit.uses_t && fit.converged && fit.df_resid == 5.0);
        assert_eq!(fit.names, ["Intercept", "group[T.B]", "age"]);
    }

    #[test]
    fn rank_deficient_designs_name_the_aliased_columns() {
        // batch confounded with group
        let g = two_groups(6);
        let b: Vec<&str> = g.iter().map(|s| if *s == "A" { "b1" } else { "b2" }).collect();
        let err = Design::builder(6).factor("group", &g).factor("batch", &b).build().unwrap_err();
        assert!(err.contains("'batch[T.b2]'") && err.contains("'group[T.B]'"), "{err}");
        // constant covariate is aliased with the intercept
        let err = Design::builder(6).numeric("age", &[40.0; 6]).build().unwrap_err();
        assert!(err.contains("'age'") && err.contains("'Intercept'"), "{err}");
        // a factor with one level, an unknown reference, wrong lengths, too many columns
        assert!(Design::builder(4).factor("sex", &["F"; 4]).build().unwrap_err().contains("only one level"));
        assert!(Design::builder(4).factor_with_reference("g", &["a", "b", "a", "b"], "c").build().unwrap_err().contains("reference level 'c'"));
        assert!(Design::builder(4).numeric("age", &[1.0, 2.0, 3.0]).build().unwrap_err().contains("3 values for 4 samples"));
        assert!(Design::builder(2).factor("g", &["a", "b"]).numeric("x", &[1.0, 5.0]).build().unwrap_err().contains("too few samples"));
    }

    #[test]
    fn factor_coding_follows_patsy() {
        let b = ["b2", "b1", "b3", "b1", "b2", "b3"];
        let d = Design::builder(6).factor("batch", &b).build().unwrap();
        assert_eq!(d.names(), ["Intercept", "batch[T.b2]", "batch[T.b3]"]);
        let d = Design::builder(6).factor_with_reference("batch", &b, "b2").build().unwrap();
        assert_eq!(d.names(), ["Intercept", "batch[T.b1]", "batch[T.b3]"]);
        assert_eq!(&d.matrix()[0..3], &[1.0, 0.0, 0.0]);
        let d = Design::builder(6).no_intercept().factor("batch", &b).numeric("x", &[1.0, 2.0, 3.0, 4.0, 5.0, 7.0]).build().unwrap();
        assert_eq!(d.names(), ["batch[b1]", "batch[b2]", "batch[b3]", "x"]);
        assert_eq!(d.contrast(&[("batch[b2]", 1.0), ("batch[b1]", -1.0)]).unwrap(), vec![-1.0, 1.0, 0.0, 0.0]);
        assert!(d.contrast(&[("nope", 1.0)]).is_err());
    }

    #[test]
    fn separation_is_reported_not_fitted() {
        let g = two_groups(6);
        let d = Design::builder(6).factor("group", &g).build().unwrap();
        let totals = [1000.0, 1200.0, 900.0, 1100.0, 1000.0, 950.0];
        // absent in every sample of group A
        let y = [0.0, 0.0, 0.0, 40.0, 25.0, 31.0];
        let err = fit_glm(&d, &y, Family::Binomial, &GlmOptions { trials: Some(&totals), ..Default::default() }).unwrap_err();
        assert!(err.contains("separation"), "{err}");
        let off: Vec<f64> = totals.iter().map(|t: &f64| t.ln()).collect();
        let err = fit_glm(&d, &y, Family::Poisson, &GlmOptions { offset: Some(&off), ..Default::default() }).unwrap_err();
        assert!(err.contains("goes to 0"), "{err}");
        // the whole parent in every sample of group B
        let y = [500.0, 610.0, 480.0, 1100.0, 1000.0, 950.0];
        let err = fit_glm(&d, &y, Family::Binomial, &GlmOptions { trials: Some(&totals), ..Default::default() }).unwrap_err();
        assert!(err.contains("separation"), "{err}");
        // abundance_test keeps going and reports the one population
        let counts = vec![vec![0.0, 0.0, 0.0, 40.0, 25.0, 31.0], vec![100.0, 130.0, 85.0, 140.0, 120.0, 118.0]];
        let c = d.contrast(&[("group[T.B]", 1.0)]).unwrap();
        let r = abundance_test(&counts, &totals, &d, &c, AbundanceMethod::Binomial, 0.95).unwrap();
        assert!(r.rows[0].is_err() && r.rows[1].is_ok());
    }

    #[test]
    fn bad_inputs_give_plain_errors() {
        let g = two_groups(6);
        let d = Design::builder(6).factor("group", &g).build().unwrap();
        let totals = [1000.0, 0.0, 900.0, 1100.0, 1000.0, 950.0];
        let y = [10.0, 0.0, 12.0, 40.0, 25.0, 31.0];
        let opts = GlmOptions { trials: Some(&totals), ..Default::default() };
        assert!(fit_glm(&d, &y, Family::Binomial, &opts).unwrap_err().contains("total (parent count) of 0"));
        let y2 = [10.0, f64::NAN, 12.0, 40.0, 25.0, 31.0];
        assert!(fit_glm(&d, &y2, Family::Gaussian, &GlmOptions::default()).unwrap_err().contains("non-finite"));
        assert!(fit_glm(&d, &y, Family::Binomial, &GlmOptions::default()).unwrap_err().contains("totals"));
        let small = Design::builder(2).factor("group", &["A", "B"]).build().unwrap();
        assert!(fit_glm(&small, &[1.0, 2.0], Family::Gaussian, &GlmOptions::default()).unwrap_err().contains("too few samples"));
        let c = vec![0.0, 1.0];
        assert!(abundance_test(&[y.to_vec()], &totals, &d, &c, AbundanceMethod::Binomial, 0.95).unwrap_err().contains("total"));
        assert!(moderated_t(&[1.0], &[1.0], &[1.0], &[3.0]).unwrap_err().contains("at least two"));
        assert!(moderated_t(&[1.0, 2.0], &[1.0, 1.0], &[1.0, 0.0], &[3.0, 3.0]).unwrap_err().contains("variance"));
    }

    #[test]
    fn equal_variances_give_an_infinite_prior() {
        // identical variances spread less than chi-square sampling would: d0 = infinity, and s0^2 = exp(e_bar),
        // which carries the bias correction of E[ln s^2]: s^2 exp(ln(d/2) - psi(d/2))
        let m = moderated_t(&[1.0, -0.5, 0.2], &[0.5; 3], &[0.3; 3], &[4.0; 3]).unwrap();
        let s0 = 0.3 * (2f64.ln() - digamma(2.0)).exp();
        assert!(m.d0.is_infinite() && close(m.s0_sq, s0, 1e-14));
        assert!(close(m.t[0], 1.0 / (s0.sqrt() * 0.5), 1e-14) && m.df_total[0].is_infinite());
    }

    #[test]
    fn negative_binomial_alpha_is_found_for_large_counts() {
        // counts above the exact-sum limit (2e4) take the digamma / ln-gamma difference path; the estimate must sit
        // where the profile score vanishes, and the LR test against the group-free model must be well defined
        let g = two_groups(8);
        let totals = [4.1e5, 5.0e5, 3.8e5, 4.6e5, 4.4e5, 5.2e5, 3.9e5, 4.8e5];
        let y = [41_000.0, 57_000.0, 35_000.0, 52_000.0, 61_000.0, 80_000.0, 47_000.0, 70_000.0];
        let off: Vec<f64> = totals.iter().map(|t: &f64| t.ln()).collect();
        let d = Design::builder(8).factor("group", &g).build().unwrap();
        let opts = GlmOptions { offset: Some(&off), ..Default::default() };
        let fit = fit_glm(&d, &y, Family::NegativeBinomialMl, &opts).unwrap();
        let a = fit.alpha.unwrap();
        assert!(fit.converged && a > 1e-4 && a < 1.0, "alpha {a}");
        // profile log-likelihood is maximal at alpha-hat
        let at = |alpha: f64| fit_glm(&d, &y, Family::NegativeBinomial(alpha), &opts).unwrap().llf;
        assert!(close(at(a), fit.llf, 1e-12) && at(a * 1.01) < fit.llf && at(a * 0.99) < fit.llf);
        let red = fit_glm(&d.without(&["group[T.B]"]).unwrap(), &y, Family::NegativeBinomialMl, &opts).unwrap();
        let lr = lr_test(&fit, &red).unwrap();
        assert!(lr.statistic > 0.0 && lr.p > 0.0 && lr.p < 1.0 && lr.df_num == 1.0);
    }

    #[test]
    fn nested_tests_refuse_unrelated_models() {
        let g = two_groups(8);
        let age = [31.0, 45.0, 52.0, 28.0, 60.0, 39.0, 47.0, 55.0];
        let other = [3.0, 1.0, 4.0, 1.0, 5.0, 9.0, 2.0, 6.0];
        let y = [1.2, 2.0, 2.9, 0.7, 3.8, 1.9, 2.2, 3.1];
        let full = Design::builder(8).factor("group", &g).numeric("age", &age).build().unwrap();
        let red = full.without(&["group[T.B]"]).unwrap();
        let unrelated = Design::builder(8).numeric("other", &other).build().unwrap();
        let o = GlmOptions::default();
        let (ff, fr, fu) = (fit_glm(&full, &y, Family::Gaussian, &o).unwrap(), fit_glm(&red, &y, Family::Gaussian, &o).unwrap(), fit_glm(&unrelated, &y, Family::Gaussian, &o).unwrap());
        let f = f_test(&ff, &fr).unwrap();
        // one restriction: F equals the squared t of the dropped coefficient
        assert!(close(f.statistic, ff.statistic[1].powi(2), 1e-10) && close(f.p, ff.p[1], 1e-9));
        assert!(f_test(&ff, &fu).unwrap_err().contains("not nested"));
        assert!(lr_test(&ff, &ff).unwrap_err().contains("fewer coefficients"));
    }

    #[test]
    fn moderated_linear_matches_the_reference_with_a_missing_value_and_a_covariate() {
        // tools/gen_moderated_linear_reference.py (numpy/scipy, from Smyth 2004)
        let group = ["A", "A", "A", "B", "B", "B", "A", "B"];
        let age = [30.0, 45.0, 52.0, 33.0, 47.0, 60.0, 41.0, 38.0];
        let design = Design::builder(8).factor_with_reference("group", &group, "A").numeric("age", &age).build().unwrap();
        let c = design.contrast(&[("group[T.B]", 1.0)]).unwrap();
        let nan = f64::NAN;
        let y = vec![
            vec![1.0, 1.2, 0.9, 2.1, 2.4, 2.0, 1.1, 2.2],
            vec![0.5, 0.7, 0.4, 0.6, 0.5, 0.8, 0.6, 0.4],
            vec![3.0, 3.5, 2.8, 3.1, nan, 3.6, 3.2, 3.0],
            vec![1.5, 1.4, 1.9, 1.2, 1.6, 1.3, 1.7, 1.1],
            vec![0.2, 0.9, 0.4, 0.3, 0.8, 1.6, 0.5, 0.1],
            vec![nan, nan, nan, 1.0, 2.0, 3.0, nan, 4.0],
        ];
        let (rows, (d0, s0)) = moderated_linear(&y, &design, &c).unwrap();
        assert!((d0 - 234.308272189797).abs() < 1e-6 && (s0 - 0.061394270476).abs() < 1e-10, "{d0} {s0}");
        let want = [(1.132222222222, 6.441720026500, 239.308272189797, 6.425763087946e-10), (0.011481481481, 0.065355052423, 239.308272189797, 9.479458732582e-01), (0.088250000000, 0.462593621652, 238.308272189797, 6.440777809802e-01), (-0.349814814815, -1.984171634470, 239.308272189797, 4.837918206763e-02), (0.101851851852, 0.571127465154, 239.308272189797, 5.684491967609e-01)];
        for (k, w) in want.iter().enumerate() {
            let r = rows[k].as_ref().unwrap();
            assert!((r.estimate - w.0).abs() < 1e-9 && (r.t - w.1).abs() < 1e-7 && (r.df - w.2).abs() < 1e-6 && (r.p / w.3 - 1.0).abs() < 1e-6, "row {k}: {r:?}");
        }
        assert_eq!(rows[2].as_ref().unwrap().n, 7);
        // only group B has values: the group effect cannot be estimated, and the row says so (the others still fit)
        assert!(rows[5].as_ref().unwrap_err().contains("inestimable") || rows[5].as_ref().unwrap_err().contains("degrees of freedom"), "{:?}", rows[5]);
    }
}
