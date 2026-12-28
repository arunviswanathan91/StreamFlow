//! Cell cycle, proliferation (dye dilution) and apoptosis (Annexin V / PI) analyses.
//!
//! Ports of the engine's `run_cell_cycle`, `run_proliferation` and `run_apoptosis`: the same histogram
//! binning, seed detection, parameter bounds, trims and thresholds, so results agree with the Python engine
//! on the same data (checked in `tests/analysis_reference.rs`).
//!
//! * Cell cycle: Watson pragmatic (G2 sigma = 2 x G1 sigma) or Dean-Jett-Fox (free G2 sigma); G0/G1 and G2/M
//!   are Gaussians at `mu` and `2 mu`, S phase is a rectangle broadened by the G1 sigma (error functions).
//! * Proliferation: equal-sigma Gaussians one halving (`log10 2`) apart; generation sizes are corrected for
//!   the precursors that produced them (`P_g = N_g / 2^g`) before the Division and Proliferation Indices.
//! * Apoptosis: thresholds at the density valley of each axis' histogram (Savitzky-Golay smoothed), then
//!   quadrant counts.

use crate::fitting::{curve_fit_bounded, erf};
use crate::signal::{convolve_same, find_peaks, histogram, savgol_filter, PeakOptions};
use crate::stats;

fn gauss(x: f64, amp: f64, mu: f64, sig: f64) -> f64 {
    amp * (-0.5 * ((x - mu) / sig).powi(2)).exp()
}

fn sbox(x: f64, amp: f64, m1: f64, m2: f64, sig: f64) -> f64 {
    0.5 * amp * (erf((m2 - x) / (sig * std::f64::consts::SQRT_2)) - erf((m1 - x) / (sig * std::f64::consts::SQRT_2)))
}

/// Python's `round` (half to even) for non-negative values.
fn round_half_even(v: f64) -> f64 {
    let r = v.round();
    if (v - v.trunc() - 0.5).abs() < 1e-12 && r % 2.0 != 0.0 {
        r - 1.0
    } else {
        r
    }
}

/// Make every lower bound strictly less than its upper bound and clamp the seed into range.
fn sanitize(lb: &mut [f64], ub: &mut [f64], p0: &mut [f64]) {
    for k in 0..lb.len() {
        if !(ub[k] > lb[k]) {
            ub[k] = lb[k] + (lb[k].abs() * 1e-3).max(1e-6);
        }
        p0[k] = p0[k].clamp(lb[k], ub[k]);
    }
}

// ---- cell cycle -------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CycleModel {
    Watson,
    DeanJettFox,
}

/// The shape of the S-phase component between the G0/G1 and G2/M means, broadened by the G0/G1 sigma.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SShape {
    /// A flat plateau (the pragmatic models).
    #[default]
    Flat,
    /// A second-degree polynomial (Dean, Jett & Fox 1974), written in Bernstein form with non-negative
    /// coefficients so it never dips below zero.
    Quadratic,
}

/// Optional parts of the cell-cycle model (plan D6). The default is the model as it was: G2/M at exactly twice
/// G0/G1, unweighted least squares, a flat S phase and no debris.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CycleOptions {
    pub bins: Option<usize>,
    /// Fit the G2/G1 ratio of means within 1.6-2.4 instead of fixing it at 2 (dye binding and instrument
    /// linearity make it 1.9-2.1 in practice).
    pub free_ratio: bool,
    /// Weight each histogram bin by its Poisson error (1 / sqrt(count)), so tall peaks do not drown the S phase.
    pub poisson_weights: bool,
    pub s_shape: SShape,
    /// Fit an exponential debris component that falls away from zero; it is left out of the phase percentages.
    pub debris: bool,
    /// Seed the G0/G1 peak mean from a user-placed anchor.
    pub mu_g1_hint: Option<f64>,
    /// Seed it from the G2/M anchor (`mu = hint / 2`).
    pub mu_g2_hint: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct CycleResult {
    pub g1_pct: f64,
    pub s_pct: f64,
    pub g2_pct: f64,
    pub cv_g1: f64,
    pub cv_g2: f64,
    pub mu_g1: f64,
    pub mu_g2: f64,
    pub r2: f64,
    pub rmse: f64,
    /// G2/M mean over G0/G1 mean (2 unless `free_ratio`).
    pub ratio: f64,
    /// Debris as a percentage of all fitted events, when the model has it.
    pub debris_pct: Option<f64>,
    pub n: usize,
    /// `[lo, g1_hi, g2_lo, hi]` phase boundaries in data units.
    pub boundaries: [f64; 4],
    pub x: Vec<f64>,
    pub hist: Vec<f64>,
    pub g1: Vec<f64>,
    pub s: Vec<f64>,
    pub g2: Vec<f64>,
    /// The debris component (zeros when the model has none).
    pub debris: Vec<f64>,
    pub total: Vec<f64>,
}

/// Standard normal density and distribution.
fn phi(u: f64) -> f64 {
    (-0.5 * u * u).exp() / (2.0 * std::f64::consts::PI).sqrt()
}
fn big_phi(u: f64) -> f64 {
    0.5 * (1.0 + erf(u / std::f64::consts::SQRT_2))
}

/// A quadratic S phase `B(t)` (Bernstein coefficients `h0, hc, h1` over `m1..m2`) broadened by a normal of `sig`:
/// `integral over m1..m2 of B(t) N(x; t, sig) dt`, in closed form from the truncated-normal moments. With
/// `h0 = hc = h1 = h` it is exactly [`sbox`] with height `h`.
fn s_quadratic(x: f64, h0: f64, hc: f64, h1: f64, m1: f64, m2: f64, sig: f64) -> f64 {
    let len = m2 - m1;
    let (a, b) = ((m1 - x) / sig, (m2 - x) / sig);
    let (i0, pa, pb) = (big_phi(b) - big_phi(a), phi(a), phi(b));
    let i1 = pa - pb;
    let i2 = i0 + a * pa - b * pb;
    // B(s) with s = (x - m1)/len + (sig/len) u, expanded in u
    let s0 = (x - m1) / len;
    let k = sig / len;
    let c2 = h0 - 2.0 * hc + h1;
    let bern = h0 + s0 * (2.0 * (hc - h0)) + s0 * s0 * c2;
    let slope = 2.0 * (hc - h0) + 2.0 * s0 * c2;
    bern * i0 + k * slope * i1 + k * k * c2 * i2
}

pub fn cell_cycle(values: &[f64], model: CycleModel, opt: &CycleOptions) -> Result<CycleResult, String> {
    let mut vals: Vec<f64> = values.iter().copied().filter(|v| v.is_finite() && *v > 0.0).collect(); // DNA stains are linear and positive
    if vals.len() < 100 {
        return Err("Too few events with positive DNA signal for cell-cycle fitting.".into());
    }
    let hi = stats::percentile(&vals, 99.5); // trim the doublet / debris tail
    vals.retain(|&v| v <= hi);
    if !(stats::max(&vals) > stats::min(&vals)) {
        return Err("The DNA signal is constant, so there is no histogram to fit.".into());
    }
    let nbins = opt.bins.unwrap_or(256);
    if nbins < 8 {
        return Err(format!("{nbins} histogram bins are too few to fit; use 64 or more"));
    }
    let (y, edges) = histogram(&vals, nbins, None);
    let x: Vec<f64> = (0..nbins).map(|i| 0.5 * (edges[i] + edges[i + 1])).collect();
    let dx = x[1] - x[0];
    let ys = convolve_same(&y, &[0.2; 5]);
    let ymax = ys.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    let pk = find_peaks(&ys, &PeakOptions { prominence: Some(ymax * 0.05), distance: Some((nbins / 40).max(1)), height: None });
    if pk.indices.is_empty() {
        return Err("No clear peak found in the DNA histogram.".into());
    }
    let mut best = 0;
    for (i, &p) in pk.prominences.iter().enumerate() {
        if p > pk.prominences[best] {
            best = i; // first maximum, like numpy.argmax
        }
    }
    let mut g1_idx = pk.indices[best];
    // The tallest peak is G0/G1 in a cycling population, but in a G2/M-arrested one it is G2/M, and taking it
    // for G1 reported such samples as 100 % G0/G1. If there is a peak at half its DNA content and none at
    // twice, the tallest peak is G2/M and the one at half is G1. (The Python engine had only the first rule.)
    if opt.mu_g1_hint.is_none() && opt.mu_g2_hint.is_none() {
        let near = |target: f64| pk.indices.iter().copied().filter(|&p| p != g1_idx && (x[p] / target - 1.0).abs() < 0.1).min_by(|&a, &b| (x[a] - target).abs().total_cmp(&(x[b] - target).abs()));
        match (near(x[g1_idx] / 2.0), near(x[g1_idx] * 2.0)) {
            (Some(half), None) => g1_idx = half,
            // A peak at half and one at twice: an arrested sample whose G2/M cells pair up (or are 8N) looks like
            // this, and so does a cycling one with a sub-G1 peak. Both are fitted, and the half is G1 only where that
            // explains the histogram clearly better.
            (Some(half), Some(_)) => {
                let at = |v: f64| cell_cycle(values, model, &CycleOptions { mu_g1_hint: Some(v), ..opt.clone() });
                if let (Ok(low), Ok(high)) = (at(x[half]), at(x[g1_idx])) {
                    if low.r2 > high.r2 + 0.05 {
                        return Ok(low);
                    }
                }
            }
            _ => {}
        }
    }
    let mut mu1_seed = x[g1_idx];
    if let Some(h) = opt.mu_g1_hint {
        mu1_seed = h;
    } else if let Some(h) = opt.mu_g2_hint {
        mu1_seed = h / 2.0;
    }
    let mut g2_idx = None;
    if pk.indices.len() > 1 {
        let mut cand = pk.indices[0];
        for &p in &pk.indices {
            if (x[p] - 2.0 * mu1_seed).abs() < (x[cand] - 2.0 * mu1_seed).abs() {
                cand = p;
            }
        }
        if x[cand] >= mu1_seed * 1.4 {
            g2_idx = Some(cand);
        }
    }
    let a1_seed = y[g1_idx];
    let a2_seed = g2_idx.map_or(a1_seed * 0.15, |i| y[i]);
    let s1_seed = (mu1_seed * 0.05).max(dx);
    let as_seed = (a1_seed * 0.05).max(1.0);
    let hint = opt.mu_g1_hint.is_some() || opt.mu_g2_hint.is_some();
    let (lo_frac, hi_frac) = if hint { (0.90, 1.10) } else { (0.6, 1.4) };

    let watson = model == CycleModel::Watson;
    // the parameter vector: a1, mu1, sig1, a2, [sig2], S (1 or 3), [ratio], [debris amplitude, rate]
    let i_sig2 = (!watson).then_some(4);
    let i_s = if watson { 4 } else { 5 };
    let n_s = if opt.s_shape == SShape::Quadratic { 3 } else { 1 };
    let i_r = opt.free_ratio.then_some(i_s + n_s);
    let i_d = opt.debris.then_some(i_s + n_s + usize::from(opt.free_ratio));
    let (mut p0, mut lb, mut ub): (Vec<f64>, Vec<f64>, Vec<f64>) = (vec![a1_seed, mu1_seed, s1_seed, a2_seed], vec![0.0, mu1_seed * lo_frac, dx, 0.0], vec![a1_seed * 3.0, mu1_seed * hi_frac, mu1_seed * 0.2, a1_seed * 3.0]);
    if !watson {
        p0.push(s1_seed * 1.2);
        lb.push(dx);
        ub.push(mu1_seed * 0.3);
    }
    for _ in 0..n_s {
        p0.push(as_seed);
        lb.push(0.0);
        ub.push(a1_seed);
    }
    if opt.free_ratio {
        p0.push(2.0);
        lb.push(1.6);
        ub.push(2.4);
    }
    if opt.debris {
        // seeded from the lowest bins, falling by e over half the G0/G1 mean
        let low = y.iter().take((nbins / 20).max(1)).cloned().fold(0.0, f64::max);
        p0.push(low.max(1.0));
        lb.push(0.0);
        ub.push(ymax.max(1.0) * 10.0);
        p0.push(2.0 / mu1_seed);
        lb.push(0.1 / mu1_seed);
        ub.push(50.0 / mu1_seed);
    }
    sanitize(&mut lb, &mut ub, &mut p0);
    let quad = opt.s_shape == SShape::Quadratic;
    let parts = move |p: &[f64], xx: f64| -> (f64, f64, f64, f64) {
        let (a1, mu1, sig1, a2) = (p[0], p[1], p[2], p[3]);
        let sig2 = i_sig2.map_or(2.0 * sig1, |i| p[i]);
        let mu2 = i_r.map_or(2.0, |i| p[i]) * mu1;
        let sph = if quad { s_quadratic(xx, p[i_s], p[i_s + 1], p[i_s + 2], mu1, mu2, sig1) } else { sbox(xx, p[i_s], mu1, mu2, sig1) };
        let deb = i_d.map_or(0.0, |i| p[i] * (-p[i + 1] * xx).exp());
        (gauss(xx, a1, mu1, sig1), sph, gauss(xx, a2, mu2, sig2), deb)
    };
    // Poisson weights: fit y / sd against model / sd, sd = sqrt(max(count, 1))
    let sd: Vec<f64> = if opt.poisson_weights { y.iter().map(|&c| c.max(1.0).sqrt()).collect() } else { vec![1.0; nbins] };
    let yw: Vec<f64> = y.iter().zip(&sd).map(|(a, s)| a / s).collect();
    let idx: Vec<f64> = (0..nbins).map(|i| i as f64).collect();
    let (xc, sdc) = (x.clone(), sd.clone());
    let f = move |p: &[f64], is: &[f64], out: &mut [f64]| {
        for (o, &fi) in out.iter_mut().zip(is) {
            let i = fi as usize;
            let (g1, sp, g2, d) = parts(p, xc[i]);
            *o = (g1 + sp + g2 + d) / sdc[i];
        }
    };
    let fit = curve_fit_bounded(&f, &idx, &yw, &p0, &lb, &ub, 400).map_err(|e| format!("Cell-cycle fit did not converge: {e}"))?;
    let p = &fit.params;
    let (mu1, sig1) = (p[1], p[2]);
    let sig2 = i_sig2.map_or(2.0 * sig1, |i| p[i]);
    let ratio = i_r.map_or(2.0, |i| p[i]);
    let mu2 = ratio * mu1;
    let comps: Vec<(f64, f64, f64, f64)> = x.iter().map(|&v| parts(p, v)).collect();
    let g1: Vec<f64> = comps.iter().map(|c| c.0).collect();
    let s: Vec<f64> = comps.iter().map(|c| c.1).collect();
    let g2: Vec<f64> = comps.iter().map(|c| c.2).collect();
    let debris: Vec<f64> = comps.iter().map(|c| c.3).collect();
    let total: Vec<f64> = comps.iter().map(|c| c.0 + c.1 + c.2 + c.3).collect();
    let (ag1, ag2, as_, ad) = (g1.iter().sum::<f64>() * dx, g2.iter().sum::<f64>() * dx, s.iter().sum::<f64>() * dx, debris.iter().sum::<f64>() * dx);
    let tot = ag1 + ag2 + as_;
    if !(tot > 0.0) {
        return Err("Cell-cycle fit produced no area — check the channel selection.".into());
    }
    let ymean = stats::mean(&y);
    let ss_res: f64 = y.iter().zip(&total).map(|(a, b)| (a - b) * (a - b)).sum();
    let ss_tot: f64 = y.iter().map(|a| (a - ymean) * (a - ymean)).sum();
    let r2 = if ss_tot > 0.0 { 1.0 - ss_res / ss_tot } else { 0.0 };
    let rmse = (ss_res / nbins as f64).sqrt();
    let (vmin, vmax) = (stats::min(&vals), stats::max(&vals));
    let mut g1_hi = mu1 + 1.5 * sig1;
    let mut g2_lo = mu2 - 1.5 * sig2;
    if !(g1_hi < g2_lo) {
        let mid = 0.5 * (mu1 + mu2);
        g1_hi = mid - 1e-6;
        g2_lo = mid + 1e-6;
    }
    let g1_hi = g1_hi.clamp(vmin, vmax);
    let g2_lo = g2_lo.clamp(vmin, vmax);
    Ok(CycleResult {
        g1_pct: 100.0 * ag1 / tot,
        s_pct: 100.0 * as_ / tot,
        g2_pct: 100.0 * ag2 / tot,
        cv_g1: 100.0 * sig1 / mu1,
        cv_g2: 100.0 * sig2 / mu2,
        mu_g1: mu1,
        mu_g2: mu2,
        r2,
        rmse,
        ratio,
        debris_pct: opt.debris.then(|| 100.0 * ad / (tot + ad)),
        n: vals.len(),
        boundaries: [vmin, g1_hi, g2_lo, vmax],
        x,
        hist: y,
        g1,
        s,
        g2,
        debris,
        total,
    })
}

// ---- proliferation ------------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct Generation {
    pub number: usize,
    pub count: f64,
    pub pct: f64,
}

#[derive(Debug, Clone)]
pub struct ProliferationResult {
    pub pi: f64,
    pub di: f64,
    pub pct_divided: f64,
    /// Expansion index: cells now per precursor, the fold-expansion of the whole culture (Roederer 2011).
    pub ei: f64,
    /// Replication index: cells now per precursor that divided, the fold-expansion of the responders.
    pub ri: f64,
    pub generations: Vec<Generation>,
    pub n: usize,
    pub x: Vec<f64>,
    pub hist: Vec<f64>,
    /// Fitted curve of each reported generation.
    pub curves: Vec<Vec<f64>>,
    pub total: Vec<f64>,
}

pub fn proliferation(values: &[f64], max_generations: usize, bins: Option<usize>) -> Result<ProliferationResult, String> {
    let mut vals: Vec<f64> = values.iter().copied().filter(|v| v.is_finite() && *v > 0.0).collect(); // log space needs positives
    if vals.len() < 100 {
        return Err("Too few positive events for proliferation fitting.".into());
    }
    let (lo, hi) = (stats::percentile(&vals, 0.5), stats::percentile(&vals, 99.7));
    vals.retain(|&v| v >= lo && v <= hi);
    let xv: Vec<f64> = vals.iter().map(|v| v.log10()).collect(); // generations are evenly spaced in log10
    let nbins = bins.unwrap_or(256);
    if nbins < 8 {
        return Err(format!("{nbins} histogram bins are too few to fit; use 64 or more"));
    }
    let (y, edges) = histogram(&xv, nbins, None);
    let x: Vec<f64> = (0..nbins).map(|i| 0.5 * (edges[i] + edges[i + 1])).collect();
    let dx = x[1] - x[0];
    let log2 = 2f64.log10(); // one division = -log10(2) in log10 space
    let ys = convolve_same(&y, &[0.2; 5]);
    let ymax = ys.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    let pk = find_peaks(&ys, &PeakOptions { prominence: Some(ymax * 0.03), distance: Some(((log2 / dx * 0.5) as usize).max(1)), height: None });
    if pk.indices.is_empty() {
        return Err("No peaks found in the histogram.".into());
    }
    let mu0_seed = pk.indices.iter().map(|&i| x[i]).fold(f64::NEG_INFINITY, f64::max); // gen 0 = brightest peak
    let sig_seed = (log2 * 0.18).max(dx);
    // cap generations to those whose centre stays inside the data (a dimmer one would overfit the edge tail)
    let max_feasible = ((mu0_seed - x[0]) / log2) as i64 + 1;
    let n_peaks = (max_generations as i64).min(max_feasible).max(2) as usize;
    let ymax_raw = y.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    let amp_seed: Vec<f64> = (0..n_peaks)
        .map(|g| {
            let c = mu0_seed - g as f64 * log2;
            let j = round_half_even((c - x[0]) / dx).clamp(0.0, (nbins - 1) as f64) as usize;
            y[j].max(1.0)
        })
        .collect();
    let mut p0 = vec![mu0_seed, log2, sig_seed];
    p0.extend(&amp_seed);
    let mut lb = vec![mu0_seed - log2, log2 * 0.7, dx];
    lb.extend(vec![0.0; n_peaks]);
    let mut ub = vec![mu0_seed + log2, log2 * 1.3, log2 * 0.6];
    ub.extend(vec![ymax_raw * 1.5; n_peaks]);
    sanitize(&mut lb, &mut ub, &mut p0);
    let model = |p: &[f64], xs: &[f64], out: &mut [f64]| {
        for (o, &xx) in out.iter_mut().zip(xs) {
            *o = (0..p.len() - 3).map(|g| gauss(xx, p[3 + g], p[0] - g as f64 * p[1], p[2])).sum();
        }
    };
    let fit = curve_fit_bounded(&model, &x, &y, &p0, &lb, &ub, 800).map_err(|e| format!("Proliferation fit did not converge: {e}"))?;
    let (mu0, delta, sig) = (fit.params[0], fit.params[1], fit.params[2]);
    let amps = &fit.params[3..];
    let areas: Vec<f64> = amps.iter().map(|a| a * sig * (2.0 * std::f64::consts::PI).sqrt()).collect();
    let thr = areas.iter().cloned().fold(f64::NEG_INFINITY, f64::max) * 0.02;
    // Every generation up to the LAST one that holds cells counts, including an empty one in between: the
    // peak positions are fixed by the halving of the dye, so a gap is a depleted generation, not the end of
    // the series. (Stopping at the first gap, as the Python engine did, reported non-responders plus strongly
    // divided responders as 0 % divided.)
    let Some(last) = (0..n_peaks).rev().find(|&g| areas[g] >= thr) else {
        return Err("No generation peaks above threshold.".into());
    };
    let gens: Vec<usize> = (0..=last).collect();
    let p_of = |g: usize| areas[g] / 2f64.powi(g as i32); // precursor cohort
    let sum_p: f64 = gens.iter().map(|&g| p_of(g)).sum();
    let sum_p_div: f64 = gens.iter().filter(|&&g| g >= 1).map(|&g| p_of(g)).sum();
    let di = if sum_p > 0.0 { gens.iter().map(|&g| g as f64 * p_of(g)).sum::<f64>() / sum_p } else { 0.0 };
    let pi = if sum_p_div > 0.0 { gens.iter().filter(|&&g| g >= 1).map(|&g| g as f64 * p_of(g)).sum::<f64>() / sum_p_div } else { 0.0 };
    let pct_divided = if sum_p > 0.0 { 100.0 * sum_p_div / sum_p } else { 0.0 };
    let total_cells: f64 = gens.iter().map(|&g| areas[g]).sum();
    let divided_cells: f64 = gens.iter().filter(|&&g| g >= 1).map(|&g| areas[g]).sum();
    let ei = if sum_p > 0.0 { total_cells / sum_p } else { 1.0 };
    let ri = if sum_p_div > 0.0 { divided_cells / sum_p_div } else { 0.0 };
    let generations = gens.iter().map(|&g| Generation { number: g, count: (areas[g] / dx).round(), pct: 100.0 * areas[g] / total_cells }).collect();
    let mut total = vec![0.0; nbins];
    let curves: Vec<Vec<f64>> = gens
        .iter()
        .map(|&g| {
            let c: Vec<f64> = x.iter().map(|&xx| gauss(xx, amps[g], mu0 - g as f64 * delta, sig)).collect();
            for (t, v) in total.iter_mut().zip(&c) {
                *t += v;
            }
            c
        })
        .collect();
    Ok(ProliferationResult { pi, di, pct_divided, ei, ri, generations, n: vals.len(), x, hist: y, curves, total })
}

// ---- apoptosis ------------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Quadrants {
    pub live: f64,
    pub early: f64,
    pub late: f64,
    pub necrotic: f64,
}

/// Where a positivity threshold came from, strongest first. Real files show that NO automatic rule separates
/// positive from negative reliably without a control (an unstained tube was split at 92 % "positive" by the
/// valley rule; a real 7 % population gave only a shallow dip), so everything but `Control` is a guess the
/// reader must be told about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThresholdBasis {
    /// A percentile of a negative control (unstained or untreated tube) on the same axis.
    Control,
    /// The same percentile of the control's NEGATIVE events only: the control itself held a clearly separate positive
    /// population (dying cells in an untreated tube), which would otherwise push the threshold into the positives.
    ControlNegatives,
    /// Automatic: a clear dip (to half the lower peak or less) between two populations of this sample.
    Valley,
    /// Automatic: two bumps were found but the curve barely dips between them. Often one population.
    WeakValley,
    /// Automatic: one population only; the threshold is this sample's 95th percentile, so about 5 % of its
    /// events are "positive" by construction.
    Percentile,
    /// Placed by hand (a line dragged on the plot).
    Manual,
}

impl ThresholdBasis {
    pub fn label(self) -> &'static str {
        match self {
            ThresholdBasis::Control => "negative control",
            ThresholdBasis::ControlNegatives => "negative events of the control (it holds positive cells too)",
            ThresholdBasis::Valley => "automatic: valley between two populations",
            ThresholdBasis::WeakValley => "automatic: weak valley (the populations overlap, or there is only one)",
            ThresholdBasis::Percentile => "automatic: 95th percentile (one population)",
            ThresholdBasis::Manual => "set by hand",
        }
    }
    /// Not taken from a control and not a clear valley: the percentages need checking before use.
    pub fn is_doubtful(self) -> bool {
        matches!(self, ThresholdBasis::WeakValley | ThresholdBasis::Percentile)
    }
}

#[derive(Debug, Clone)]
pub struct ApoptosisResult {
    pub quadrants: Quadrants,
    pub counts: [usize; 4],
    pub annexin_threshold: f64,
    pub pi_threshold: f64,
    pub annexin_basis: ThresholdBasis,
    pub pi_basis: ThresholdBasis,
    pub n: usize,
}

/// Valley between the first two populations of a 1-D distribution (in the space the values are given in);
/// falls back to the 95th percentile when fewer than two are found. The engine's rule, kept as the automatic
/// guess; [`valley_with_basis`] also says how far to trust it.
pub fn valley_threshold(vals: &[f64], bins: usize) -> f64 {
    valley_with_basis(vals, bins).0
}

/// [`valley_threshold`] and what it rests on.
pub fn valley_with_basis(vals: &[f64], bins: usize) -> (f64, ThresholdBasis) {
    let finite: Vec<f64> = vals.iter().copied().filter(|v| v.is_finite()).collect();
    let (lo, hi) = (stats::percentile(&finite, 0.5), stats::percentile(&finite, 99.5));
    let (counts, edges) = histogram(&finite, bins, Some((lo, hi)));
    let mids: Vec<f64> = (0..bins).map(|i| (edges[i] + edges[i + 1]) / 2.0).collect();
    let win = ((bins / 10) * 2 + 1).max(5);
    let smooth: Vec<f64> = match savgol_filter(&counts, win, 2) {
        Ok(s) => s.into_iter().map(|v| v.max(0.0)).collect(),
        Err(_) => return (stats::percentile(&finite, 95.0), ThresholdBasis::Percentile),
    };
    let smax = smooth.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    // A population sitting at the very edge of the histogram (compensated negatives piled at the bottom of
    // the range) is not an interior maximum, so a peak finder alone misses it. One empty bin on each side makes
    // the edges ordinary places for a peak; an edge counts only when it is a real pile, at least half as tall as
    // the tallest population (the histogram is cut at the 0.5th and 99.5th percentile, and the smoothed curve
    // can turn up slightly at a cut tail).
    let mut padded = Vec::with_capacity(bins + 2);
    padded.push(0.0);
    padded.extend_from_slice(&smooth);
    padded.push(0.0);
    let found = find_peaks(&padded, &PeakOptions { height: Some(smax * 0.05), distance: Some(bins / 8), prominence: None });
    let indices: Vec<usize> = found.indices.iter().map(|i| i - 1).filter(|&i| (i > 0 && i + 1 < bins) || smooth[i] >= 0.5 * smax).collect();
    if indices.len() >= 2 {
        let (p1, p2) = (indices[0], indices[1]);
        let mut v = p1;
        for i in p1..=p2 {
            if smooth[i] < smooth[v] {
                v = i; // first minimum, like numpy.argmin
            }
        }
        let clear = smooth[v] <= 0.5 * smooth[p1].min(smooth[p2]);
        return (mids[v], if clear { ThresholdBasis::Valley } else { ThresholdBasis::WeakValley });
    }
    (stats::percentile(&finite, 95.0), ThresholdBasis::Percentile)
}

/// A positivity threshold from a negative control: the given percentile (e.g. 99) of the control's values on
/// that axis, in raw units. By construction `100 - percentile` percent of the CONTROL lies above it.
pub fn control_threshold(control: &[f64], percentile: f64) -> Result<f64, String> {
    let finite: Vec<f64> = control.iter().copied().filter(|v| v.is_finite()).collect();
    if finite.len() < 100 {
        return Err(format!("the control has only {} usable events on this axis (need at least 100)", finite.len()));
    }
    if !(percentile > 50.0 && percentile < 100.0) {
        return Err(format!("the control percentile must be between 50 and 100 (got {percentile})"));
    }
    Ok(stats::percentile(&finite, percentile))
}

/// [`control_threshold`] for a tube that may hold positive cells of its own: when the control shows a clear second
/// population (a valley to half the lower peak or less) with more events than the percentile allows for, those events
/// are left out and the percentile is taken of the rest. The basis says which of the two was done.
pub fn control_threshold_checked(control: &[f64], percentile: f64) -> Result<(f64, ThresholdBasis), String> {
    let plain = control_threshold(control, percentile)?;
    let scaled: Vec<f64> = control.iter().copied().filter(|v| v.is_finite()).map(|v| (v / 150.0).asinh()).collect();
    let (valley, basis) = valley_with_basis(&scaled, 256);
    let negatives: Vec<f64> = scaled.iter().copied().filter(|&v| v < valley).map(|v| 150.0 * v.sinh()).collect();
    let positive = 100.0 * (scaled.len() - negatives.len()) as f64 / scaled.len() as f64;
    if basis != ThresholdBasis::Valley || positive <= 2.0 * (100.0 - percentile) || negatives.len() < 100 {
        return Ok((plain, ThresholdBasis::Control));
    }
    Ok((control_threshold(&negatives, percentile)?, ThresholdBasis::ControlNegatives))
}

fn finite_pairs(annexin: &[f64], pi: &[f64]) -> Result<(Vec<f64>, Vec<f64>), String> {
    if annexin.len() != pi.len() {
        return Err("annexin and PI must have the same events".into());
    }
    let (a, p): (Vec<f64>, Vec<f64>) = annexin.iter().zip(pi).filter(|(a, p)| a.is_finite() && p.is_finite()).map(|(a, p)| (*a, *p)).unzip();
    if a.len() < 100 {
        return Err("Too few finite events for apoptosis analysis.".into());
    }
    Ok((a, p))
}

/// Quadrants at given thresholds (raw units). Events with a non-finite value are excluded, not silently filed
/// under "live". A value equal to a threshold is positive.
pub fn apoptosis_at(annexin: &[f64], pi: &[f64], thresholds: (f64, f64), basis: (ThresholdBasis, ThresholdBasis)) -> Result<ApoptosisResult, String> {
    let (a, p) = finite_pairs(annexin, pi)?;
    let n = a.len();
    let (ann_thr, pi_thr) = thresholds;
    if !ann_thr.is_finite() || !pi_thr.is_finite() {
        return Err("the thresholds must be finite".into());
    }
    let mut c = [0usize; 4]; // live, early, late, necrotic
    for (x, y) in a.iter().zip(&p) {
        let (ap, pp) = (*x >= ann_thr, *y >= pi_thr);
        c[match (ap, pp) {
            (false, false) => 0,
            (true, false) => 1,
            (true, true) => 2,
            (false, true) => 3,
        }] += 1;
    }
    let pc = |k: usize| 100.0 * c[k] as f64 / n as f64;
    Ok(ApoptosisResult { quadrants: Quadrants { live: pc(0), early: pc(1), late: pc(2), necrotic: pc(3) }, counts: c, annexin_threshold: ann_thr, pi_threshold: pi_thr, annexin_basis: basis.0, pi_basis: basis.1, n })
}

/// Quadrant analysis with AUTOMATIC thresholds, found on the arcsinh scale (`cofactor`; 0 = raw) and mapped
/// back to raw units. The result says what each threshold rests on; see [`ThresholdBasis`].
pub fn apoptosis(annexin: &[f64], pi: &[f64], cofactor: f64) -> Result<ApoptosisResult, String> {
    let (a, p) = finite_pairs(annexin, pi)?;
    let (fwd, inv): (Box<dyn Fn(f64) -> f64>, Box<dyn Fn(f64) -> f64>) = if cofactor > 0.0 { (Box::new(move |v| (v / cofactor).asinh()), Box::new(move |t: f64| cofactor * t.sinh())) } else { (Box::new(|v| v), Box::new(|t| t)) };
    let at: Vec<f64> = a.iter().map(|&v| fwd(v)).collect();
    let pt: Vec<f64> = p.iter().map(|&v| fwd(v)).collect();
    let ((ann_t, ann_b), (pi_t, pi_b)) = (valley_with_basis(&at, 256), valley_with_basis(&pt, 256));
    apoptosis_at(&a, &p, (inv(ann_t), inv(pi_t)), (ann_b, pi_b))
}

/// Quadrant analysis with thresholds from a negative control (the same two channels of an unstained or
/// untreated tube): the `percentile`-th percentile of the control on each axis, leaving out the control's own positive
/// cells when it has a clear population of them.
pub fn apoptosis_with_control(annexin: &[f64], pi: &[f64], control_annexin: &[f64], control_pi: &[f64], percentile: f64) -> Result<ApoptosisResult, String> {
    let ((ann_t, ann_b), (pi_t, pi_b)) = (control_threshold_checked(control_annexin, percentile)?, control_threshold_checked(control_pi, percentile)?);
    apoptosis_at(annexin, pi, (ann_t, pi_t), (ann_b, pi_b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    fn normal(rng: &mut Rng) -> f64 {
        let (u1, u2) = (rng.next_f64().max(1e-300), rng.next_f64());
        (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos()
    }

    /// A synthetic DNA histogram population: 55% G1 at 200, 15% G2/M at 400, 30% S uniform between.
    fn dna(n: usize, seed: u64) -> Vec<f64> {
        let mut rng = Rng::new(seed);
        (0..n)
            .map(|_| {
                let u = rng.next_f64();
                if u < 0.55 {
                    200.0 + 10.0 * normal(&mut rng)
                } else if u < 0.70 {
                    400.0 + 20.0 * normal(&mut rng)
                } else {
                    let s = 200.0 + 200.0 * rng.next_f64();
                    s + 10.0 * normal(&mut rng)
                }
            })
            .collect()
    }

    #[test]
    fn cell_cycle_recovers_the_phase_fractions_peaks_and_cvs() {
        let r = cell_cycle(&dna(60_000, 1), CycleModel::DeanJettFox, &CycleOptions::default()).unwrap();
        assert!((r.g1_pct - 55.0).abs() < 4.0 && (r.g2_pct - 15.0).abs() < 3.0 && (r.s_pct - 30.0).abs() < 5.0, "G1 {:.1} S {:.1} G2 {:.1}", r.g1_pct, r.s_pct, r.g2_pct);
        assert!((r.g1_pct + r.s_pct + r.g2_pct - 100.0).abs() < 1e-9);
        assert!((r.mu_g1 - 200.0).abs() < 3.0 && (r.mu_g2 - 2.0 * r.mu_g1).abs() < 1e-9);
        assert!((r.cv_g1 - 5.0).abs() < 1.0, "CV G1 {}", r.cv_g1);
        assert!(r.r2 > 0.97, "R2 {}", r.r2);
        assert!(r.boundaries[0] < r.boundaries[1] && r.boundaries[1] < r.boundaries[2] && r.boundaries[2] < r.boundaries[3]);
        // Watson ties the G2 width to the G1 width
        let w = cell_cycle(&dna(60_000, 1), CycleModel::Watson, &CycleOptions::default()).unwrap();
        assert!((w.cv_g2 - w.cv_g1).abs() < 1e-9, "equal CV by construction");
        // a hint pins the G1 seed (G2 hint is halved)
        let h = cell_cycle(&dna(60_000, 1), CycleModel::Watson, &CycleOptions { mu_g2_hint: Some(400.0), ..Default::default() }).unwrap();
        assert!((h.mu_g1 - 200.0).abs() < 25.0);
    }

    #[test]
    fn a_g2m_arrested_population_is_not_reported_as_all_g1() {
        // truth: 25 % G1 at 200, 15 % S, 60 % G2/M at 400 (e.g. nocodazole)
        let mut rng = Rng::new(21);
        let v: Vec<f64> = (0..30_000)
            .map(|_| {
                let u = rng.next_f64();
                if u < 0.25 {
                    200.0 + 8.0 * normal(&mut rng)
                } else if u < 0.40 {
                    200.0 + 200.0 * rng.next_f64() + 8.0 * normal(&mut rng)
                } else {
                    400.0 + 16.0 * normal(&mut rng)
                }
            })
            .collect();
        let r = cell_cycle(&v, CycleModel::DeanJettFox, &CycleOptions::default()).unwrap();
        assert!((r.mu_g1 - 200.0).abs() < 6.0, "G1 peak at {}", r.mu_g1);
        assert!((r.g1_pct - 25.0).abs() < 4.0 && (r.g2_pct - 60.0).abs() < 4.0 && (r.s_pct - 15.0).abs() < 5.0, "G1 {:.1} S {:.1} G2 {:.1}", r.g1_pct, r.s_pct, r.g2_pct);
    }

    #[test]
    fn a_depleted_generation_does_not_end_the_proliferation_series() {
        // non-responders (generation 0) plus responders that have all divided at least twice: cells
        // [5000, 0, 5000, 10000] -> precursors [5000, 0, 1250, 1250]: 33.3 % divided, PI 2.5, DI 0.833
        let mut rng = Rng::new(22);
        let mut v = Vec::new();
        for (g, n) in [(0, 15_000usize), (2, 15_000), (3, 30_000)] {
            for _ in 0..n {
                v.push(10f64.powf(4.5 - g as f64 * 2f64.log10() + 0.045 * normal(&mut rng)));
            }
        }
        let r = proliferation(&v, 8, None).unwrap();
        assert!((r.pct_divided - 33.3).abs() < 3.0 && (r.pi - 2.5).abs() < 0.15 && (r.di - 0.833).abs() < 0.1, "divided {} PI {} DI {}", r.pct_divided, r.pi, r.di);
        // expansion 20000 / 7500, replication 15000 / 2500
        assert!((r.ei - 2.667).abs() < 0.15 && (r.ri - 6.0).abs() < 0.4, "EI {} RI {}", r.ei, r.ri);
        assert_eq!(r.generations.iter().map(|g| g.number).collect::<Vec<_>>(), vec![0, 1, 2, 3]);
        assert!(r.generations[1].pct < 2.0, "the depleted generation is reported as (nearly) empty: {}", r.generations[1].pct);
    }

    #[test]
    fn automatic_thresholds_say_what_they_rest_on_and_a_control_gives_the_real_answer() {
        let mut rng = Rng::new(23);
        // a healthy sample: one population on both axes. Whatever the automatic rule returns, it is doubtful
        let (ha, hp): (Vec<f64>, Vec<f64>) = (0..8000).map(|_| (300.0 * (0.3 * normal(&mut rng)).exp(), 250.0 * (0.3 * normal(&mut rng)).exp())).unzip();
        let healthy = apoptosis(&ha, &hp, 150.0).unwrap();
        assert!(healthy.annexin_basis.is_doubtful() && healthy.pi_basis.is_doubtful(), "{:?} {:?}", healthy.annexin_basis, healthy.pi_basis);
        // compensated-style data: negatives centred on zero, bright positives. Truth 60 / 15 / 15 / 10
        let (mut a, mut p) = (Vec::new(), Vec::new());
        for i in 0..20_000 {
            let (ap, pp) = match i % 20 {
                0..=11 => (false, false),
                12..=14 => (true, false),
                15..=17 => (true, true),
                _ => (false, true),
            };
            a.push(if ap { 8000.0 * (0.4 * normal(&mut rng)).exp() } else { 40.0 * normal(&mut rng) });
            p.push(if pp { 6000.0 * (0.4 * normal(&mut rng)).exp() } else { 40.0 * normal(&mut rng) });
        }
        let r = apoptosis(&a, &p, 150.0).unwrap();
        assert_eq!((r.annexin_basis, r.pi_basis), (ThresholdBasis::Valley, ThresholdBasis::Valley));
        let q = &r.quadrants;
        assert!((q.live - 60.0).abs() < 2.0 && (q.early - 15.0).abs() < 2.0 && (q.late - 15.0).abs() < 2.0 && (q.necrotic - 10.0).abs() < 2.0, "{q:?}");
        // with an unstained control (the same negatives, no positives) the thresholds are its 99th percentile:
        // the same answer on the stained sample, about 1 % positive per axis on the control itself
        let (ca, cp): (Vec<f64>, Vec<f64>) = (0..6000).map(|_| (40.0 * normal(&mut rng), 40.0 * normal(&mut rng))).unzip();
        let c = apoptosis_with_control(&a, &p, &ca, &cp, 99.0).unwrap();
        assert_eq!((c.annexin_basis, c.pi_basis), (ThresholdBasis::Control, ThresholdBasis::Control));
        let q = &c.quadrants;
        assert!((q.live - 60.0).abs() < 2.5 && (q.early - 15.0).abs() < 2.0 && (q.late - 15.0).abs() < 2.0 && (q.necrotic - 10.0).abs() < 2.0, "{q:?}");
        let on_control = apoptosis_with_control(&ca, &cp, &ca, &cp, 99.0).unwrap();
        assert!((on_control.quadrants.live - 98.0).abs() < 0.3, "{:?}", on_control.quadrants);
        // the healthy sample against its own kind of control is ~98 % live, not "5 % positive by construction"
        let (ua, up): (Vec<f64>, Vec<f64>) = (0..6000).map(|_| (300.0 * (0.3 * normal(&mut rng)).exp(), 250.0 * (0.3 * normal(&mut rng)).exp())).unzip();
        assert!(apoptosis_with_control(&ha, &hp, &ua, &up, 99.0).unwrap().quadrants.live > 97.0);
        assert!(apoptosis_with_control(&a, &p, &ca[..50], &cp[..50], 99.0).is_err() && control_threshold(&ca, 100.0).is_err());
    }

    #[test]
    fn dying_cells_in_the_control_do_not_push_the_thresholds_into_the_positives() {
        let mut rng = Rng::new(77);
        let mut tube = |n: usize, dead: f64| -> (Vec<f64>, Vec<f64>) {
            (0..n)
                .map(|_| {
                    let (u, w) = (rng.next_f64() < dead, rng.next_f64() < 0.6);
                    let mut v = |pos: bool| if pos { 8000.0 * (0.4 * normal(&mut rng)).exp() } else { 40.0 * normal(&mut rng) };
                    (v(u), v(u && w))
                })
                .unzip()
        };
        let (a, p) = tube(20_000, 0.48);
        let (ca, cp) = tube(10_000, 0.14);
        let truth = 100.0 * a.iter().filter(|&&x| x < 500.0).count() as f64 / a.len() as f64;
        let r = apoptosis_with_control(&a, &p, &ca, &cp, 99.0).unwrap();
        assert_eq!((r.annexin_basis, r.pi_basis), (ThresholdBasis::ControlNegatives, ThresholdBasis::ControlNegatives));
        assert!((r.quadrants.live - truth).abs() < 2.5, "live {:.1} %, truth {truth:.1} %", r.quadrants.live);
        // the plain percentile of the same control is far off: that is what the check is for
        assert!(control_threshold(&ca, 99.0).unwrap() > 5000.0 && r.annexin_threshold < 500.0);
    }

    #[test]
    fn cell_cycle_refuses_unusable_input() {
        assert!(cell_cycle(&[1.0; 50], CycleModel::Watson, &CycleOptions::default()).unwrap_err().contains("Too few"));
        let flat = vec![5.0; 500];
        assert!(cell_cycle(&flat, CycleModel::Watson, &CycleOptions::default()).is_err(), "a constant signal has no cell-cycle peak");
        let junk: Vec<f64> = (0..500).map(|i| if i % 2 == 0 { f64::NAN } else { -1.0 }).collect();
        assert!(cell_cycle(&junk, CycleModel::Watson, &CycleOptions::default()).is_err());
    }

    /// Dye dilution: generation g holds 2^g x the cells of the previous after division, spaced log10(2) apart.
    fn dye(seed: u64, n: usize) -> Vec<f64> {
        let mut rng = Rng::new(seed);
        // precursor-corrected cohorts: P_g = 1000 for g=0..3 equal => N_g = P_g * 2^g
        let weights = [1.0, 2.0, 4.0, 8.0];
        let tot: f64 = weights.iter().sum();
        (0..n)
            .map(|_| {
                let mut u = rng.next_f64() * tot;
                let mut g = 0;
                while g < 3 && u > weights[g] {
                    u -= weights[g];
                    g += 1;
                }
                10f64.powf(4.2 - g as f64 * 2f64.log10() + 0.05 * normal(&mut rng))
            })
            .collect()
    }

    #[test]
    fn proliferation_finds_the_generations_and_the_precursor_corrected_indices() {
        let r = proliferation(&dye(3, 80_000), 8, None).unwrap();
        let gens: Vec<usize> = r.generations.iter().map(|g| g.number).collect();
        assert_eq!(gens, vec![0, 1, 2, 3], "four contiguous generations");
        // observed fractions 1/15, 2/15, 4/15, 8/15
        for (g, want) in r.generations.iter().zip([1.0 / 15.0, 2.0 / 15.0, 4.0 / 15.0, 8.0 / 15.0]) {
            assert!((g.pct / 100.0 - want).abs() < 0.03, "gen {} {:.3} vs {want:.3}", g.number, g.pct / 100.0);
        }
        // equal precursor cohorts for g = 0..3: DI = (0+1+2+3)/4 = 1.5, PI = (1+2+3)/3 = 2, divided = 3/4
        assert!((r.di - 1.5).abs() < 0.12 && (r.pi - 2.0).abs() < 0.12 && (r.pct_divided - 75.0).abs() < 4.0, "DI {} PI {} divided {}", r.di, r.pi, r.pct_divided);
        // 15 cells from 4 precursors, 14 from the 3 that divided
        assert!((r.ei - 3.75).abs() < 0.2 && (r.ri - 14.0 / 3.0).abs() < 0.25, "EI {} RI {}", r.ei, r.ri);
        assert_eq!(r.curves.len(), 4);
        assert!(proliferation(&[1.0; 20], 8, None).is_err());
    }

    #[test]
    fn savgol_valley_threshold_sits_between_two_populations() {
        let mut rng = Rng::new(5);
        let v: Vec<f64> = (0..20_000).map(|i| if i % 4 == 0 { 8.0 + 0.6 * normal(&mut rng) } else { 2.0 + 0.6 * normal(&mut rng) }).collect();
        let t = valley_threshold(&v, 256);
        assert!(t > 3.5 && t < 6.5, "{t}");
        // A unimodal sample: scipy (find_peaks + savgol_filter on the same data) finds two bumps of counting
        // noise, at bins 26 and 114, in the smoothed histogram, and the rule returns the "valley" between them,
        // 0.9872782914767502: a cut through the only population. The number is kept (it is the engine's), but
        // the curve does not dip to half the lower bump there, so it is labelled a weak valley, not a finding.
        let one: Vec<f64> = (0..5000).map(|_| 3.0 + normal(&mut rng)).collect();
        let (t1, basis) = valley_with_basis(&one, 256);
        assert!((t1 - 0.9872782914767502).abs() < 1e-9 && basis == ThresholdBasis::WeakValley, "{t1} {basis:?}");
        assert_eq!(valley_with_basis(&v, 256).1, ThresholdBasis::Valley, "two real populations are a clear valley");
        // the 95th-percentile fallback: used when the histogram is too short to smooth (or has <2 peaks)
        let few: Vec<f64> = (0..400).map(|i| i as f64).collect();
        assert!((valley_threshold(&few, 4) - stats::percentile(&few, 95.0)).abs() < 1e-12);
    }

    #[test]
    fn apoptosis_quadrants_partition_the_events_and_exclude_non_finite() {
        let mut rng = Rng::new(7);
        let n = 20_000;
        let (mut a, mut p) = (Vec::new(), Vec::new());
        for i in 0..n {
            // 60% live, 15% early, 15% late, 10% necrotic; raw units on a log-ish scale
            let (an, pn) = match i % 20 {
                0..=11 => (false, false),
                12..=14 => (true, false),
                15..=17 => (true, true),
                _ => (false, true),
            };
            a.push(if an { 5000.0 * (0.25 * normal(&mut rng)).exp() } else { 150.0 * (0.4 * normal(&mut rng)).exp() });
            p.push(if pn { 4000.0 * (0.25 * normal(&mut rng)).exp() } else { 120.0 * (0.4 * normal(&mut rng)).exp() });
        }
        a.push(f64::NAN);
        p.push(10.0);
        a.push(10.0);
        p.push(f64::INFINITY);
        let r = apoptosis(&a, &p, 150.0).unwrap();
        assert_eq!(r.n, n, "the two corrupt events are excluded, not counted as live");
        assert_eq!(r.counts.iter().sum::<usize>(), n);
        let q = r.quadrants;
        for (got, want) in [(q.live, 60.0), (q.early, 15.0), (q.late, 15.0), (q.necrotic, 10.0)] {
            assert!((got - want).abs() < 2.0, "{q:?}");
        }
        assert!((q.live + q.early + q.late + q.necrotic - 100.0).abs() < 1e-9);
        assert!(r.annexin_threshold > 200.0 && r.annexin_threshold < 4000.0, "{}", r.annexin_threshold);
        assert!(apoptosis(&a[..50], &p[..50], 150.0).is_err() && apoptosis(&a, &p[..10], 150.0).is_err());
    }

    #[test]
    fn the_quadratic_s_phase_is_the_broadened_polynomial_and_flat_is_the_plateau() {
        let (m1, m2, sig) = (200.0, 400.0, 12.0);
        for &x in &[150.0, 205.0, 300.0, 390.0, 450.0] {
            // flat: the plateau exactly
            assert!((s_quadratic(x, 3.0, 3.0, 3.0, m1, m2, sig) - sbox(x, 3.0, m1, m2, sig)).abs() < 1e-12);
            // quadratic: against a midpoint-rule integral of B(t) N(x; t, sig) over m1..m2
            let (h0, hc, h1) = (5.0, 1.0, 2.0);
            let n = 200_000;
            let num: f64 = (0..n)
                .map(|k| {
                    let t = m1 + (k as f64 + 0.5) * (m2 - m1) / n as f64;
                    let u = (t - m1) / (m2 - m1);
                    let b = h0 * (1.0 - u) * (1.0 - u) + 2.0 * hc * u * (1.0 - u) + h1 * u * u;
                    b * (-0.5 * ((x - t) / sig).powi(2)).exp() / (sig * (2.0 * std::f64::consts::PI).sqrt())
                })
                .sum::<f64>()
                * (m2 - m1)
                / n as f64;
            assert!((s_quadratic(x, h0, hc, h1, m1, m2, sig) - num).abs() < 1e-6 * num.max(1e-3), "x {x}: {} vs {num}", s_quadratic(x, h0, hc, h1, m1, m2, sig));
        }
    }

    /// Plan D6: on a sample with debris, a G2/G1 ratio of 1.96 and an S phase that thins towards G2/M, the full model
    /// (free ratio, Poisson weights, quadratic S, debris) recovers the phases and the ratio; the plain model reads
    /// the debris as G0/G1 and S.
    #[test]
    fn the_full_model_recovers_phases_ratio_and_debris() {
        let mut rng = Rng::new(17);
        let vals: Vec<f64> = (0..120_000)
            .map(|_| {
                let u = rng.next_f64();
                if u < 0.10 {
                    -60.0 * (1.0 - rng.next_f64()).ln()
                } else if u < 0.60 {
                    200.0 + 9.0 * normal(&mut rng)
                } else if u < 0.78 {
                    392.0 + 15.0 * normal(&mut rng)
                } else {
                    // density (1 - 0.6 s) / 0.7 on 0..1: CDF (s - 0.3 s^2) / 0.7, inverted
                    let v = rng.next_f64();
                    let s = (1.0 - (1.0 - 0.84 * v).sqrt()) / 0.6;
                    200.0 + 192.0 * s.min(1.0) + 9.0 * normal(&mut rng)
                }
            })
            .collect();
        let full = CycleOptions { free_ratio: true, poisson_weights: true, s_shape: SShape::Quadratic, debris: true, ..Default::default() };
        let r = cell_cycle(&vals, CycleModel::DeanJettFox, &full).unwrap();
        // of the cells (debris left out): G0/G1 55.6 %, S 24.4 %, G2/M 20.0 %
        assert!((r.g1_pct - 55.6).abs() < 2.0 && (r.s_pct - 24.4).abs() < 2.5 && (r.g2_pct - 20.0).abs() < 2.0, "G1 {:.1} S {:.1} G2 {:.1}", r.g1_pct, r.s_pct, r.g2_pct);
        assert!((r.ratio - 1.96).abs() < 0.01, "ratio {}", r.ratio);
        let d = r.debris_pct.unwrap();
        assert!((d - 10.0).abs() < 2.0, "debris {d:.1} %");
        assert!(r.r2 > 0.99, "R2 {}", r.r2);
        // the default model has no debris and a fixed ratio: it is further off
        let plain = cell_cycle(&vals, CycleModel::DeanJettFox, &CycleOptions::default()).unwrap();
        assert!(plain.debris_pct.is_none() && plain.ratio == 2.0);
        let err = |r: &CycleResult| (r.g1_pct - 55.6).abs() + (r.s_pct - 24.4).abs() + (r.g2_pct - 20.0).abs();
        assert!(err(&r) < err(&plain), "full {:.2} vs plain {:.2}", err(&r), err(&plain));
    }

    /// G1, S, G2/M and a peak at twice G2/M (pairs of G2/M cells, or 8N), in the given numbers of events.
    fn dna_peaks(n: [usize; 4]) -> Vec<f64> {
        let mut rng = crate::rng::Rng::new(9);
        let mut normal = move || (-2.0 * rng.next_f64().max(1e-300).ln()).sqrt() * (2.0 * std::f64::consts::PI * rng.next_f64()).cos();
        let mut v = Vec::new();
        for (k, m) in [(0, 43_000.0), (2, 86_000.0), (3, 172_000.0)] {
            v.extend((0..n[k]).map(|_| m * (1.0 + 0.08 * normal())));
        }
        v.extend((0..n[1]).map(|i| 43_000.0 * (1.0 + i as f64 / n[1] as f64)));
        v
    }

    #[test]
    fn a_g2_arrested_sample_with_pairs_of_cells_is_not_called_g1() {
        let fit = |v: &[f64]| cell_cycle(v, CycleModel::DeanJettFox, &CycleOptions::default()).unwrap();
        // the tallest peak is G2/M, with G1 at half and pairs at twice
        let r = fit(&dna_peaks([2_200, 1_500, 6_000, 900]));
        assert!((r.mu_g1 / 43_000.0 - 1.0).abs() < 0.05, "G1 at {}", r.mu_g1);
        assert!(r.g2_pct > 50.0 && r.g1_pct < 35.0, "G1 {} G2 {}", r.g1_pct, r.g2_pct);
        // a cycling sample with a sub-G1 peak at half keeps its G1
        let mut v = dna_peaks([6_000, 1_500, 2_200, 0]);
        v.extend(dna_peaks([700, 0, 0, 0]).iter().map(|x| x / 2.0));
        let r = fit(&v);
        assert!((r.mu_g1 / 43_000.0 - 1.0).abs() < 0.05, "G1 at {}", r.mu_g1);
        assert!(r.g1_pct > 50.0, "{}", r.g1_pct);
    }

}
