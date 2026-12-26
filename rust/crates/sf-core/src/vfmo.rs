//! A virtual FMO (plan C9): where the negative of one detector ends in a fully stained sample, predicted from the
//! spillover spreading of the other dyes instead of read from a separate FMO tube.
//!
//! The spread model follows Nguyen, Perfetto, Mahnke, Chattopadhyay & Roederer (Cytometry A 2013;83(3):306-15,
//! doi:10.1002/cyto.a.22251): after compensation, a dye of intensity `F_k` adds variance `s_kj^2 F_k` to detector
//! `j`, where `s_kj` is the spillover spreading coefficient. A cell's negative in `j` is then
//! `N(mu, sigma0^2 + sum_k s_kj^2 max(F_k, 0))`, and the virtual FMO is a percentile of the mixture of those normals
//! over the population's cells (each cell brings its own spread). `mu` and `sigma0` are read from the population's
//! least-spread cells: `mu` from their half-sample mode (Bickel & Fruhwirth 2006), refined by the mean within 2 SD,
//! and the SD from the left half (root mean square below the centre), so positives above the negative barely move
//! them.

use crate::fitting::erfc;

/// What [`virtual_fmo`] found, in the target channel's units.
#[derive(Debug, Clone, PartialEq)]
pub struct VirtualFmo {
    /// Centre of the negative.
    pub centre: f64,
    /// SD of the negative with no spreading (the detector's own noise and autofluorescence).
    pub sd0: f64,
    /// The percentile of the per-cell mixture: the virtual FMO cut.
    pub threshold: f64,
    /// The same percentile without spreading (`centre + z sd0`), for comparison.
    pub threshold_no_spread: f64,
    /// Fraction of the population at or above each cut.
    pub above: f64,
    pub above_no_spread: f64,
    /// Share of the added variance from each spilling channel (in the order given; sums to 1 when any).
    pub shares: Vec<f64>,
    /// Cells the background was read from.
    pub n_background: usize,
}

fn phi(z: f64) -> f64 {
    0.5 * erfc(-z / std::f64::consts::SQRT_2)
}

/// The half-sample mode of sorted values: keep the densest half until three values are left.
fn half_sample_mode(sorted: &[f64]) -> f64 {
    let mut x = sorted;
    while x.len() > 3 {
        let h = x.len().div_ceil(2);
        let i = (0..=x.len() - h).min_by(|&a, &b| (x[a + h - 1] - x[a]).total_cmp(&(x[b + h - 1] - x[b]))).unwrap_or(0);
        x = &x[i..i + h];
    }
    match x.len() {
        3 if x[1] - x[0] < x[2] - x[1] => 0.5 * (x[0] + x[1]),
        3 if x[1] - x[0] > x[2] - x[1] => 0.5 * (x[1] + x[2]),
        3 => x[1],
        2 => 0.5 * (x[0] + x[1]),
        _ => x[0],
    }
}

/// `target`: the population's values in the detector of interest. `spillers[k]`: the same cells' values in the
/// k-th spilling channel, with `coeffs[k]` its spreading coefficient into the target (SD per sqrt intensity).
/// `percentile` in (50, 100), e.g. 99.5.
pub fn virtual_fmo(target: &[f64], spillers: &[Vec<f64>], coeffs: &[f64], percentile: f64) -> Result<VirtualFmo, String> {
    // an event without a number in one of the channels says nothing here
    if target.iter().chain(spillers.iter().flatten()).any(|v| !v.is_finite()) && spillers.iter().all(|s| s.len() == target.len()) {
        let keep: Vec<usize> = (0..target.len()).filter(|&i| target[i].is_finite() && spillers.iter().all(|s| s[i].is_finite())).collect();
        let pick = |v: &[f64]| -> Vec<f64> { keep.iter().map(|&i| v[i]).collect() };
        return virtual_fmo(&pick(target), &spillers.iter().map(|s| pick(s)).collect::<Vec<_>>(), coeffs, percentile);
    }
    let n = target.len();
    if n < 200 {
        return Err(format!("{n} events; a virtual FMO needs at least 200"));
    }
    if spillers.len() != coeffs.len() || spillers.iter().any(|s| s.len() != n) {
        return Err("each spilling channel needs a value for every event and one coefficient".into());
    }
    if !(50.0..100.0).contains(&percentile) {
        return Err("the percentile must be above 50 and below 100".into());
    }
    // the variance each cell gets from the other dyes
    let added: Vec<f64> = (0..n).map(|i| spillers.iter().zip(coeffs).map(|(s, c)| c * c * s[i].max(0.0)).sum()).collect();
    // background from the least-spread quarter (at least 200 cells)
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| added[a].total_cmp(&added[b]));
    let m = (n / 4).max(200).min(n);
    let mut low: Vec<f64> = order[..m].iter().map(|&i| target[i]).collect();
    low.sort_by(f64::total_cmp);
    let mean_added = order[..m].iter().map(|&i| added[i]).sum::<f64>() / m as f64;
    // the centre starts at the mode and is refined by the mean within 2 SD of it (unbiased for a symmetric negative;
    // positives further up do not enter); the SD comes from the half below the centre, which positives do not reach
    let left_sd = |c: f64| -> Option<f64> {
        let left: Vec<f64> = low.iter().filter(|&&v| v < c).map(|v| (v - c).powi(2)).collect();
        (left.len() >= 50).then(|| (left.iter().sum::<f64>() / left.len() as f64).sqrt().max(1e-9))
    };
    let mut centre = half_sample_mode(&low);
    let mut sd_obs = left_sd(centre).ok_or("too few events below the negative's centre to measure its spread")?;
    for _ in 0..8 {
        let win: Vec<f64> = low.iter().copied().filter(|v| (v - centre).abs() <= 2.0 * sd_obs).collect();
        if win.len() < 50 {
            break;
        }
        centre = win.iter().sum::<f64>() / win.len() as f64;
        sd_obs = left_sd(centre).ok_or("too few events below the negative's centre to measure its spread")?;
    }
    let sd0 = (sd_obs * sd_obs - mean_added).max(0.25 * sd_obs * sd_obs).sqrt();
    // the mixture's percentile, by bisection on its CDF (at most 20000 cells, evenly strided)
    let step = n.div_ceil(20_000);
    let sds: Vec<f64> = (0..n).step_by(step).map(|i| (sd0 * sd0 + added[i]).sqrt()).collect();
    let cdf = |t: f64| sds.iter().map(|s| phi((t - centre) / s)).sum::<f64>() / sds.len() as f64;
    let p = percentile / 100.0;
    let (mut lo, mut hi) = (centre, centre + 12.0 * sds.iter().cloned().fold(0.0, f64::max));
    for _ in 0..100 {
        let mid = 0.5 * (lo + hi);
        if cdf(mid) < p { lo = mid } else { hi = mid }
    }
    let threshold = 0.5 * (lo + hi);
    let threshold_no_spread = centre + crate::distrib::norm_ppf(p) * sd0;
    let frac = |t: f64| target.iter().filter(|&&v| v >= t).count() as f64 / n as f64;
    let total: f64 = added.iter().sum();
    let shares = (0..coeffs.len()).map(|k| if total > 0.0 { spillers[k].iter().map(|v| coeffs[k] * coeffs[k] * v.max(0.0)).sum::<f64>() / total } else { 0.0 }).collect();
    Ok(VirtualFmo { centre, sd0, threshold, threshold_no_spread, above: frac(threshold), above_no_spread: frac(threshold_no_spread), shares, n_background: m })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    fn normal(r: &mut Rng) -> f64 {
        let (u, v) = (r.next_f64().max(1e-300), r.next_f64());
        (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
    }

    #[test]
    fn the_virtual_cut_holds_its_false_positive_rate_where_the_naive_one_does_not() {
        // 20000 cells; a bright dye (half the cells at ~40000) spreads into the target with s = 1.5; a dim one
        // (all cells ~2000) with s = 0.5. Target noise SD 100 around 50; 10% true positives at ~2000.
        let mut r = Rng::new(11);
        let n = 20_000;
        let (mut t, mut a, mut b, mut truth) = (vec![0.0; n], vec![0.0; n], vec![0.0; n], vec![false; n]);
        for i in 0..n {
            a[i] = if i % 2 == 0 { 40_000.0 * (1.0 + 0.2 * normal(&mut r)) } else { 30.0 * normal(&mut r) };
            b[i] = 2000.0 + 300.0 * normal(&mut r);
            let sd = (100.0f64.powi(2) + 1.5f64.powi(2) * a[i].max(0.0) + 0.5f64.powi(2) * b[i].max(0.0)).sqrt();
            truth[i] = i % 10 == 3;
            t[i] = if truth[i] { 2000.0 + 400.0 * normal(&mut r) } else { 50.0 + sd * normal(&mut r) };
        }
        let v = virtual_fmo(&t, &[a, b], &[1.5, 0.5], 99.5).unwrap();
        let fp = |cut: f64| (0..n).filter(|&i| !truth[i] && t[i] >= cut).count() as f64 / (0..n).filter(|&i| !truth[i]).count() as f64;
        assert!((v.centre - 50.0).abs() < 15.0 && (v.sd0 - 100.0).abs() < 20.0, "{v:?}");
        assert!((0.003..0.008).contains(&fp(v.threshold)), "virtual cut false positives {:.4} ({v:?})", fp(v.threshold));
        assert!(fp(v.threshold_no_spread) > 0.05, "a cut that ignores spreading calls ten times more negatives positive: {:.3}", fp(v.threshold_no_spread));
        assert!(v.shares[0] > 0.85 && (v.shares.iter().sum::<f64>() - 1.0).abs() < 1e-9, "the bright dye dominates: {:?}", v.shares);
        // most true positives stay above the cut
        let tp = (0..n).filter(|&i| truth[i] && t[i] >= v.threshold).count() as f64 / (n / 10) as f64;
        assert!(tp > 0.9, "{tp}");
        assert!(virtual_fmo(&t[..100], &[], &[], 99.5).is_err());
    }
}
