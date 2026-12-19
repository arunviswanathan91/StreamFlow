//! How much of a test sample is positive, judged against a control (an FMO, isotype or unstimulated tube) without
//! drawing a gate: the classic univariate comparisons.
//!
//! * Overton cumulative subtraction (Overton, "Modified histogram subtraction technique for analysis of flow
//!   cytometry data", Cytometry 9:619-626, 1988): % positive = 100 x the largest gap F_control(x) - F_test(x)
//!   between the two cumulative distributions, i.e. the one-sided Kolmogorov-Smirnov distance. It is a lower bound:
//!   positives that overlap the control's range are not counted.
//! * Probability binning (Roederer, Treister, Moore & Herzenberg, "Probability binning comparison: a metric for
//!   quantitating univariate distribution differences", Cytometry 45:37-46, 2001): bins holding equal shares of
//!   the control, a chi-squared distance between the two samples' bin proportions, and the metric T(chi2) that
//!   corrects it for the number of bins and events; T above about 4 means the distributions differ (p < 0.01 in the
//!   paper's simulations). Its % positive is the test's excess over the control summed over the bins.
//! * The plain threshold: % of the test above the control's 99.5th percentile.

use crate::stats;

#[derive(Debug, Clone, PartialEq)]
pub struct Overton {
    /// 100 x max_x (F_control(x) - F_test(x)), 0 when the test is nowhere to the right of the control.
    pub percent_positive: f64,
    /// Where the gap is largest.
    pub at: f64,
}

/// Overton cumulative subtraction.
pub fn overton(control: &[f64], test: &[f64]) -> Result<Overton, String> {
    let (c, t) = (finite_sorted(control), finite_sorted(test));
    if c.is_empty() || t.is_empty() {
        return Err("both the control and the test need events".into());
    }
    let (nc, nt) = (c.len() as f64, t.len() as f64);
    let mut xs: Vec<f64> = c.iter().chain(t.iter()).copied().collect();
    xs.sort_by(f64::total_cmp);
    xs.dedup();
    let (mut best, mut at) = (0.0f64, xs[0]);
    for &x in &xs {
        let fc = c.partition_point(|&v| v <= x) as f64 / nc;
        let ft = t.partition_point(|&v| v <= x) as f64 / nt;
        if fc - ft > best {
            best = fc - ft;
            at = x;
        }
    }
    Ok(Overton { percent_positive: 100.0 * best, at })
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProbBin {
    pub bins: usize,
    /// Sum over bins of (c - s)^2 / (c + s), c and s the control's and the test's share of events in the bin.
    pub chi2: f64,
    /// max(0, (chi2 - B/K) / (sqrt(B)/K)), K = the smaller sample's events.
    pub t: f64,
    /// 100 x sum over bins of max(0, s - c).
    pub percent_positive: f64,
}

/// Probability binning against the control. Bins: 2^floor(log2(Nc / 10)), at most `max_bins` (the paper: at
/// least about 10 control events per bin), edges at the control's quantiles (type 7).
pub fn probability_binning(control: &[f64], test: &[f64], max_bins: usize) -> Result<ProbBin, String> {
    let (c, t) = (finite_sorted(control), finite_sorted(test));
    if c.len() < 20 || t.is_empty() {
        return Err(format!("probability binning needs at least 20 control events (got {}) and a test with events", c.len()));
    }
    let b = (1usize << ((c.len() as f64 / 10.0).log2().floor() as u32)).clamp(2, max_bins.max(2));
    let edges: Vec<f64> = (1..b).map(|i| stats::percentile(&c, 100.0 * i as f64 / b as f64)).collect();
    let shares = |v: &[f64]| -> Vec<f64> {
        let mut h = vec![0.0; b];
        for &x in v {
            h[edges.partition_point(|&e| e < x)] += 1.0;
        }
        let n = v.len() as f64;
        h.iter().map(|x| x / n).collect()
    };
    let (cs, ts) = (shares(&c), shares(&t));
    let chi2: f64 = cs.iter().zip(&ts).filter(|(a, s)| *a + *s > 0.0).map(|(a, s)| (a - s).powi(2) / (a + s)).sum();
    let k = c.len().min(t.len()) as f64;
    let bf = b as f64;
    let tm = ((chi2 - bf / k) / (bf.sqrt() / k)).max(0.0);
    let pos = 100.0 * cs.iter().zip(&ts).map(|(a, s)| (s - a).max(0.0)).sum::<f64>();
    Ok(ProbBin { bins: b, chi2, t: tm, percent_positive: pos })
}

/// The control's `p`-th percentile (type 7) and the % of the test above it.
pub fn above_control(control: &[f64], test: &[f64], p: f64) -> Result<(f64, f64), String> {
    let (c, t) = (finite_sorted(control), finite_sorted(test));
    if c.is_empty() || t.is_empty() {
        return Err("both the control and the test need events".into());
    }
    let thr = stats::percentile(&c, p);
    let above = t.len() - t.partition_point(|&v| v <= thr);
    Ok((thr, 100.0 * above as f64 / t.len() as f64))
}

fn finite_sorted(v: &[f64]) -> Vec<f64> {
    let mut s: Vec<f64> = v.iter().copied().filter(|x| x.is_finite()).collect();
    s.sort_by(f64::total_cmp);
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The recipes of rust/tools/gen_positivity_reference.py.
    fn data() -> (Vec<f64>, Vec<f64>) {
        let control = (0..2000u64).map(|i| (i * 7919 % 1000) as f64 / 100.0).collect();
        let test = (0..1500u64).map(|i| (i * 104729 % 1000) as f64 / 100.0 + if i % 3 == 0 { 3.0 } else { 0.0 }).collect();
        (control, test)
    }

    #[test]
    fn the_three_comparisons_match_the_numpy_reference() {
        let (c, t) = data();
        let o = overton(&c, &t).unwrap();
        assert!((o.percent_positive - 10.1).abs() < 1e-9 && (o.at - 4.2).abs() < 1e-12, "{o:?}");
        let pb = probability_binning(&c, &t, 256).unwrap();
        assert_eq!(pb.bins, 128);
        assert!((pb.chi2 - 0.107830249037).abs() < 1e-11, "{pb:?}");
        assert!((pb.t - 2.982697809314).abs() < 1e-9, "{pb:?}");
        assert!((pb.percent_positive - 11.133333333333).abs() < 1e-9, "{pb:?}");
        let (thr, above) = above_control(&c, &t, 99.5).unwrap();
        assert!((thr - 9.94005).abs() < 1e-9 && (above - 10.466666666667).abs() < 1e-9, "{thr} {above}");
    }

    #[test]
    fn identical_samples_show_nothing_and_a_clear_shift_shows_everything() {
        let c: Vec<f64> = (0..5000).map(|i| (i % 1000) as f64).collect();
        let o = overton(&c, &c).unwrap();
        assert_eq!(o.percent_positive, 0.0);
        let pb = probability_binning(&c, &c, 256).unwrap();
        assert_eq!((pb.t, pb.percent_positive), (0.0, 0.0));
        let shifted: Vec<f64> = c.iter().map(|x| x + 5000.0).collect();
        assert!((overton(&c, &shifted).unwrap().percent_positive - 100.0).abs() < 1e-9);
        let pb = probability_binning(&c, &shifted, 256).unwrap();
        // every test event lands in the control's top bin, which itself holds 1/256 of the control: 99.6%
        assert!(pb.t > 4.0 && pb.percent_positive > 99.0 && pb.percent_positive < 100.0, "{pb:?}");
        assert!(probability_binning(&c[..10], &c, 256).is_err());
        assert!(overton(&[], &c).is_err());
    }
}
