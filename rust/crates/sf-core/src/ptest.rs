//! Parametric tests, p-value adjustment, exact intervals and effect sizes.
//!
//! * t tests: Welch (unequal variances), Student (pooled), paired; as `scipy.stats.ttest_ind` / `ttest_rel`.
//! * One-way ANOVA (`scipy.stats.f_oneway`), Welch's ANOVA (Welch 1951; `statsmodels anova_oneway(use_var="unequal")`),
//!   repeated-measures ANOVA on a complete subjects x conditions table (randomized block, no sphericity correction),
//!   Friedman's test with tie correction (`scipy.stats.friedmanchisquare`).
//! * `p_adjust`: Bonferroni, Holm (1979), Benjamini-Hochberg (1995), Benjamini-Yekutieli (2001), as R's `p.adjust`
//!   (NaN p-values are left out of the family and stay NaN).
//! * Exact intervals: Clopper-Pearson (1934) for a proportion, Garwood (1936) for a Poisson count.
//! * Effect sizes: Hedges' g with its small-sample correction (Hedges 1981), Cohen's d_z for pairs, the
//!   Hodges-Lehmann shift with its exact distribution-free interval (Hollander & Wolfe; R `wilcox.test(conf.int=TRUE)`),
//!   and a seeded percentile bootstrap.
//!
//! Sample variances here use n - 1 (they estimate a population variance between samples); the per-population event
//! statistics in [`crate::stats`] keep the population SD by project convention.

use crate::distrib::{chi2_sf, f_sf, norm_ppf, t_ppf, t_two_sided};
use crate::htest::{ln_gamma, mwu_counts, rank_average};
use crate::rng::Rng;
use crate::stats;

fn mean(v: &[f64]) -> f64 {
    v.iter().sum::<f64>() / v.len() as f64
}

/// Sample variance (n - 1).
pub fn var1(v: &[f64]) -> f64 {
    let m = mean(v);
    v.iter().map(|x| (x - m) * (x - m)).sum::<f64>() / (v.len() as f64 - 1.0)
}

fn check(v: &[f64], min: usize, what: &str) -> Result<(), String> {
    if v.len() < min {
        return Err(format!("{what} needs at least {min} values in each group."));
    }
    if v.iter().any(|x| !x.is_finite()) {
        return Err(format!("{what} received non-finite values."));
    }
    Ok(())
}

/// A t test: statistic, degrees of freedom, two-sided p, and the estimate with its confidence interval.
#[derive(Debug, Clone, PartialEq)]
pub struct TTest {
    pub t: f64,
    pub df: f64,
    pub p: f64,
    /// Mean of the first group minus the second (or mean of the paired differences).
    pub estimate: f64,
    pub ci: (f64, f64),
}

fn t_result(est: f64, se: f64, df: f64, level: f64) -> TTest {
    if se == 0.0 && est == 0.0 {
        // every value the same in both groups: nothing differs (as the rank tests say), where 0 / 0 has no value
        return TTest { t: 0.0, df, p: 1.0, estimate: 0.0, ci: (0.0, 0.0) };
    }
    let t = est / se;
    let q = t_ppf(0.5 + level / 2.0, df);
    let p = if se > 0.0 { t_two_sided(t, df) } else if est == 0.0 { f64::NAN } else { 0.0 };
    TTest { t, df, p, estimate: est, ci: (est - q * se, est + q * se) }
}

/// Welch's two-sample t test (`ttest_ind(x, y, equal_var=False)`), with the Welch interval for the difference.
pub fn welch_t(x: &[f64], y: &[f64], level: f64) -> Result<TTest, String> {
    check(x, 2, "Welch's t test")?;
    check(y, 2, "Welch's t test")?;
    let (nx, ny) = (x.len() as f64, y.len() as f64);
    let (ax, ay) = (var1(x) / nx, var1(y) / ny);
    let se = (ax + ay).sqrt();
    // without any spread the formula is 0 / 0: the samples counted, then
    let df = if se > 0.0 { (ax + ay).powi(2) / (ax * ax / (nx - 1.0) + ay * ay / (ny - 1.0)) } else { nx + ny - 2.0 };
    Ok(t_result(mean(x) - mean(y), se, df, level))
}

/// Student's two-sample t test with pooled variance (`ttest_ind(x, y)`).
pub fn student_t(x: &[f64], y: &[f64], level: f64) -> Result<TTest, String> {
    check(x, 2, "Student's t test")?;
    check(y, 2, "Student's t test")?;
    let (nx, ny) = (x.len() as f64, y.len() as f64);
    let sp2 = ((nx - 1.0) * var1(x) + (ny - 1.0) * var1(y)) / (nx + ny - 2.0);
    let se = (sp2 * (1.0 / nx + 1.0 / ny)).sqrt();
    Ok(t_result(mean(x) - mean(y), se, nx + ny - 2.0, level))
}

/// Paired t test on `x[i] - y[i]` (`ttest_rel(x, y)`).
pub fn paired_t(x: &[f64], y: &[f64], level: f64) -> Result<TTest, String> {
    if x.len() != y.len() {
        return Err(format!("A paired t test needs equal group sizes ({} vs {}).", x.len(), y.len()));
    }
    let d: Vec<f64> = x.iter().zip(y).map(|(a, b)| a - b).collect();
    check(&d, 2, "The paired t test")?;
    let n = d.len() as f64;
    Ok(t_result(mean(&d), (var1(&d) / n).sqrt(), n - 1.0, level))
}

/// An F test.
#[derive(Debug, Clone, PartialEq)]
pub struct FTest {
    pub f: f64,
    pub df1: f64,
    pub df2: f64,
    pub p: f64,
}

/// Classic one-way ANOVA (`scipy.stats.f_oneway`).
pub fn anova_oneway(groups: &[&[f64]]) -> Result<FTest, String> {
    if groups.len() < 2 {
        return Err("ANOVA needs at least two groups.".into());
    }
    for g in groups {
        check(g, 1, "ANOVA")?;
    }
    let n: f64 = groups.iter().map(|g| g.len() as f64).sum();
    let k = groups.len() as f64;
    let grand = groups.iter().flat_map(|g| g.iter()).sum::<f64>() / n;
    let ssb: f64 = groups.iter().map(|g| g.len() as f64 * (mean(g) - grand).powi(2)).sum();
    let ssw: f64 = groups.iter().map(|g| {
        let m = mean(g);
        g.iter().map(|x| (x - m).powi(2)).sum::<f64>()
    }).sum();
    let (df1, df2) = (k - 1.0, n - k);
    if !(df2 > 0.0) {
        return Err("ANOVA needs more values than groups.".into());
    }
    let f = (ssb / df1) / (ssw / df2);
    Ok(FTest { f, df1, df2, p: f_sf(f, df1, df2) })
}

/// Welch's heteroscedastic one-way ANOVA (Welch 1951).
pub fn welch_anova(groups: &[&[f64]]) -> Result<FTest, String> {
    if groups.len() < 2 {
        return Err("Welch's ANOVA needs at least two groups.".into());
    }
    for g in groups {
        check(g, 2, "Welch's ANOVA")?;
    }
    let k = groups.len() as f64;
    let w: Vec<f64> = groups.iter().map(|g| g.len() as f64 / var1(g)).collect();
    if w.iter().any(|x| !x.is_finite()) {
        return Err("Welch's ANOVA needs some spread inside every group (a group has all values equal).".into());
    }
    let ws: f64 = w.iter().sum();
    let mw: f64 = groups.iter().zip(&w).map(|(g, wi)| wi * mean(g)).sum::<f64>() / ws;
    let num = groups.iter().zip(&w).map(|(g, wi)| wi * (mean(g) - mw).powi(2)).sum::<f64>() / (k - 1.0);
    let tmp: f64 = groups.iter().zip(&w).map(|(g, wi)| (1.0 - wi / ws).powi(2) / (g.len() as f64 - 1.0)).sum();
    let den = 1.0 + 2.0 * (k - 2.0) / (k * k - 1.0) * tmp;
    let f = num / den;
    let (df1, df2) = (k - 1.0, (k * k - 1.0) / (3.0 * tmp));
    Ok(FTest { f, df1, df2, p: f_sf(f, df1, df2) })
}

/// Repeated-measures ANOVA on `table[subject][condition]` (complete rows only; randomized block, F on
/// (k - 1, (n - 1)(k - 1)) df, no sphericity correction).
pub fn rm_anova(table: &[Vec<f64>]) -> Result<FTest, String> {
    let n = table.len();
    let k = table.first().map(|r| r.len()).unwrap_or(0);
    if n < 2 || k < 2 || table.iter().any(|r| r.len() != k || r.iter().any(|x| !x.is_finite())) {
        return Err("Repeated-measures ANOVA needs at least 2 subjects with a finite value in every condition.".into());
    }
    let (nf, kf) = (n as f64, k as f64);
    let grand = table.iter().flatten().sum::<f64>() / (nf * kf);
    let cond: Vec<f64> = (0..k).map(|j| table.iter().map(|r| r[j]).sum::<f64>() / nf).collect();
    let subj: Vec<f64> = table.iter().map(|r| mean(r)).collect();
    let ss_total: f64 = table.iter().flatten().map(|x| (x - grand).powi(2)).sum();
    let ss_cond = nf * cond.iter().map(|m| (m - grand).powi(2)).sum::<f64>();
    let ss_subj = kf * subj.iter().map(|m| (m - grand).powi(2)).sum::<f64>();
    let ss_err = (ss_total - ss_cond - ss_subj).max(0.0);
    let (df1, df2) = (kf - 1.0, (nf - 1.0) * (kf - 1.0));
    let f = (ss_cond / df1) / (ss_err / df2);
    Ok(FTest { f, df1, df2, p: f_sf(f, df1, df2) })
}

/// Friedman's rank test on `table[subject][condition]`, tie-corrected (`scipy.stats.friedmanchisquare`).
/// Returns `(chi-square, p)`.
pub fn friedman(table: &[Vec<f64>]) -> Result<(f64, f64), String> {
    let n = table.len();
    let k = table.first().map(|r| r.len()).unwrap_or(0);
    if k < 3 {
        return Err("Friedman's test needs at least 3 conditions (use the Wilcoxon signed-rank test for 2).".into());
    }
    if n < 2 || table.iter().any(|r| r.len() != k || r.iter().any(|x| !x.is_finite())) {
        return Err("Friedman's test needs at least 2 subjects with a finite value in every condition.".into());
    }
    let (nf, kf) = (n as f64, k as f64);
    let mut rsum = vec![0.0; k];
    let mut ties = 0.0;
    for r in table {
        let (rk, t) = rank_average(r);
        for j in 0..k {
            rsum[j] += rk[j];
        }
        ties += t.iter().map(|t| t * t * t - t).sum::<f64>();
    }
    let c = 1.0 - ties / (kf * (kf * kf - 1.0) * nf);
    if c <= 0.0 {
        return Err("Every subject has the same value in every condition; Friedman's test is undefined.".into());
    }
    let ssbn: f64 = rsum.iter().map(|r| r * r).sum();
    let chi = (12.0 / (kf * nf * (kf + 1.0)) * ssbn - 3.0 * nf * (kf + 1.0)) / c;
    Ok((chi, chi2_sf(chi, kf - 1.0)))
}

// ---- multiple testing ----------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Adjust {
    None,
    Bonferroni,
    Holm,
    /// Benjamini-Hochberg false discovery rate.
    BH,
    /// Benjamini-Yekutieli false discovery rate (any dependence).
    BY,
}

impl Adjust {
    pub fn parse(s: &str) -> Option<Adjust> {
        match s.trim().to_ascii_lowercase().replace(['-', '_', ' '], "").as_str() {
            "none" | "" => Some(Adjust::None),
            "bonferroni" => Some(Adjust::Bonferroni),
            "holm" => Some(Adjust::Holm),
            "bh" | "fdr" | "benjaminihochberg" | "fdrbh" => Some(Adjust::BH),
            "by" | "benjaminiyekutieli" | "fdrby" => Some(Adjust::BY),
            _ => None,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Adjust::None => "none",
            Adjust::Bonferroni => "Bonferroni",
            Adjust::Holm => "Holm",
            Adjust::BH => "Benjamini-Hochberg",
            Adjust::BY => "Benjamini-Yekutieli",
        }
    }
}

/// Adjusted p-values, as R's `p.adjust(p, method)`. Non-finite p-values are not counted in the family and are
/// returned unchanged.
pub fn p_adjust(p: &[f64], method: Adjust) -> Vec<f64> {
    let idx: Vec<usize> = (0..p.len()).filter(|&i| p[i].is_finite()).collect();
    let n = idx.len();
    let mut out = p.to_vec();
    if n == 0 || method == Adjust::None {
        return out;
    }
    let nf = n as f64;
    match method {
        Adjust::None => {}
        Adjust::Bonferroni => {
            for &i in &idx {
                out[i] = (p[i] * nf).min(1.0);
            }
        }
        Adjust::Holm => {
            let mut o = idx.clone();
            o.sort_by(|&a, &b| p[a].total_cmp(&p[b]));
            let mut run = 0.0f64;
            for (r, &i) in o.iter().enumerate() {
                run = run.max((nf - r as f64) * p[i]);
                out[i] = run.min(1.0);
            }
        }
        Adjust::BH | Adjust::BY => {
            let q = if method == Adjust::BY { (1..=n).map(|i| 1.0 / i as f64).sum::<f64>() } else { 1.0 };
            let mut o = idx.clone();
            o.sort_by(|&a, &b| p[b].total_cmp(&p[a])); // decreasing
            let mut run = f64::INFINITY;
            for (r, &i) in o.iter().enumerate() {
                let rank = (n - r) as f64; // ascending rank of this p
                run = run.min(q * nf / rank * p[i]);
                out[i] = run.min(1.0);
            }
        }
    }
    out
}

// ---- exact intervals -------------------------------------------------------------------------------------------

/// Clopper-Pearson interval for `x` successes in `n` trials, as proportions in 0..1.
pub fn clopper_pearson(x: u64, n: u64, level: f64) -> (f64, f64) {
    if n == 0 || x > n {
        return (f64::NAN, f64::NAN);
    }
    let a = 1.0 - level;
    let (xf, nf) = (x as f64, n as f64);
    let lo = if x == 0 { 0.0 } else { crate::distrib::beta_inv(a / 2.0, xf, nf - xf + 1.0) };
    let hi = if x == n { 1.0 } else { crate::distrib::beta_inv(1.0 - a / 2.0, xf + 1.0, nf - xf) };
    (lo, hi)
}

/// Garwood exact interval for a Poisson count.
pub fn garwood(count: u64, level: f64) -> (f64, f64) {
    let a = 1.0 - level;
    let c = count as f64;
    let lo = if count == 0 { 0.0 } else { crate::distrib::chi2_ppf(a / 2.0, 2.0 * c) / 2.0 };
    let hi = crate::distrib::chi2_ppf(1.0 - a / 2.0, 2.0 * c + 2.0) / 2.0;
    (lo, hi)
}

/// Counting precision of `n` events: Poisson CV in percent (100 / sqrt(n)).
pub fn poisson_cv_pct(n: u64) -> f64 {
    if n == 0 {
        f64::INFINITY
    } else {
        100.0 / (n as f64).sqrt()
    }
}

/// Events of the population needed for a counting CV of `cv_pct` (Roederer 2008: r = (100 / CV)^2).
pub fn events_for_cv(cv_pct: f64) -> f64 {
    (100.0 / cv_pct).powi(2)
}

// ---- effect sizes ------------------------------------------------------------------------------------------------

/// A standardized effect with its interval.
#[derive(Debug, Clone, PartialEq)]
pub struct Effect {
    pub name: String,
    pub estimate: f64,
    pub ci: (f64, f64),
}

/// Hedges' g (pooled SD, small-sample correction J) with a normal-approximation interval.
pub fn hedges_g(x: &[f64], y: &[f64], level: f64) -> Result<Effect, String> {
    check(x, 2, "Hedges' g")?;
    check(y, 2, "Hedges' g")?;
    let (n1, n2) = (x.len() as f64, y.len() as f64);
    let df = n1 + n2 - 2.0;
    let sp = (((n1 - 1.0) * var1(x) + (n2 - 1.0) * var1(y)) / df).sqrt();
    if !(sp > 0.0) {
        return Err("Hedges' g is undefined when neither group has any spread.".into());
    }
    let d = (mean(x) - mean(y)) / sp;
    let j = (ln_gamma(df / 2.0) - (df / 2.0).sqrt().ln() - ln_gamma((df - 1.0) / 2.0)).exp();
    let se = ((n1 + n2) / (n1 * n2) + d * d / (2.0 * (n1 + n2))).sqrt();
    let z = norm_ppf(0.5 + level / 2.0);
    Ok(Effect { name: "Hedges' g".into(), estimate: d * j, ci: ((d - z * se) * j, (d + z * se) * j) })
}

/// Cohen's d_z for paired values (mean difference / SD of differences).
pub fn cohen_dz(x: &[f64], y: &[f64], level: f64) -> Result<Effect, String> {
    if x.len() != y.len() {
        return Err("d_z needs pairs.".into());
    }
    let d: Vec<f64> = x.iter().zip(y).map(|(a, b)| a - b).collect();
    check(&d, 2, "Cohen's d_z")?;
    let n = d.len() as f64;
    let sd = var1(&d).sqrt();
    if !(sd > 0.0) {
        return Err("d_z is undefined when every pair differs by the same amount.".into());
    }
    let dz = mean(&d) / sd;
    let se = (1.0 / n + dz * dz / (2.0 * n)).sqrt();
    let z = norm_ppf(0.5 + level / 2.0);
    Ok(Effect { name: "Cohen's d_z".into(), estimate: dz, ci: (dz - z * se, dz + z * se) })
}

/// Hodges-Lehmann shift `x - y` (median of all pairwise differences) with the distribution-free interval
/// `[D(c), D(mn + 1 - c)]`: `c` from the exact Mann-Whitney null when both groups have fewer than 50 values
/// (R `qwilcox`), otherwise from its normal approximation.
pub fn hodges_lehmann(x: &[f64], y: &[f64], level: f64) -> Result<Effect, String> {
    check(x, 1, "The Hodges-Lehmann shift")?;
    check(y, 1, "The Hodges-Lehmann shift")?;
    let (m, n) = (x.len(), y.len());
    let mut d: Vec<f64> = Vec::with_capacity(m * n);
    for a in x {
        for b in y {
            d.push(a - b);
        }
    }
    d.sort_by(|a, b| a.total_cmp(b));
    let mn = m * n;
    let est = stats::median(&d);
    let alpha = 1.0 - level;
    let c = if m < 50 && n < 50 {
        let counts = mwu_counts(m.min(n), m.max(n));
        let total: f64 = counts.iter().sum();
        let mut cum = 0.0;
        let mut q = 0;
        for (u, c) in counts.iter().enumerate() {
            cum += c;
            if cum / total >= alpha / 2.0 {
                q = u;
                break;
            }
        }
        q.max(1)
    } else {
        let (mf, nf) = (m as f64, n as f64);
        let z = norm_ppf(1.0 - alpha / 2.0);
        ((mf * nf / 2.0 - z * (mf * nf * (mf + nf + 1.0) / 12.0).sqrt()).floor() as usize).max(1)
    };
    let lo = d[(c - 1).min(mn - 1)];
    let hi = d[(mn - c).min(mn - 1)];
    Ok(Effect { name: "Hodges-Lehmann shift".into(), estimate: est, ci: (lo, hi) })
}

/// Ratio of the geometric means of paired values `y / x`, from a t interval on `log2(y / x)`. Pairs where either
/// value is not positive are left out; the count left out is returned.
pub fn paired_ratio(x: &[f64], y: &[f64], level: f64) -> Result<(Effect, usize), String> {
    let l: Vec<f64> = x.iter().zip(y).filter(|(a, b)| **a > 0.0 && **b > 0.0).map(|(a, b)| (b / a).log2()).collect();
    let dropped = x.len().min(y.len()) - l.len();
    check(&l, 2, "The ratio of geometric means")?;
    let n = l.len() as f64;
    let se = (var1(&l) / n).sqrt();
    let m = mean(&l);
    let q = t_ppf(0.5 + level / 2.0, n - 1.0);
    Ok((Effect { name: "ratio of geometric means".into(), estimate: m.exp2(), ci: ((m - q * se).exp2(), (m + q * se).exp2()) }, dropped))
}

/// Seeded percentile bootstrap interval of `stat` over resamples of `v` (with replacement).
pub fn bootstrap_ci(v: &[f64], stat: impl Fn(&[f64]) -> f64, resamples: usize, level: f64, seed: u64) -> (f64, f64) {
    if v.is_empty() || resamples == 0 {
        return (f64::NAN, f64::NAN);
    }
    let mut rng = Rng::new(seed);
    let mut buf = vec![0.0; v.len()];
    let mut out: Vec<f64> = (0..resamples)
        .map(|_| {
            for b in buf.iter_mut() {
                *b = v[rng.below(v.len())];
            }
            stat(&buf)
        })
        .filter(|x| x.is_finite())
        .collect();
    if out.is_empty() {
        return (f64::NAN, f64::NAN);
    }
    out.sort_by(|a, b| a.total_cmp(b));
    let a = (1.0 - level) / 2.0;
    (stats::percentile(&out, 100.0 * a), stats::percentile(&out, 100.0 * (1.0 - a)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::distrib::{chi2_ppf, t_sf};

    #[test]
    fn p_adjust_matches_r_on_a_worked_example() {
        // R: p.adjust(c(0.01, 0.04, 0.03, 0.005, NA, 0.2), method)
        let p = [0.01, 0.04, 0.03, 0.005, f64::NAN, 0.2];
        let close = |a: &[f64], b: &[f64]| a.iter().zip(b).all(|(x, y)| (x.is_nan() && y.is_nan()) || (x - y).abs() < 1e-12);
        assert!(close(&p_adjust(&p, Adjust::Bonferroni), &[0.05, 0.2, 0.15, 0.025, f64::NAN, 1.0]));
        assert!(close(&p_adjust(&p, Adjust::Holm), &[0.04, 0.09, 0.09, 0.025, f64::NAN, 0.2]));
        assert!(close(&p_adjust(&p, Adjust::BH), &[0.025, 0.05, 0.05, 0.025, f64::NAN, 0.2]));
        let q = 1.0 + 0.5 + 1.0 / 3.0 + 0.25 + 0.2;
        let by = p_adjust(&p, Adjust::BY);
        assert!((by[0] - 0.025 * q).abs() < 1e-12 && (by[5] - 1.0f64.min(0.2 * q)).abs() < 1e-12);
    }

    #[test]
    fn exact_intervals_hit_their_closed_forms() {
        // x = 0: upper = 1 - (alpha/2)^(1/n)
        let (lo, hi) = clopper_pearson(0, 20, 0.95);
        assert_eq!(lo, 0.0);
        assert!((hi - (1.0 - 0.025f64.powf(1.0 / 20.0))).abs() < 1e-12);
        // Garwood, count 0: upper = -ln(0.025)
        let (lo, hi) = garwood(0, 0.95);
        assert_eq!(lo, 0.0);
        assert!((hi + 0.025f64.ln()).abs() < 1e-10);
        assert!((events_for_cv(10.0) - 100.0).abs() < 1e-12);
    }

    #[test]
    fn hodges_lehmann_on_shifted_samples_and_bootstrap_is_seeded() {
        let x: Vec<f64> = (0..12).map(|i| i as f64 + 5.0).collect();
        let y: Vec<f64> = (0..10).map(|i| i as f64 * 1.1).collect();
        let e = hodges_lehmann(&x, &y, 0.95).unwrap();
        assert!(e.ci.0 <= e.estimate && e.estimate <= e.ci.1);
        let a = bootstrap_ci(&x, |v| stats::median(v), 500, 0.95, 7);
        assert_eq!(a, bootstrap_ci(&x, |v| stats::median(v), 500, 0.95, 7));
    }

    #[test]
    /// Parity with SciPy 1.18 / statsmodels 0.14 (`tests/reference_ptest.txt`, written by `rust/tools/gen_ptest_reference.py`).
    fn every_reference_case_matches_scipy_and_statsmodels() {
        fn nums(s: &str) -> Vec<f64> {
            s.split_whitespace().map(|t| t.parse().unwrap_or_else(|_| panic!("bad number {t:?}"))).collect()
        }

        fn rel(a: f64, b: f64) -> f64 {
            if b == 0.0 {
                a.abs()
            } else {
                (a - b).abs() / b.abs()
            }
        }
        let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/reference_ptest.txt")).expect("reference_ptest.txt (run rust/tools/gen_ptest_reference.py)");
        let mut seen = std::collections::BTreeMap::<String, usize>::new();
        const TOL: f64 = 1e-9;
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            let parts: Vec<&str> = line.split(';').collect();
            let head: Vec<&str> = parts[0].split_whitespace().collect();
            let h: Vec<f64> = head[1..].iter().filter_map(|s| s.parse().ok()).collect();
            *seen.entry(head[0].to_string()).or_default() += 1;
            match head[0] {
                "tsf" => assert!(rel(t_sf(h[0], h[1]), h[2]) < TOL, "{line}: {}", t_sf(h[0], h[1])),
                "tppf" => assert!(rel(t_ppf(h[0], h[1]), h[2]) < TOL, "{line}: {}", t_ppf(h[0], h[1])),
                "fsf" => assert!(rel(f_sf(h[0], h[1], h[2]), h[3]) < TOL, "{line}: {}", f_sf(h[0], h[1], h[2])),
                "chi2ppf" => assert!(rel(chi2_ppf(h[0], h[1]), h[2]) < TOL, "{line}: {}", chi2_ppf(h[0], h[1])),
                "welch" | "student" | "paired" => {
                    let (x, y) = (nums(parts[1]), nums(parts[2]));
                    let r = match head[0] {
                        "welch" => welch_t(&x, &y, 0.95),
                        "student" => student_t(&x, &y, 0.95),
                        _ => paired_t(&x, &y, 0.95),
                    }
                    .unwrap();
                    assert!(rel(r.t, h[0]) < TOL && rel(r.df, h[1]) < TOL, "{line}: t {} df {}", r.t, r.df);
                    assert!(rel(r.p, h[2]) < TOL, "{}: p {} vs {}", head[0], r.p, h[2]);
                    assert!(rel(r.ci.0, h[3]) < TOL && rel(r.ci.1, h[4]) < TOL, "{}: ci {:?} vs {} {}", head[0], r.ci, h[3], h[4]);
                }
                "anova" | "welchanova" => {
                    let gs: Vec<Vec<f64>> = parts[1..].iter().map(|s| nums(s)).collect();
                    let refs: Vec<&[f64]> = gs.iter().map(|g| g.as_slice()).collect();
                    if head[0] == "anova" {
                        let r = anova_oneway(&refs).unwrap();
                        assert!(rel(r.f, h[0]) < TOL && rel(r.p, h[1]) < TOL, "{line}: {r:?}");
                    } else {
                        let r = welch_anova(&refs).unwrap();
                        assert!(rel(r.f, h[0]) < TOL && rel(r.df2, h[1]) < TOL && rel(r.p, h[2]) < TOL, "welch anova {r:?} vs {h:?}");
                    }
                }
                "friedman" | "rmanova" => {
                    let tab: Vec<Vec<f64>> = parts[1..].iter().map(|s| nums(s)).collect();
                    if head[0] == "friedman" {
                        let (chi, p) = friedman(&tab).unwrap();
                        assert!(rel(chi, h[0]) < TOL && rel(p, h[1]) < TOL, "friedman {chi} {p} vs {h:?}");
                    } else {
                        let r = rm_anova(&tab).unwrap();
                        assert!(rel(r.f, h[0]) < 1e-8 && rel(r.p, h[1]) < 1e-8, "rm anova {r:?} vs {h:?}");
                    }
                }
                "adjust" => {
                    let method = Adjust::parse(head[1]).unwrap();
                    let want = nums(&parts[0][parts[0].find(head[1]).unwrap() + head[1].len()..]);
                    let got = p_adjust(&nums(parts[1]), method);
                    for (g, w) in got.iter().zip(&want) {
                        assert!((g - w).abs() < 1e-12, "{}: {got:?} vs {want:?}", head[1]);
                    }
                }
                "clopper" => {
                    let (lo, hi) = clopper_pearson(h[0] as u64, h[1] as u64, 0.95);
                    assert!((lo - h[2]).abs() <= 1e-9 * h[2].max(1e-12) + 1e-300 && rel(hi, h[3]) < TOL, "{line}: {lo} {hi}");
                }
                "garwood" => {
                    let (lo, hi) = garwood(h[0] as u64, 0.95);
                    assert!(rel(lo, h[1]) < TOL && rel(hi, h[2]) < TOL, "{line}: {lo} {hi}");
                }
                other => panic!("unknown case {other}"),
            }
        }
        for k in ["tsf", "tppf", "fsf", "chi2ppf", "welch", "student", "paired", "anova", "welchanova", "friedman", "rmanova", "adjust", "clopper", "garwood"] {
            assert!(seen.get(k).copied().unwrap_or(0) > 0, "no {k} cases");
        }
    }

    #[test]
    fn groups_that_are_all_one_value_do_not_differ() {
        for t in [welch_t(&[5.0; 3], &[5.0; 4], 0.95), student_t(&[5.0; 3], &[5.0; 4], 0.95), paired_t(&[5.0; 3], &[5.0; 3], 0.95)] {
            let t = t.unwrap();
            assert!(t.p == 1.0 && t.t == 0.0 && t.df.is_finite() && t.ci == (0.0, 0.0), "{t:?}");
        }
        assert_eq!(welch_t(&[5.0; 3], &[6.0; 4], 0.95).unwrap().p, 0.0);
    }

    #[test]
    fn two_group_estimates_name_their_direction() {
        let g = |a: [f64; 4], b: [f64; 4]| vec![("before".to_string(), a.to_vec()), ("after".to_string(), b.to_vec())];
        let c = crate::htest::compare_groups(&g([10.0, 20.0, 30.0, 42.0], [20.0, 41.0, 58.0, 85.0]), true).unwrap();
        for e in &c.effects {
            if e.name.starts_with("ratio") {
                assert!(e.name.ends_with("after divided by before") && e.estimate > 1.9, "{e:?}");
            } else {
                assert!(e.name.ends_with("before minus after") && e.estimate < 0.0, "{e:?}");
            }
        }
        assert_eq!(c.effects.len(), 3);
        let c = crate::htest::compare_groups(&g([1.0, 2.0, 3.0, 4.0], [5.0, 6.5, 7.0, 8.0]), false).unwrap();
        assert!(c.effects.len() == 3 && c.effects.iter().all(|e| e.name.ends_with("before minus after") && e.estimate < 0.0), "{:?}", c.effects);
    }
}
