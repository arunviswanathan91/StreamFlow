//! Dose-response curves: the four- and five-parameter log-logistic models in the parameterisation of Ritz et al.
//! (2015, "Dose-response analysis using R", PLoS ONE; the LL.4 / LL.5 forms), fitted by bounded least squares
//! ([`crate::fitting::curve_fit_bounded`]), with standard errors from `s^2 (J'J)^-1`, the EC50 and its delta-method
//! confidence interval, and the Z' factor of an assay plate (Zhang, Chung & Oldenburg 1999).
//!
//! `f(x) = c + (d - c) / (1 + (x / e)^b)^g`, with `g = 1` for 4PL. With `b > 0` the response goes from `d` at zero
//! dose to `c` at very high dose (with `b < 0` the other way round); `e` is the dose half-way between the plateaus
//! for 4PL and `b` the slope. For 5PL (`g != 1`) the curve is asymmetric and the dose that gives the half-way
//! response is `e (2^(1/g) - 1)^(1/b)`, which is what EC50 reports here.

use crate::distrib::t_ppf;
use crate::fitting::curve_fit_bounded;
use crate::linalg::invert;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DoseModel {
    Ll4,
    Ll5,
}

impl DoseModel {
    pub fn label(self) -> &'static str {
        match self {
            DoseModel::Ll4 => "4-parameter log-logistic (LL.4)",
            DoseModel::Ll5 => "5-parameter log-logistic (LL.5)",
        }
    }
    /// What each of [`DoseFit::params`] is, in order.
    pub fn param_names(self) -> &'static [&'static str] {
        &["slope b", "lower c", "upper d", "midpoint e", "asymmetry f"][..self.n_params()]
    }
    fn n_params(self) -> usize {
        match self {
            DoseModel::Ll4 => 4,
            DoseModel::Ll5 => 5,
        }
    }
}

/// Parameters are reported as `b, c, d, e` (and `g` for LL.5).
#[derive(Debug, Clone)]
pub struct DoseFit {
    pub model: DoseModel,
    pub params: Vec<f64>,
    pub se: Vec<f64>,
    /// Covariance of `params`, k x k row-major: `s^2 (J'J)^-1`.
    pub cov: Vec<f64>,
    /// The dose giving the response half-way between the plateaus, its standard error (delta method) and the
    /// `level` confidence interval `ec50 +- t se` (as drc's ED reports it), plus the interval on the log scale
    /// (`exp(ln ec50 +- t se(ln ec50))`, never below 0).
    pub ec50: f64,
    pub ec50_se: f64,
    pub ec50_ci: (f64, f64),
    pub ec50_ci_log: (f64, f64),
    pub residual_sd: f64,
    pub df: usize,
    pub r_squared: f64,
    pub converged: bool,
}

pub fn predict(model: DoseModel, p: &[f64], x: f64) -> f64 {
    let (b, c, d, e) = (p[0], p[1], p[2], p[3]);
    let g = if model == DoseModel::Ll5 { p[4] } else { 1.0 };
    let r = if x <= 0.0 { if b > 0.0 { 0.0 } else if b < 0.0 { f64::INFINITY } else { 1.0 } } else { (x / e).powf(b) };
    c + (d - c) / (1.0 + r).powf(g)
}

fn ec50_of(model: DoseModel, p: &[f64]) -> f64 {
    match model {
        DoseModel::Ll4 => p[3],
        DoseModel::Ll5 => p[3] * (2f64.powf(1.0 / p[4]) - 1.0).powf(1.0 / p[0]),
    }
}

/// Fit `model` to doses `x` (>= 0; 0 is allowed and sits on a plateau) and responses `y`.
pub fn fit_dose_response(x: &[f64], y: &[f64], model: DoseModel, level: f64) -> Result<DoseFit, String> {
    let n = x.len();
    let k = model.n_params();
    if y.len() != n {
        return Err("one response per dose".into());
    }
    if !(level > 0.0 && level < 1.0) {
        return Err(format!("the confidence level must be between 0 and 1 (got {level})"));
    }
    if x.iter().chain(y).any(|v| !v.is_finite()) || x.iter().any(|&v| v < 0.0) {
        return Err("doses must be 0 or more and every value finite".into());
    }
    let pos: Vec<f64> = x.iter().copied().filter(|&v| v > 0.0).collect();
    let mut distinct = pos.clone();
    distinct.sort_by(f64::total_cmp);
    distinct.dedup();
    if distinct.len() < 3 {
        return Err(format!("{} distinct non-zero dose(s); a curve needs at least 3 (better 5 or more)", distinct.len()));
    }
    if n <= k {
        return Err(format!("{n} points for {k} parameters: nothing left to judge the fit"));
    }
    let (ymin, ymax) = y.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |a, &v| (a.0.min(v), a.1.max(v)));
    let span = (ymax - ymin).max(1e-12);
    let (lx_lo, lx_hi) = (distinct[0].ln(), distinct[distinct.len() - 1].ln());
    // parameters inside the fitter: b, c, d, ln e (, g)
    let model_fn = |q: &[f64], xs: &[f64], out: &mut [f64]| {
        let mut p = q.to_vec();
        p[3] = q[3].exp();
        for (o, &xv) in out.iter_mut().zip(xs) {
            *o = predict(model, &p, xv);
        }
    };
    let mut lb = vec![-30.0, ymin - 2.0 * span, ymin - 2.0 * span, lx_lo - 5.0];
    let mut ub = vec![30.0, ymax + 2.0 * span, ymax + 2.0 * span, lx_hi + 5.0];
    if model == DoseModel::Ll5 {
        lb.push(0.05);
        ub.push(20.0);
    }
    let mid = 0.5 * (ymin + ymax);
    let x_mid = x.iter().zip(y).filter(|(xv, _)| **xv > 0.0).min_by(|a, b| (a.1 - mid).abs().total_cmp(&(b.1 - mid).abs())).map_or(distinct[distinct.len() / 2], |p| *p.0);
    // both directions of the curve; keep the better fit
    let mut best: Option<crate::fitting::Fit> = None;
    for b0 in [1.0, -1.0] {
        let mut p0 = vec![b0, ymin, ymax, x_mid.ln()];
        if model == DoseModel::Ll5 {
            p0.push(1.0);
        }
        if let Ok(f) = curve_fit_bounded(&model_fn, x, y, &p0, &lb, &ub, 500) {
            if best.as_ref().is_none_or(|b| f.cost < b.cost) {
                best = Some(f);
            }
        }
    }
    let fit = best.ok_or("the curve could not be fitted")?;
    let q = fit.params.clone();
    let mut p = q.clone();
    p[3] = q[3].exp();
    if p[0].abs() < 1e-4 {
        return Err("the response does not change with the dose (the fitted slope is 0), so there is no EC50".into());
    }
    // LL.4 describes the same curve with (b, c, d) and (-b, d, c): report it with b > 0, so d is the zero-dose plateau
    if model == DoseModel::Ll4 && p[0] < 0.0 {
        p[0] = -p[0];
        p.swap(1, 2);
    }
    // Jacobian in the reported parameters (b, c, d, e, g), central differences
    let mut jac = vec![0.0; n * k];
    for j in 0..k {
        let h = 1e-6 * p[j].abs().max(1e-6);
        let (mut up, mut dn) = (p.clone(), p.clone());
        up[j] += h;
        dn[j] -= h;
        for i in 0..n {
            jac[i * k + j] = (predict(model, &up, x[i]) - predict(model, &dn, x[i])) / (2.0 * h);
        }
    }
    let mut jtj = vec![0.0; k * k];
    for a in 0..k {
        for b in 0..k {
            jtj[a * k + b] = (0..n).map(|i| jac[i * k + a] * jac[i * k + b]).sum();
        }
    }
    let df = n - k;
    let rss: f64 = (0..n).map(|i| (y[i] - predict(model, &p, x[i])).powi(2)).sum();
    let s2 = rss / df as f64;
    let cov: Vec<f64> = invert(&jtj, k).map_err(|_| "the fitted curve leaves a parameter undetermined (doses do not reach a plateau?)".to_string())?.iter().map(|v| v * s2).collect();
    let se: Vec<f64> = (0..k).map(|j| cov[j * k + j].max(0.0).sqrt()).collect();
    // EC50 and its gradient
    let ec50 = ec50_of(model, &p);
    let mut grad = vec![0.0; k];
    for j in [0usize, 3, 4].into_iter().filter(|&j| j < k) {
        let h = 1e-6 * p[j].abs().max(1e-6);
        let (mut up, mut dn) = (p.clone(), p.clone());
        up[j] += h;
        dn[j] -= h;
        grad[j] = (ec50_of(model, &up) - ec50_of(model, &dn)) / (2.0 * h);
    }
    let var_ec50: f64 = (0..k).map(|a| (0..k).map(|b| grad[a] * cov[a * k + b] * grad[b]).sum::<f64>()).sum();
    let ec50_se = var_ec50.max(0.0).sqrt();
    let t = t_ppf(0.5 + level / 2.0, df as f64);
    let log_se = ec50_se / ec50;
    let mean = y.iter().sum::<f64>() / n as f64;
    let tss: f64 = y.iter().map(|v| (v - mean).powi(2)).sum();
    Ok(DoseFit {
        model,
        params: p,
        se,
        cov,
        ec50,
        ec50_se,
        ec50_ci: ((ec50 - t * ec50_se).max(0.0), ec50 + t * ec50_se),
        ec50_ci_log: ((ec50.ln() - t * log_se).exp(), (ec50.ln() + t * log_se).exp()),
        residual_sd: s2.sqrt(),
        df,
        r_squared: if tss > 0.0 { 1.0 - rss / tss } else { f64::NAN },
        converged: fit.converged,
    })
}

/// Z' factor of an assay (Zhang et al. 1999): `1 - 3 (sd_pos + sd_neg) / |mean_pos - mean_neg|` (sample SDs).
/// Above 0.5 is an excellent assay, 0 to 0.5 marginal, below 0 the controls overlap.
pub fn z_prime(pos: &[f64], neg: &[f64]) -> Option<f64> {
    if pos.len() < 2 || neg.len() < 2 {
        return None;
    }
    let ms = |v: &[f64]| {
        let m = v.iter().sum::<f64>() / v.len() as f64;
        (m, (v.iter().map(|x| (x - m).powi(2)).sum::<f64>() / (v.len() - 1) as f64).sqrt())
    };
    let ((mp, sp), (mn, sn)) = (ms(pos), ms(neg));
    let gap = (mp - mn).abs();
    (gap > 0.0).then(|| 1.0 - 3.0 * (sp + sn) / gap)
}

/// Stain index of one titration point: `(median+ - median-) / (2 rSD-)`, with rSD the robust SD of the negatives
/// `(p84.13 - p15.87) / 2` (Maecker, Frey, Nomura & Trotter 2004, Cytometry A; the robust SD as FlowJo reports it).
/// Returns `(si, median+, median-, rSD-)`, or None when either side is empty or the negatives have no spread.
pub fn stain_index(pos: &[f64], neg: &[f64]) -> Option<(f64, f64, f64, f64)> {
    if pos.is_empty() || neg.len() < 2 {
        return None;
    }
    let (mp, mn) = (crate::stats::median(pos), crate::stats::median(neg));
    let rsd = (crate::stats::percentile(neg, 84.13) - crate::stats::percentile(neg, 15.87)) / 2.0;
    (rsd > 0.0).then(|| ((mp - mn) / (2.0 * rsd), mp, mn, rsd))
}

/// Saturation fit of stain index against antibody concentration, `SI(c) = SImax c / (K + c)` by least squares.
/// Returns `(SImax, K, c90)`, `c90 = 9 K` the concentration that reaches 90% of SImax.
pub fn titration_fit(conc: &[f64], si: &[f64]) -> Result<(f64, f64, f64), String> {
    if conc.len() != si.len() || conc.len() < 3 {
        return Err("a titration fit needs at least 3 concentrations with a stain index".into());
    }
    if conc.iter().any(|&c| !(c > 0.0)) || si.iter().any(|v| !v.is_finite()) {
        return Err("concentrations must be positive and stain indices finite".into());
    }
    let smax = si.iter().cloned().fold(f64::NEG_INFINITY, f64::max).max(1e-9);
    let cmax = conc.iter().cloned().fold(0.0, f64::max);
    let cmin = conc.iter().cloned().fold(f64::INFINITY, f64::min);
    let model = |q: &[f64], xs: &[f64], out: &mut [f64]| {
        for (o, &c) in out.iter_mut().zip(xs) {
            *o = q[0] * c / (q[1] + c);
        }
    };
    let f = curve_fit_bounded(&model, conc, si, &[smax * 1.1, cmin.max(cmax * 0.1)], &[0.0, cmin * 1e-3], &[smax * 20.0, cmax * 100.0], 500)?;
    Ok((f.params[0], f.params[1], 9.0 * f.params[1]))
}

#[cfg(test)]
mod tests {
    use super::*;

    const X: [f64; 20] = [0.0, 0.01, 0.03, 0.1, 0.3, 1.0, 3.0, 10.0, 30.0, 100.0, 0.0, 0.01, 0.03, 0.1, 0.3, 1.0, 3.0, 10.0, 30.0, 100.0];

    fn close(a: f64, b: f64, rel: f64) -> bool {
        (a - b).abs() <= rel * b.abs().max(1e-12)
    }

    #[test]
    fn four_and_five_parameter_fits_match_the_scipy_reference() {
        // tools/gen_dose_reference.py (scipy.optimize.curve_fit from several starts, pcov, delta method); LL.5 has
        // two local fits, one per direction of b, and both programs land on the lower one (rss 8.0086)
        let y4 = [98.1, 97.0, 95.2, 88.0, 70.9, 44.1, 22.3, 11.8, 8.2, 7.1, 99.0, 96.1, 93.9, 86.2, 73.5, 46.0, 20.9, 12.5, 7.4, 6.6];
        let f = fit_dose_response(&X, &y4, DoseModel::Ll4, 0.95).unwrap();
        let want = [1.0593195845, 6.1902036045, 97.7772054700, 0.7258745629];
        let want_se = [0.0291455909, 0.5593268390, 0.4930769754, 0.0211087268];
        for j in 0..4 {
            assert!(close(f.params[j], want[j], 1e-5) && close(f.se[j], want_se[j], 1e-3), "{j}: {:?} {:?}", f.params, f.se);
        }
        assert!(close(f.ec50, 0.7258745629, 1e-5) && close(f.ec50_ci.0, 0.6811260611, 1e-4) && close(f.ec50_ci.1, 0.7706230646, 1e-4) && f.df == 16, "{f:?}");
        assert!(f.ec50_ci_log.0 < f.ec50 && f.ec50_ci_log.1 > f.ec50 && f.r_squared > 0.99);

        let y5 = [5.2, 5.9, 7.8, 14.6, 33.0, 61.8, 80.1, 87.9, 90.2, 90.8, 4.7, 6.4, 8.6, 15.9, 31.1, 59.6, 81.5, 88.6, 89.7, 91.4];
        let f = fit_dose_response(&X, &y5, DoseModel::Ll5, 0.95).unwrap();
        let want = [-1.2828073103, 4.9685371026, 90.8982477240, 0.7884809851, 0.7772119442];
        let want_se = [0.0715780505, 0.4205659447, 0.3867021406, 0.1128575563, 0.1016282355];
        for j in 0..5 {
            assert!(close(f.params[j], want[j], 1e-4) && close(f.se[j], want_se[j], 2e-3), "{j}: {:?} {:?}", f.params, f.se);
        }
        assert!(close(f.ec50, 0.5935168675, 1e-4) && close(f.ec50_se, 0.0117619062, 2e-3) && f.df == 15, "{f:?}");
    }

    #[test]
    fn z_prime_and_refusals() {
        let z = z_prime(&[95.1, 97.3, 96.0, 94.4], &[5.5, 6.1, 4.8, 5.9]).unwrap();
        assert!((z - 0.939237857210).abs() < 1e-10, "{z}");
        assert!(z_prime(&[1.0], &[2.0, 3.0]).is_none());
        assert!(fit_dose_response(&[0.0, 1.0, 1.0, 2.0, 2.0, 0.0], &[1.0, 2.0, 2.0, 3.0, 3.0, 1.0], DoseModel::Ll4, 0.95).unwrap_err().contains("distinct"));
        assert!(fit_dose_response(&[1.0, 2.0, -3.0, 4.0, 5.0], &[1.0; 5], DoseModel::Ll4, 0.95).is_err());
    }

    #[test]
    fn stain_index_and_saturation() {
        // negatives N(100, 20): rSD 20; positives at 900 -> SI = 800 / 40 = 20
        let neg: Vec<f64> = (1..2000).map(|i| 100.0 + 20.0 * crate::distrib::norm_ppf(i as f64 / 2000.0)).collect();
        let pos = vec![900.0; 50];
        let (si, mp, mn, rsd) = stain_index(&pos, &neg).unwrap();
        assert!((mp - 900.0).abs() < 1e-9 && (mn - 100.0).abs() < 0.1 && (rsd - 20.0).abs() < 0.1 && (si - 20.0).abs() < 0.1, "{si} {mn} {rsd}");
        // SI = 50 c / (2 + c) exactly: SImax 50, K 2, c90 18
        let c = [0.25, 0.5, 1.0, 2.0, 4.0, 8.0, 16.0];
        let s: Vec<f64> = c.iter().map(|&x| 50.0 * x / (2.0 + x)).collect();
        let (smax, k, c90) = titration_fit(&c, &s).unwrap();
        assert!((smax - 50.0).abs() < 1e-4 && (k - 2.0).abs() < 1e-5 && (c90 - 18.0).abs() < 1e-4, "{smax} {k} {c90}");
    }
}
