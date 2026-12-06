//! Generalized extreme Studentized deviate (ESD) test for up to `r` outliers.
//!
//! Rosner, "Percentage points for a generalized ESD many-outlier procedure", Technometrics 25:165-172 (1983).
//! For `i = 1..r`: `R_i = max |x - centre| / scale` over the values not yet removed, the most extreme value is
//! removed, and `lambda_i = (n - i) t_{p, n-i-1} / sqrt((n - i - 1 + t^2)(n - i + 1))` with
//! `p = 1 - alpha / (2 (n - i + 1))`. The number of outliers is the largest `i` with `R_i > lambda_i`.
//!
//! `robust` uses the median and the normal-consistent MAD (1.4826 MAD) as centre and scale instead of the mean
//! and SD, as flow-rate QC does: a long clog would otherwise inflate the SD and hide itself.

use crate::distrib::t_ppf;

/// Indices of the outliers found (in the order they were removed: most extreme first).
pub fn generalized_esd(x: &[f64], alpha: f64, max_outliers: usize, robust: bool) -> Vec<usize> {
    let mut idx: Vec<usize> = (0..x.len()).filter(|&i| x[i].is_finite()).collect();
    let n = idx.len();
    let r = max_outliers.min(n.saturating_sub(3));
    let mut removed = Vec::new();
    let mut found = 0;
    for i in 1..=r {
        let vals: Vec<f64> = idx.iter().map(|&k| x[k]).collect();
        let (c, s) = if robust {
            let m = crate::stats::median(&vals);
            (m, 1.4826 * crate::stats::median(&vals.iter().map(|v| (v - m).abs()).collect::<Vec<_>>()))
        } else {
            let m = vals.iter().sum::<f64>() / vals.len() as f64;
            (m, (vals.iter().map(|v| (v - m).powi(2)).sum::<f64>() / (vals.len() - 1) as f64).sqrt())
        };
        if !(s > 0.0) {
            break;
        }
        let (pos, dev) = vals.iter().enumerate().map(|(p, v)| (p, (v - c).abs())).fold((0, f64::NEG_INFINITY), |a, b| if b.1 > a.1 { b } else { a });
        let ri = dev / s;
        let nf = n as f64;
        let fi = i as f64;
        let p = 1.0 - alpha / (2.0 * (nf - fi + 1.0));
        let t = t_ppf(p, nf - fi - 1.0);
        let lambda = (nf - fi) * t / ((nf - fi - 1.0 + t * t) * (nf - fi + 1.0)).sqrt();
        removed.push(idx[pos]);
        idx.remove(pos);
        if ri > lambda {
            found = i;
        }
    }
    removed.truncate(found);
    removed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rosner_1983_example() {
        // the 54 values of Rosner's example (as reproduced in the NIST/SEMATECH e-Handbook, section 1.3.5.17.3):
        // up to 10 outliers at alpha 0.05 finds exactly 3 (6.01, 5.42, 5.34)
        let x = [
            -0.25, 0.68, 0.94, 1.15, 1.20, 1.26, 1.26, 1.34, 1.38, 1.43, 1.49, 1.49, 1.55, 1.56, 1.58, 1.65, 1.69, 1.70, 1.76, 1.77, 1.81, 1.91, 1.94, 1.96, 1.99, 2.06, 2.09, 2.10, 2.14, 2.15, 2.23, 2.24, 2.26, 2.35, 2.37, 2.40, 2.47, 2.54, 2.62, 2.64, 2.90, 2.92, 2.92, 2.93, 3.21, 3.26, 3.30, 3.59, 3.68, 4.30, 4.64, 5.34, 5.42, 6.01,
        ];
        let out = generalized_esd(&x, 0.05, 10, false);
        assert_eq!(out, vec![53, 52, 51], "{out:?}");
    }

    #[test]
    fn a_clog_and_a_burst_in_a_flow_rate_series_match_scipy() {
        // rust/tools/gen_esd_reference.py: Poisson(100) slices, slices 50-59 clogged at 5, slice 120 a burst of 400
        let counts = [106.0, 136.0, 92.0, 109.0, 89.0, 98.0, 89.0, 103.0, 107.0, 101.0, 101.0, 88.0, 101.0, 97.0, 97.0, 108.0, 96.0, 106.0, 102.0, 115.0, 104.0, 100.0, 117.0, 111.0, 116.0, 95.0, 103.0, 103.0, 100.0, 81.0, 87.0, 96.0, 77.0, 105.0, 102.0, 100.0, 100.0, 105.0, 96.0, 95.0, 99.0, 103.0, 93.0, 98.0, 83.0, 105.0, 95.0, 103.0, 108.0, 97.0, 5.0, 5.0, 5.0, 5.0, 5.0, 5.0, 5.0, 5.0, 5.0, 5.0, 82.0, 107.0, 84.0, 109.0, 95.0, 96.0, 95.0, 119.0, 83.0, 102.0, 114.0, 124.0, 91.0, 92.0, 86.0, 121.0, 104.0, 119.0, 111.0, 116.0, 97.0, 95.0, 112.0, 91.0, 112.0, 97.0, 86.0, 92.0, 90.0, 122.0, 124.0, 101.0, 100.0, 99.0, 89.0, 113.0, 93.0, 92.0, 92.0, 97.0, 104.0, 83.0, 98.0, 102.0, 114.0, 89.0, 103.0, 104.0, 91.0, 90.0, 102.0, 111.0, 98.0, 81.0, 106.0, 96.0, 97.0, 112.0, 98.0, 104.0, 400.0, 120.0, 105.0, 107.0, 102.0, 88.0, 98.0, 107.0, 99.0, 113.0, 97.0, 86.0, 95.0, 106.0, 108.0, 105.0, 98.0, 101.0, 94.0, 100.0, 116.0, 111.0, 112.0, 93.0, 112.0, 82.0, 93.0, 124.0, 92.0, 88.0, 104.0, 99.0, 99.0, 100.0, 104.0, 100.0, 100.0, 116.0, 107.0, 96.0, 106.0, 102.0, 104.0, 96.0, 113.0, 95.0, 94.0, 94.0, 100.0, 104.0, 110.0, 120.0, 95.0, 99.0, 85.0, 104.0, 102.0, 106.0, 95.0, 105.0, 98.0, 112.0, 116.0, 104.0, 89.0, 108.0, 99.0, 92.0, 108.0, 93.0, 106.0, 87.0, 108.0, 90.0, 108.0, 108.0, 105.0, 114.0, 116.0, 94.0];
        let mut robust = generalized_esd(&counts, 0.01, 40, true);
        robust.sort_unstable();
        assert_eq!(robust, vec![1, 50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 120]);
        let mut plain = generalized_esd(&counts, 0.01, 40, false);
        plain.sort_unstable();
        assert_eq!(plain, vec![50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 120]);
    }
}
