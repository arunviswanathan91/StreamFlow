//! Bead quality control (plans C8 and D9): the peaks of a multi-intensity bead, the detector noise model they
//! imply (Q and B), MEF calibration, and Westgard rules on a Levey-Jennings series.
//!
//! * Noise model (Wood, Cytometry 1998;33(2):260-6, PMID 9773889): a peak of mean `S` has variance
//!   `c0 + c1 S + c2 S^2` in channel units: electronic and optical background (`c0`), photon counting (`c1 = 1/Q`,
//!   Q the photoelectrons per channel unit) and the illumination / bead CV floor (`c2 = cv^2`). Fitted by
//!   relative-error least squares with every coefficient kept at 0 or above.
//! * MEF calibration (as FlowCal does, Castillo-Hair et al., ACS Synth Biol 2016;5(7):774-80,
//!   doi:10.1021/acssynbio.5b00284): `log (MEF + own light of the bead) = a + b log MFI` over the peaks with a known
//!   MEF, the blank one too; checked against FlowCal 1.3.1 (MIT, NOTICE item 18) in the tests below.
//! * Westgard multi-rules (Westgard et al., Clin Chem 1981;27(3):493-501, PMID 7471403) on z-scores against a
//!   baseline: 1-2s warning; 1-3s, 2-2s, R-4s, 4-1s and 10x reject.

use crate::signal::{find_peaks, histogram, PeakOptions};

/// One bead peak, in channel units.
#[derive(Debug, Clone, PartialEq)]
pub struct BeadPeak {
    pub median: f64,
    /// Robust SD: half the distance between the 15.87th and 84.13th percentiles.
    pub rsd: f64,
    pub rcv: f64,
    pub n: usize,
}

fn pct(sorted: &[f64], q: f64) -> f64 {
    let h = (sorted.len() - 1) as f64 * q;
    let (lo, f) = (h.floor() as usize, h - h.floor());
    if lo + 1 < sorted.len() { sorted[lo] + f * (sorted[lo + 1] - sorted[lo]) } else { sorted[lo] }
}

/// The peaks of a bead's intensities: an asinh-scaled histogram (cofactor 100, so a blank bead near zero is a peak
/// too), smoothed, its most prominent maxima (`expected` of them when given), split at the valleys between them.
pub fn bead_peaks(values: &[f64], expected: Option<usize>) -> Result<Vec<BeadPeak>, String> {
    let t: Vec<f64> = values.iter().filter(|v| v.is_finite()).map(|v| (v / 100.0).asinh()).collect();
    if t.len() < 100 {
        return Err(format!("{} events; bead peaks need at least 100", t.len()));
    }
    let (counts, edges) = histogram(&t, 512, None);
    // Gaussian smoothing, sigma 2 bins
    let k: Vec<f64> = (-6..=6).map(|i| (-(i as f64).powi(2) / 8.0).exp()).collect();
    let sm: Vec<f64> = (0..counts.len()).map(|i| (0..k.len()).map(|j| counts.get((i + j).wrapping_sub(6)).copied().unwrap_or(0.0) * k[j]).sum()).collect();
    let top = sm.iter().cloned().fold(0.0, f64::max);
    // a zero-padded copy, so a peak in the first or last bin is still a local maximum
    let mut padded = vec![0.0];
    padded.extend_from_slice(&sm);
    padded.push(0.0);
    let p = find_peaks(&padded, &PeakOptions { height: None, prominence: Some(0.02 * top), distance: Some(4) });
    let mut cand: Vec<(usize, f64)> = p.indices.iter().map(|&i| i - 1).zip(p.prominences.iter().copied()).collect();
    cand.sort_by(|a, b| b.1.total_cmp(&a.1));
    match expected {
        Some(e) if cand.len() < e => return Err(format!("found {} peak(s), expected {e}", cand.len())),
        Some(e) => cand.truncate(e),
        None => cand.retain(|c| c.1 >= 0.05 * top),
    }
    let mut at: Vec<usize> = cand.iter().map(|c| c.0).collect();
    at.sort_unstable();
    // valley between neighbours; the outer bounds mirror the inner valley
    let valley = |a: usize, b: usize| (a..=b).min_by(|&x, &y| sm[x].total_cmp(&sm[y])).unwrap_or(a);
    let bin = |i: usize| 0.5 * (edges[i] + edges[i + 1]);
    let mut bounds = Vec::with_capacity(at.len() + 1);
    for w in at.windows(2) {
        bounds.push(bin(valley(w[0], w[1])));
    }
    let mut out = Vec::new();
    for (i, &c) in at.iter().enumerate() {
        let lo = if i > 0 { bounds[i - 1] } else if bounds.is_empty() { f64::NEG_INFINITY } else { 2.0 * bin(c) - bounds[0] };
        let hi = if i < bounds.len() { bounds[i] } else if bounds.is_empty() { f64::INFINITY } else { 2.0 * bin(c) - bounds[i - 1] };
        let mut v: Vec<f64> = values.iter().copied().filter(|x| x.is_finite()).filter(|x| { let u = (x / 100.0).asinh(); u >= lo && u < hi }).collect();
        if v.len() < 10 {
            continue;
        }
        v.sort_by(f64::total_cmp);
        let median = pct(&v, 0.5);
        let rsd = 0.5 * (pct(&v, 0.8413) - pct(&v, 0.1587));
        out.push(BeadPeak { median, rsd, rcv: if median.abs() > 0.0 { rsd / median.abs() } else { f64::NAN }, n: v.len() });
    }
    Ok(out)
}

/// The groups of a bead whose number is known (one per MEF value), dimmest first.
#[derive(Debug, Clone, PartialEq)]
pub struct BeadGroups {
    pub peaks: Vec<BeadPeak>,
    /// Away from both ends of the detector's range: a group that touches an end has lost part of its beads there,
    /// and its median is wrong.
    pub used: Vec<bool>,
}

/// FlowCal's way (Castillo-Hair et al. 2016, `clustering_gmm` and `selection_std` on one channel): a mixture of `k`
/// normal distributions on a logicle axis, started from `k` equal shares of the sorted events, so that dim groups
/// that overlap are still told apart; each event is drawn into a group by its probabilities. A group is used when
/// its mean stays 2.5 SD inside the range, less 1.5 % at each end. `range` is the detector's lowest and highest value;
/// a channel with events below its lowest (a digital instrument, whose blank lies around 0) has no lower end.
pub fn bead_groups(values: &[f64], k: usize, range: (f64, f64), seed: u64) -> Result<BeadGroups, String> {
    let mut v: Vec<f64> = values.iter().copied().filter(|x| x.is_finite()).collect();
    if k == 0 || v.len() < 20 * k {
        return Err(format!("{} events; {k} bead groups need at least {}", v.len(), 20 * k));
    }
    v.sort_by(f64::total_cmp);
    let top = range.1;
    let m = 4.5f64.max(4.5 / 262_144f64.log10() * top.log10());
    let w = if v[0] < 0.0 { ((m - (top / v[0].abs()).log10()) / 2.0).clamp(0.0, m / 2.0) } else { 0.0 };
    let axis = crate::logicle::Logicle::new(top, w, m, 0.0)?;
    let x: Vec<f64> = v.iter().map(|&u| m * axis.scale(u)).collect();
    let n = x.len();
    let share = n as f64 / k as f64;
    let mut weight = vec![1.0 / k as f64; k];
    let (mut mean, mut var) = (Vec::new(), Vec::new());
    for i in 0..k {
        let part = &x[((i as f64 + 0.25) * share) as usize..((i as f64 + 0.75) * share) as usize];
        let c = part.iter().sum::<f64>() / part.len() as f64;
        mean.push(c);
        var.push(part.iter().map(|u| (u - c).powi(2)).sum::<f64>() / (part.len() as f64 - 1.0) + 1e-3);
    }
    let mut resp = vec![0.0; n * k];
    // the events' probabilities under the present groups; gives the mean log likelihood
    let expect = |weight: &[f64], mean: &[f64], var: &[f64], resp: &mut [f64]| -> f64 {
        let part: Vec<(f64, f64)> = weight.iter().zip(var).map(|(w, s)| (w.ln() - 0.5 * (std::f64::consts::TAU * s).ln(), 0.5 / s)).collect();
        let mut all = 0.0;
        for (u, r) in x.iter().zip(resp.chunks_exact_mut(k)) {
            let mut best = f64::NEG_INFINITY;
            for i in 0..k {
                r[i] = part[i].0 - (u - mean[i]).powi(2) * part[i].1;
                best = best.max(r[i]);
            }
            let sum: f64 = r.iter_mut().map(|l| { *l = (*l - best).exp(); *l }).sum();
            r.iter_mut().for_each(|l| *l /= sum);
            all += best + sum.ln();
        }
        all / n as f64
    };
    let mut before = f64::NEG_INFINITY;
    for _ in 0..500 {
        let now = expect(&weight, &mean, &var, &mut resp);
        for i in 0..k {
            let own = || resp.iter().skip(i).step_by(k);
            let nk = own().sum::<f64>() + 10.0 * f64::EPSILON;
            mean[i] = own().zip(&x).map(|(r, u)| r * u).sum::<f64>() / nk;
            var[i] = own().zip(&x).map(|(r, u)| r * (u - mean[i]).powi(2)).sum::<f64>() / nk + 1e-6;
            weight[i] = nk / n as f64;
        }
        if (now - before).abs() < 1e-7 {
            break;
        }
        before = now;
    }
    expect(&weight, &mean, &var, &mut resp);
    let mut rng = crate::rng::Rng::new(seed);
    let mut groups: Vec<Vec<usize>> = vec![Vec::new(); k];
    for (e, r) in resp.chunks_exact(k).enumerate() {
        let mut u = rng.next_f64();
        let g = r.iter().position(|p| { u -= p; u < 0.0 }).unwrap_or(k - 1);
        groups[g].push(e);
    }
    if groups.iter().any(|g| g.len() < 10) {
        return Err(format!("the beads do not fall into {k} groups: fewer were found. Check the number of values, or gate the single beads first"));
    }
    let centre = |g: &[usize]| g.iter().map(|&e| v[e]).sum::<f64>() / g.len() as f64;
    groups.sort_by(|a, b| centre(a).total_cmp(&centre(b)));
    let (low, high) = (m * axis.scale(range.0), m * axis.scale(range.1));
    let (low, high) = (if v[0] < range.0 { f64::NEG_INFINITY } else { low + 0.015 * (high - low) }, low + 0.985 * (high - low));
    let mut out = BeadGroups { peaks: Vec::new(), used: Vec::new() };
    for g in &groups {
        let c = g.iter().map(|&e| x[e]).sum::<f64>() / g.len() as f64;
        let sd = (g.iter().map(|&e| (x[e] - c).powi(2)).sum::<f64>() / g.len() as f64).sqrt().max(0.005);
        out.used.push(c - 2.5 * sd > low && c + 2.5 * sd < high);
        let own: Vec<f64> = g.iter().map(|&e| v[e]).collect(); // sorted, as v is
        let median = pct(&own, 0.5);
        let rsd = 0.5 * (pct(&own, 0.8413) - pct(&own, 0.1587));
        out.peaks.push(BeadPeak { median, rsd, rcv: if median.abs() > 0.0 { rsd / median.abs() } else { f64::NAN }, n: own.len() });
    }
    Ok(out)
}

/// `variance = c0 + c1 S + c2 S^2` and what it means for the detector.
#[derive(Debug, Clone, PartialEq)]
pub struct NoiseModel {
    pub c0: f64,
    pub c1: f64,
    pub c2: f64,
    /// Photoelectrons per channel unit, `1/c1` (None when no photon term is measurable).
    pub q: Option<f64>,
    /// Background as an equivalent signal in channel units, `c0 Q`.
    pub b: Option<f64>,
    /// SD of the electronic and optical background alone, `sqrt(c0)`.
    pub noise_sd: f64,
    /// CV floor at high intensity, `sqrt(c2)`.
    pub cv_floor: f64,
}

/// Fit the noise model to `(mean, sd)` of three or more peaks.
pub fn noise_model(peaks: &[(f64, f64)]) -> Result<NoiseModel, String> {
    let pts: Vec<(f64, f64)> = peaks.iter().copied().filter(|(m, s)| m.is_finite() && s.is_finite() && *s > 0.0).collect();
    if pts.len() < 3 {
        return Err("the noise model needs three or more peaks".into());
    }
    // relative-error least squares: rows [1, S, S^2] / var, target 1, no term negative. With three terms every subset
    // can be tried: the best fit among those without a negative term is the constrained optimum. Columns are scaled to
    // length 1 and solved by QR (S^2 and 1 differ by many powers of ten).
    let target = vec![1.0; pts.len()];
    let mut best: Option<(f64, [f64; 3])> = None;
    for set in 1u8..8 {
        let cols: Vec<usize> = (0..3).filter(|c| set >> c & 1 == 1).collect();
        let k = cols.len();
        let col = |c: usize| -> Vec<f64> { pts.iter().map(|&(m, s)| m.powi(c as i32) / (s * s)).collect() };
        let parts: Vec<(Vec<f64>, f64)> = cols
            .iter()
            .map(|&c| {
                let v = col(c);
                let size = v.iter().map(|x| x * x).sum::<f64>().sqrt();
                (v, size)
            })
            .collect();
        if parts.iter().any(|(_, size)| !(*size > 0.0 && size.is_finite())) {
            continue;
        }
        let a: Vec<f64> = (0..pts.len()).flat_map(|i| parts.iter().map(move |(v, size)| v[i] / size)).collect();
        let Ok(sol) = crate::linalg::lstsq(&a, pts.len(), k, &target) else { continue };
        if sol.iter().any(|v| !(*v >= 0.0)) {
            continue;
        }
        let rss: f64 = (0..pts.len()).map(|i| (1.0 - (0..k).map(|c| a[i * k + c] * sol[c]).sum::<f64>()).powi(2)).sum();
        // a larger set only wins by fitting better, not by rounding
        if best.is_none_or(|(b, _)| rss < b * (1.0 - 1e-9) - 1e-24) {
            let mut c = [0.0; 3];
            for (i, &at) in cols.iter().enumerate() {
                c[at] = sol[i] / parts[i].1;
            }
            best = Some((rss, c));
        }
    }
    let (_, c) = best.ok_or("no positive noise term fits these peaks")?;
    let q = (c[1] > 0.0).then(|| 1.0 / c[1]);
    Ok(NoiseModel { c0: c[0], c1: c[1], c2: c[2], q, b: q.map(|q| c[0] * q), noise_sd: c[0].sqrt(), cv_floor: c[2].sqrt() })
}

/// `log10 (MEF + autofluorescence) = intercept + slope log10 MFI` over the peaks with a known MEF: the dimmest beads
/// shine by themselves, so their light is more than the dye the lot's sheet counts.
#[derive(Debug, Clone, PartialEq)]
pub struct MefFit {
    pub slope: f64,
    pub intercept: f64,
    /// The bead's own light, in MEF (0 with only two peaks, where it cannot be found).
    pub autofluorescence: f64,
    pub r2: f64,
    /// Per pair: how far the fitted MEF is from the known value, in % (NaN for pairs not used and for a blank bead).
    pub residual_pct: Vec<f64>,
}

impl MefFit {
    /// Cells have none of the bead's own light, so it is not taken off; values below 0 mirror those above.
    pub fn mef(&self, mfi: f64) -> f64 {
        10f64.powf(self.intercept) * mfi.signum() * mfi.abs().powf(self.slope)
    }

    /// The same as a formula for `create_formula_channel`.
    pub fn formula(&self, channel: &str) -> String {
        format!("10^({}) * [{channel}] * max(abs([{channel}]), 0.000001)^({})", self.intercept, self.slope - 1.0)
    }
}

pub fn mef_fit(mfi: &[f64], mef: &[f64]) -> Result<MefFit, String> {
    if mfi.len() != mef.len() {
        return Err(format!("{} peak(s) but {} MEF value(s)", mfi.len(), mef.len()));
    }
    let used: Vec<usize> = (0..mfi.len()).filter(|&i| mfi[i] > 0.0 && mef[i] >= 0.0 && mfi[i].is_finite() && mef[i].is_finite()).collect();
    let bright = used.iter().filter(|&&i| mef[i] > 0.0).count();
    if bright < 2 {
        return Err("MEF calibration needs two or more peaks with a known MEF above 0".into());
    }
    // a line through log10 (MEF + own) for a given light of the bead itself: (slope, intercept, squares left, total)
    let line = |rows: &[usize], own: f64| -> Option<(f64, f64, f64, f64)> {
        let x: Vec<f64> = rows.iter().map(|&i| mfi[i].log10()).collect();
        let y: Vec<f64> = rows.iter().map(|&i| (mef[i] + own).log10()).collect();
        let n = x.len() as f64;
        let (mx, my) = (x.iter().sum::<f64>() / n, y.iter().sum::<f64>() / n);
        let sxx: f64 = x.iter().map(|v| (v - mx).powi(2)).sum();
        let slope = x.iter().zip(&y).map(|(a, b)| (a - mx) * (b - my)).sum::<f64>() / sxx;
        let intercept = my - slope * mx;
        let left = x.iter().zip(&y).map(|(a, b)| (b - intercept - slope * a).powi(2)).sum();
        (sxx > 0.0 && slope.is_finite()).then(|| (slope, intercept, left, y.iter().map(|v| (v - my).powi(2)).sum()))
    };
    let flat = "the peaks used for MEF all have the same intensity";
    let known: Vec<usize> = used.iter().copied().filter(|&i| mef[i] > 0.0).collect();
    let mut own = 0.0;
    let mut rows = &known;
    if used.len() >= 3 {
        // for each amount of own light the best line is known, so only that amount is searched: a grid, then closing in
        let top = known.iter().map(|&i| mef[i]).fold(0.0, f64::max);
        let left = |l: f64| line(&used, 10f64.powf(l)).map_or(f64::INFINITY, |f| f.2);
        let (from, to) = (top.log10() - 9.0, top.log10());
        let best = (0..=900).map(|k| from + (to - from) * k as f64 / 900.0).min_by(|a, b| left(*a).total_cmp(&left(*b))).unwrap_or(from);
        let (mut a, mut b) = (best - (to - from) / 900.0, best + (to - from) / 900.0);
        for _ in 0..100 {
            let (p, q) = (a + 0.381966 * (b - a), a + 0.618034 * (b - a));
            if left(p) <= left(q) { b = q } else { a = p }
        }
        let l = 0.5 * (a + b);
        // without a blank bead the best may be no light at all
        if known.len() < used.len() || left(l) < line(&known, 0.0).ok_or(flat)?.2 {
            own = 10f64.powf(l);
            rows = &used;
        }
    }
    let (slope, intercept, ss_res, ss_tot) = line(rows, own).ok_or(flat)?;
    let fit = MefFit { slope, intercept, autofluorescence: own, r2: if ss_tot > 0.0 { 1.0 - ss_res / ss_tot } else { 1.0 }, residual_pct: Vec::new() };
    let residual_pct = (0..mfi.len()).map(|i| if known.contains(&i) { 100.0 * ((fit.mef(mfi[i]) - own) / mef[i] - 1.0) } else { f64::NAN }).collect();
    Ok(MefFit { residual_pct, ..fit })
}

/// The Westgard rules each run breaks, given its z-score against the baseline and the runs before it.
pub fn westgard(z: &[f64]) -> Vec<Vec<&'static str>> {
    (0..z.len())
        .map(|i| {
            let mut r = Vec::new();
            let zi = z[i];
            if zi.abs() > 3.0 {
                r.push("1-3s");
            } else if zi.abs() > 2.0 {
                r.push("1-2s");
            }
            if i >= 1 {
                let zp = z[i - 1];
                if (zi > 2.0 && zp > 2.0) || (zi < -2.0 && zp < -2.0) {
                    r.push("2-2s");
                }
                if (zi > 2.0 && zp < -2.0) || (zi < -2.0 && zp > 2.0) {
                    r.push("R-4s");
                }
            }
            if i >= 3 && (z[i - 3..=i].iter().all(|v| *v > 1.0) || z[i - 3..=i].iter().all(|v| *v < -1.0)) {
                r.push("4-1s");
            }
            if i >= 9 && (z[i - 9..=i].iter().all(|v| *v > 0.0) || z[i - 9..=i].iter().all(|v| *v < 0.0)) {
                r.push("10x");
            }
            r
        })
        .collect()
}

/// Whether a run's rules reject it (anything but a lone 1-2s warning).
pub fn rejects(rules: &[&str]) -> bool {
    rules.iter().any(|r| *r != "1-2s")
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
    fn bead_peaks_and_the_noise_model_come_back_from_simulated_beads() {
        // an 8-peak bead on a detector with c0 = 400 (noise SD 20), Q = 0.5 per unit (c1 = 2), CV floor 2%
        let (c0, c1, c2): (f64, f64, f64) = (400.0, 2.0, 0.0004);
        let means = [0.0, 150.0, 600.0, 2_000.0, 7_000.0, 25_000.0, 80_000.0, 200_000.0];
        let mut r = Rng::new(4);
        let mut v = Vec::new();
        for &m in &means {
            let sd = (c0 + c1 * m + c2 * m * m).sqrt();
            for _ in 0..3000 {
                v.push(m + sd * normal(&mut r));
            }
        }
        let p = bead_peaks(&v, Some(8)).unwrap();
        assert_eq!(p.len(), 8);
        for (k, (pk, &m)) in p.iter().zip(&means).enumerate() {
            let sd = (c0 + c1 * m + c2 * m * m).sqrt();
            assert!((pk.median - m).abs() < 0.1 * sd + 1.0, "peak {k}: median {} for {m}", pk.median);
            // the two dimmest peaks overlap a little, so their robust SD is looser
            assert!((pk.rsd / sd - 1.0).abs() < if k < 2 { 0.25 } else { 0.08 }, "peak {k}: rsd {} for {sd}", pk.rsd);
        }
        // the exact model from exact peaks
        let exact: Vec<(f64, f64)> = means.iter().map(|&m| (m, (c0 + c1 * m + c2 * m * m).sqrt())).collect();
        let nm = noise_model(&exact).unwrap();
        assert!((nm.c0 - c0).abs() < 1e-6 * c0 && (nm.c1 - c1).abs() < 1e-6 && (nm.c2 - c2).abs() < 1e-9, "{nm:?}");
        assert!((nm.q.unwrap() - 0.5).abs() < 1e-6 && (nm.cv_floor - 0.02).abs() < 1e-6 && (nm.b.unwrap() - 200.0).abs() < 1e-3);
        // from the measured peaks: Q and the CV floor within 25%
        let est = noise_model(&p.iter().map(|q| (q.median, q.rsd)).collect::<Vec<_>>()).unwrap();
        assert!((est.q.unwrap() / 0.5 - 1.0).abs() < 0.25 && (est.cv_floor / 0.02 - 1.0).abs() < 0.25, "{est:?}");
        // a term that would be negative is dropped, not fitted below zero
        let no_photon: Vec<(f64, f64)> = means.iter().map(|&m| (m, (c0 + c2 * m * m).sqrt())).collect();
        let n2 = noise_model(&no_photon).unwrap();
        assert!(n2.c1 >= 0.0 && n2.c0 > 0.0 && n2.c2 > 0.0);
        assert!(bead_peaks(&v, Some(12)).is_err() && noise_model(&exact[..2]).is_err());
    }

    #[test]
    fn a_blank_bead_around_zero_is_not_at_the_end_of_the_range() {
        let mut r = Rng::new(8);
        let v: Vec<f64> = [0.0f64, 300.0, 3_000.0, 262_000.0].iter().flat_map(|m| (0..1500).map(|_| m + (400.0 + 2.0 * m).sqrt() * normal(&mut r)).collect::<Vec<_>>()).collect();
        let g = bead_groups(&v, 4, (0.0, 262_144.0), 1).unwrap();
        assert_eq!(g.used, [true, true, true, false], "{:?}", g.peaks);
        // the same beads on a detector that stops at 0
        let cut: Vec<f64> = v.iter().map(|x| x.max(0.0)).collect();
        assert_eq!(bead_groups(&cut, 4, (0.0, 262_144.0), 1).unwrap().used, [false, true, true, false]);
    }

    #[test]
    fn mef_calibration_and_westgard_rules() {
        // MEF + 200 = 3 * MFI^1.1, a blank bead first
        let mef = [0.0, 700.0, 2_000.0, 15_000.0, 140_000.0];
        let mfi: Vec<f64> = mef.iter().map(|m| f64::powf((m + 200.0) / 3.0, 1.0 / 1.1)).collect();
        let f = mef_fit(&mfi, &mef).unwrap();
        assert!((f.slope - 1.1).abs() < 1e-6 && (f.intercept - 3f64.log10()).abs() < 1e-6 && (f.autofluorescence - 200.0).abs() < 1e-3 && f.r2 > 1.0 - 1e-9, "{f:?}");
        assert!(f.residual_pct[0].is_nan() && f.residual_pct[1].abs() < 1e-3 && (f.mef(2_000.0) - 3.0 * 2_000f64.powf(1.1)).abs() < 0.1);
        assert_eq!(f.mef(-50.0), -f.mef(50.0));
        // two peaks: a plain line
        let two = mef_fit(&[100.0, 1000.0], &[300.0, 3000.0]).unwrap();
        assert!((two.slope - 1.0).abs() < 1e-12 && two.autofluorescence == 0.0);
        assert!(mef_fit(&mfi, &mef[..3]).is_err());
        // Westgard: a lone 2.5 warns; 2.5 then 2.4 is 2-2s; +2.2 then -2.3 is R-4s; four above 1 is 4-1s; 3.5 is 1-3s
        let z = [0.1, 2.5, 2.4, -0.5, 2.2, -2.3, 1.2, 1.5, 1.1, 1.3, 3.5];
        let w = westgard(&z);
        assert_eq!(w[1], vec!["1-2s"]);
        assert!(!rejects(&w[1]));
        assert_eq!(w[2], vec!["1-2s", "2-2s"]);
        assert_eq!(w[5], vec!["1-2s", "R-4s"]);
        assert_eq!(w[9], vec!["4-1s"]);
        assert_eq!(w[10], vec!["1-3s", "4-1s"]);
        let drift: Vec<f64> = (0..12).map(|i| 0.3 + 0.01 * i as f64).collect();
        assert_eq!(westgard(&drift)[9], vec!["10x"], "ten on one side");
        assert!(westgard(&drift)[8].is_empty());
    }

    /// FlowCal 1.3.1 on its own example beads (`get_transform_fxn`) and on made-up ones (`fit_beads_autofluorescence`):
    /// peaks, MEF values, and its slope, intercept (natural log) and own light.
    #[test]
    fn the_calibration_is_flowcals() {
        let theirs: [(&[f64], &[f64], [f64; 3]); 4] = [
            (&[135.7727142105184, 184.34229924091105, 261.79946215854, 500.2864610575233, 1064.985635350429, 2594.5527214040153, 6915.821094890896], &[0.0, 771.0, 2106.0, 6262.0, 15183.0, 45292.0, 136258.0], [1.0814035148537695, 2.2608884896354295, 1925.35259394062]),
            (&[57.25487884358379, 71.69167874147956, 100.90350448414475, 199.88548118735105, 410.4698380436544, 1084.316958237171, 2738.4196342643613, 5523.158417307099], &[0.0, 792.0, 2079.0, 6588.0, 16471.0, 47497.0, 137049.0, 271647.0], [1.0306308582657344, 3.650262720868659, 2437.604570578431]),
            (&[786.1298583398011, 2273.1775084246424, 8117.701116755753, 20260.41609130016, 62357.94002776537, 203616.63111775907], &[700.0, 2000.0, 6200.0, 15000.0, 45000.0, 136000.0], [0.9463285320662563, 0.24877858676975226, 0.0]),
            (&[122.40174421719551, 303.79564232751284, 647.3698208156159, 1860.4102713753427, 4425.7420774076845, 13841.633663713414, 42731.03995438143], &[0.0, 700.0, 2000.0, 6200.0, 15000.0, 45000.0, 136000.0], [0.9548188305728178, 1.632626048408154, 502.9219978525364]),
        ];
        for (mfi, mef, [m, b, own]) in theirs {
            let f = mef_fit(mfi, mef).unwrap();
            let left = |m: f64, b: f64, own: f64| -> f64 { mfi.iter().zip(mef).map(|(x, y)| ((y + own).ln() - m * x.ln() - b).powi(2)).sum() };
            let (ours, his) = (left(f.slope, f.intercept * std::f64::consts::LN_10, f.autofluorescence), left(m, b, own));
            assert!(ours <= his * (1.0 + 1e-9), "not the best line: {ours} against {his}");
            assert!((f.slope / m - 1.0).abs() < 1e-3 && (f.autofluorescence - own).abs() < 0.01 * own.max(1.0), "{f:?} against {m} {b} {own}");
            for x in [50.0f64, 1000.0, 50_000.0] {
                assert!((f.mef(x) / (b.exp() * x.powf(m)) - 1.0).abs() < 5e-3, "{x}: {} against {}", f.mef(x), b.exp() * x.powf(m));
            }
        }
    }
}
