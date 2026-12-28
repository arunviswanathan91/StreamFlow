//! Straight-line relation between two measurements: least-squares line, Pearson and Spearman correlation with
//! p-values, and the confidence interval of Pearson's r (Fisher's z).

use crate::{distrib, htest, stats};

#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub n: usize,
    pub slope: f64,
    pub intercept: f64,
    pub r: f64,
    pub r2: f64,
    /// 95 % confidence interval of `r` (NaN below 4 pairs).
    pub r_ci: (f64, f64),
    pub p: f64,
    pub rho: f64,
    pub rho_p: f64,
    /// Residual standard deviation around the line.
    pub scatter: f64,
}

fn p_of(r: f64, n: usize) -> f64 {
    if n < 3 || !r.is_finite() {
        return f64::NAN;
    }
    if r.abs() >= 1.0 {
        return 0.0;
    }
    let df = (n - 2) as f64;
    (2.0 * distrib::t_sf(r.abs() * (df / (1.0 - r * r)).sqrt(), df)).min(1.0)
}

/// Fit `y` on `x` over the pairs where both are finite.
pub fn line(x: &[f64], y: &[f64]) -> Result<Line, String> {
    if x.len() != y.len() {
        return Err("the two measurements differ in number".into());
    }
    let (a, b): (Vec<f64>, Vec<f64>) = x.iter().zip(y).filter(|(a, b)| a.is_finite() && b.is_finite()).map(|(a, b)| (*a, *b)).unzip();
    let n = a.len();
    if n < 3 {
        return Err(format!("{n} pair(s) of values; a line needs at least 3"));
    }
    let nf = n as f64;
    let (ma, mb) = (stats::mean(&a), stats::mean(&b));
    let (mut sxx, mut syy, mut sxy) = (0.0, 0.0, 0.0);
    for (u, v) in a.iter().zip(&b) {
        sxx += (u - ma) * (u - ma);
        syy += (v - mb) * (v - mb);
        sxy += (u - ma) * (v - mb);
    }
    if !(sxx > 0.0 && syy > 0.0) {
        return Err("one of the two measurements has the same value everywhere".into());
    }
    let slope = sxy / sxx;
    let r = (sxy / (sxx * syy).sqrt()).clamp(-1.0, 1.0);
    let rho = stats::correlation(&htest::rank_average(&a).0, &htest::rank_average(&b).0);
    let r_ci = if n > 3 && r.abs() < 1.0 {
        let half = 1.959963984540054 / (nf - 3.0).sqrt();
        ((r.atanh() - half).tanh(), (r.atanh() + half).tanh())
    } else {
        (f64::NAN, f64::NAN)
    };
    Ok(Line { n, slope, intercept: mb - slope * ma, r, r2: r * r, r_ci, p: p_of(r, n), rho, rho_p: p_of(rho, n), scatter: ((syy - slope * sxy).max(0.0) / (nf - 2.0)).sqrt() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anscombe_and_a_perfect_rank_order() {
        // Anscombe 1973, first set: y = 3.00 + 0.500 x, r = 0.816, p = 0.00217
        let x = [10.0, 8.0, 13.0, 9.0, 11.0, 14.0, 6.0, 4.0, 12.0, 7.0, 5.0];
        let y = [8.04, 6.95, 7.58, 8.81, 8.33, 9.96, 7.24, 4.26, 10.84, 4.82, 5.68];
        let l = line(&x, &y).unwrap();
        assert!((l.slope - 0.5001).abs() < 1e-3 && (l.intercept - 3.0001).abs() < 1e-3 && (l.r - 0.81642).abs() < 1e-4 && (l.p - 0.00217).abs() < 1e-5, "{l:?}");
        assert!((l.scatter - 1.2366).abs() < 1e-3 && l.r_ci.0 < l.r && l.r_ci.1 > l.r);
        let c: Vec<f64> = x.iter().map(|v: &f64| v.powi(3)).collect();
        assert_eq!(line(&x, &c).unwrap().rho, 1.0);
        assert!(line(&x[..2], &y[..2]).is_err() && line(&x, &[1.0; 11]).is_err());
    }
}
