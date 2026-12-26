//! Limits of blank, detection and quantitation for a rare population (plan A11), after the scheme of CLSI EP17
//! (Armbruster & Pry 2008, "Limit of blank, limit of detection and limit of quantitation", Clin Biochem Rev 29
//! Suppl 1:S49-52), with the values measured as a population's frequency:
//!
//! * LoB: the highest frequency expected in samples without the population. Non-parametric: the 95th percentile
//!   of the blanks at rank `0.5 + 0.95 N` (interpolated); parametric: mean + 1.645 SD.
//! * LoD: the lowest frequency told apart from blank 95% of the time: `LoB + c_p SD_low`, with SD_low the SD of
//!   low-level samples and `c_p = 1.645 / (1 - 1 / (4 (N_low - 1)))`.
//! * LoQ: the lowest frequency measured with a CV at or below the target. From replicates when given (the lowest
//!   low-level mean whose CV meets it), and from counting alone: `(100 / CV)^2` events of the population (Poisson),
//!   as a frequency of the parent count. Never below the LoD.

/// What [`limits`] found, as fractions of the parent (the units of the frequencies given; the counting LoQ is
/// events / parent, so frequencies must be fractions, not percentages, when `parent_events` is given).
#[derive(Debug, Clone, PartialEq)]
pub struct Limits {
    pub lob: f64,
    /// Which LoB was used: "non-parametric" with 20 or more blanks, "parametric" below.
    pub lob_method: &'static str,
    pub lob_parametric: f64,
    pub lod: Option<f64>,
    /// From the low-level replicates, when they reach the CV target.
    pub loq_replicates: Option<f64>,
    /// From Poisson counting: the frequency `(100/cv)^2` events make in `parent_events`.
    pub loq_counting: Option<f64>,
    pub loq: Option<f64>,
    pub sd_low: Option<f64>,
}

fn mean_sd(v: &[f64]) -> (f64, f64) {
    let n = v.len() as f64;
    let m = v.iter().sum::<f64>() / n;
    let var = if v.len() > 1 { v.iter().map(|x| (x - m).powi(2)).sum::<f64>() / (n - 1.0) } else { 0.0 };
    (m, var.sqrt())
}

/// The value at 1-based rank `r` (fractional ranks interpolate) of sorted `v`.
fn at_rank(v: &[f64], r: f64) -> f64 {
    let r = r.clamp(1.0, v.len() as f64);
    let lo = r.floor() as usize;
    let f = r - lo as f64;
    if lo >= v.len() { v[v.len() - 1] } else { v[lo - 1] + f * (v[lo.min(v.len() - 1)] - v[lo - 1]) }
}

/// LoB, LoD and LoQ from `blanks` (frequencies in samples without the population), `low` (groups of replicate
/// frequencies of low-level samples; may be empty), `cv_target` (%) and the typical `parent_events`.
pub fn limits(blanks: &[f64], low: &[Vec<f64>], cv_target: f64, parent_events: Option<f64>) -> Result<Limits, String> {
    if blanks.len() < 2 {
        return Err("at least two blank samples are needed for a limit of blank".into());
    }
    if blanks.iter().chain(low.iter().flatten()).any(|v| !v.is_finite() || *v < 0.0) {
        return Err("frequencies must be finite and not negative".into());
    }
    if cv_target.is_nan() || cv_target <= 0.0 {
        return Err("the CV target must be positive".into());
    }
    let mut b = blanks.to_vec();
    b.sort_by(f64::total_cmp);
    let (bm, bsd) = mean_sd(&b);
    let lob_p = bm + 1.645 * bsd;
    let lob_np = at_rank(&b, 0.5 + 0.95 * b.len() as f64);
    let (lob, lob_method) = if b.len() >= 20 { (lob_np, "non-parametric") } else { (lob_p, "parametric") };
    // pooled SD over the low-level groups (each needs 2+ replicates)
    let groups: Vec<&Vec<f64>> = low.iter().filter(|g| g.len() >= 2).collect();
    let (sd_low, lod) = if groups.is_empty() {
        (None, None)
    } else {
        let (ss, dfree) = groups.iter().fold((0.0, 0usize), |(s, d), g| {
            let (m, _) = mean_sd(g);
            (s + g.iter().map(|x| (x - m).powi(2)).sum::<f64>(), d + g.len() - 1)
        });
        let n_low: usize = groups.iter().map(|g| g.len()).sum();
        let sd = (ss / dfree as f64).sqrt();
        let cp = 1.645 / (1.0 - 1.0 / (4.0 * (n_low as f64 - groups.len() as f64)));
        (Some(sd), Some(lob + cp * sd))
    };
    let loq_rep = groups.iter().filter_map(|g| {
        let (m, s) = mean_sd(g);
        (m > 0.0 && 100.0 * s / m <= cv_target).then_some(m)
    }).fold(None, |a: Option<f64>, m| Some(a.map_or(m, |a| a.min(m))));
    let loq_count = parent_events.filter(|&p| p > 0.0 && p.is_finite()).map(|p| (100.0 / cv_target).powi(2) / p);
    // a quantitation limit is never below detection
    let floor = lod.unwrap_or(lob);
    let loq = match (loq_rep, loq_count) {
        (Some(a), Some(b)) => Some(a.max(b).max(floor)),
        (Some(a), None) => Some(a.max(floor)),
        (None, Some(b)) => Some(b.max(floor)),
        (None, None) => None,
    };
    Ok(Limits { lob, lob_method, lob_parametric: lob_p, lod, loq_replicates: loq_rep, loq_counting: loq_count, loq, sd_low })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_follow_the_ep17_formulas() {
        // 5 blanks: mean 0.002, SD 0.001 -> parametric LoB 0.002 + 1.645 * 0.001 (fewer than 20 blanks)
        let blanks = [0.001, 0.002, 0.003, 0.001, 0.003];
        let low = vec![vec![0.010, 0.012, 0.008, 0.011, 0.009], vec![0.050, 0.052, 0.048, 0.051, 0.049]];
        let l = limits(&blanks, &low, 20.0, Some(1_000_000.0)).unwrap();
        assert_eq!(l.lob_method, "parametric");
        assert!((l.lob - (0.002 + 1.645 * 0.001)).abs() < 1e-12, "{l:?}");
        // pooled SD of the two groups: both have SD sqrt(2.5e-6) = 0.0015811
        let sd = (2.5e-6f64).sqrt();
        assert!((l.sd_low.unwrap() - sd).abs() < 1e-12);
        let cp = 1.645 / (1.0 - 1.0 / (4.0 * 8.0));
        assert!((l.lod.unwrap() - (l.lob + cp * sd)).abs() < 1e-12);
        // CV of the 0.010 group is 15.8% (meets 20%), so LoQ from replicates is 0.010; counting: 25 events of 1e6
        assert!((l.loq_replicates.unwrap() - 0.010).abs() < 1e-12);
        assert!((l.loq_counting.unwrap() - 25.0 / 1e6).abs() < 1e-15);
        assert!((l.loq.unwrap() - 0.010).abs() < 1e-12);
        // 20+ blanks: the non-parametric 95th percentile at rank 0.5 + 0.95 N
        let many: Vec<f64> = (1..=20).map(|i| i as f64).collect();
        let l = limits(&many, &[], 20.0, None).unwrap();
        assert_eq!((l.lob_method, l.lob), ("non-parametric", 19.5));
        assert!(l.lod.is_none() && l.loq.is_none());
        assert!(limits(&[1.0], &[], 20.0, None).is_err());
    }
}
