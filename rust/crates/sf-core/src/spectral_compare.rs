//! Which unmixing model suits this panel and these cells? Every model is run on the same control tubes, and each
//! is judged by what should be zero: a dye's unmixed amount on events that do not carry it (the unstained tube, and
//! every single-stain control of another dye). The tighter those values sit, the less the model spreads one dye's
//! signal and the cells' autofluorescence into the others.
//!
//! The spread is the robust standard deviation p84.13 - p50 (one SD of a normal distribution, read off the upper
//! half so that a model that clips at zero is not flattered by its pile of zeros; such models are flagged anyway).
//! Models are compared by the geometric mean over dyes of their spread relative to ordinary least squares, the
//! usual reference (Novo, Grégori & Rajwa, Cytometry A 83:508 (2013) for weighted least squares; the per-cell
//! autofluorescence choice by lowest residual as in the AutoSpectral write-ups). A difference under 3% is called
//! about equal: it is within what resampling the same tubes moves.

use crate::linalg;
use crate::spectral::{self, Method, SpectralError};
use crate::stats;

/// The candidate models.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Model {
    /// Ordinary least squares: every detector counts the same.
    Ols,
    /// Weighted least squares with one weight per detector for all events (its mean signal, a Poisson variance).
    WlsFixed,
    /// Weighted least squares with each event's own detector values as its variances (bright detectors of a bright
    /// event count less).
    WlsPerEvent,
    /// Non-negative weighted least squares: no dye may come out below zero.
    Nnls,
    /// Ordinary least squares plus one autofluorescence signature (the most common one in the unstained tube).
    OlsAf,
    /// Ordinary least squares plus the best-fitting of several autofluorescence signatures, chosen per event.
    OlsCellAf,
    /// Non-negative least squares with the per-event autofluorescence choice.
    NnlsCellAf,
}

impl Model {
    pub const ALL: [Model; 7] = [Model::Ols, Model::WlsFixed, Model::WlsPerEvent, Model::Nnls, Model::OlsAf, Model::OlsCellAf, Model::NnlsCellAf];

    pub fn label(self) -> &'static str {
        match self {
            Model::Ols => "OLS",
            Model::WlsFixed => "WLS (fixed weights)",
            Model::WlsPerEvent => "WLS (per-event weights)",
            Model::Nnls => "NNLS",
            Model::OlsAf => "OLS + 1 autofluorescence",
            Model::OlsCellAf => "OLS + per-cell autofluorescence",
            Model::NnlsCellAf => "NNLS + per-cell autofluorescence",
        }
    }

    pub fn uses_af(self) -> bool {
        matches!(self, Model::OlsAf | Model::OlsCellAf | Model::NnlsCellAf)
    }

    /// Whether the model cannot report a value below zero (its spread is measured on a clipped distribution).
    pub fn clips(self) -> bool {
        matches!(self, Model::Nnls | Model::NnlsCellAf)
    }
}

/// One tube: `events` (n x d detector values) and, per dye, whether the dye is absent from it.
pub struct Tube<'a> {
    pub events: &'a [f64],
    pub n: usize,
    pub absent: Vec<bool>,
}

#[derive(Debug, Clone)]
pub struct ModelScore {
    pub model: Model,
    /// Per dye: robust SD (p84.13 - p50) of its unmixed amount on events without it. NaN when no tube lacks it.
    pub spread: Vec<f64>,
    /// Per dye: median of the same values (an offset away from 0 means the model leaves signal behind).
    pub offset: Vec<f64>,
    /// Geometric mean over dyes of spread / OLS spread (1 for OLS itself; lower is better).
    pub ratio: f64,
    /// Median residual (root-sum-square) of the brightest tenth of events, relative to OLS. NaN when OLS fits
    /// them exactly (as many dyes as detectors).
    pub bright_residual: f64,
}

/// Abundances (n x f) and residual per event for one model. `lib` holds `k` autofluorescence signatures (d each),
/// the most common first.
pub fn run_model(model: Model, events: &[f64], n: usize, d: usize, m: &[f64], f: usize, lib: Option<(&[f64], usize)>, fixed_weights: &[f64]) -> Result<(Vec<f64>, Vec<f64>), SpectralError> {
    let keep_dyes = |ab: Vec<f64>, width: usize| -> Vec<f64> { (0..n).flat_map(|i| ab[i * width..i * width + f].to_vec()).collect() };
    match model {
        Model::Ols | Model::WlsFixed | Model::Nnls => {
            let (method, w) = match model {
                Model::Ols => (Method::Ols, None),
                Model::WlsFixed => (Method::Wls, Some(fixed_weights)),
                _ => (Method::Nnls, Some(fixed_weights)),
            };
            let (ab, _) = spectral::unmix(events, n, d, m, f, method, w)?;
            let res = spectral::residuals(events, n, d, m, f, &ab);
            Ok((ab, res))
        }
        Model::WlsPerEvent => {
            let floor: Vec<f64> = fixed_weights.iter().map(|w| w.max(1.0)).collect();
            let mut ab = vec![0.0; n * f];
            let mut a = vec![0.0; f * f];
            let mut b = vec![0.0; f];
            for i in 0..n {
                let y = &events[i * d..(i + 1) * d];
                // variance of detector j for this event: its own signal, never below the detector's typical level
                let inv: Vec<f64> = (0..d).map(|j| 1.0 / y[j].max(floor[j])).collect();
                for p in 0..f {
                    for q in 0..f {
                        a[p * f + q] = (0..d).map(|j| m[p * d + j] * m[q * d + j] * inv[j]).sum();
                    }
                    b[p] = (0..d).map(|j| m[p * d + j] * y[j] * inv[j]).sum();
                }
                let x = linalg::solve(&a, f, &b, 1)?;
                ab[i * f..(i + 1) * f].copy_from_slice(&x);
            }
            let res = spectral::residuals(events, n, d, m, f, &ab);
            Ok((ab, res))
        }
        Model::OlsAf | Model::OlsCellAf | Model::NnlsCellAf => {
            let (lib, k) = lib.ok_or_else(|| SpectralError::Msg("this model needs autofluorescence signatures (an unstained tube)".into()))?;
            if k == 0 || lib.len() < k * d {
                return Err(SpectralError::Msg("the autofluorescence library does not match the detectors".into()));
            }
            let (k, method, w) = match model {
                Model::OlsAf => (1, Method::Ols, None),
                Model::OlsCellAf => (k, Method::Ols, None),
                _ => (k, Method::Nnls, Some(fixed_weights)),
            };
            let r = spectral::unmix_with_af(events, n, d, m, f, &lib[..k * d], k, method, w)?;
            Ok((keep_dyes(r.abundances, f + 1), r.residual2.iter().map(|x| x.sqrt()).collect()))
        }
    }
}

/// Run every model in `models` on every tube and score it. Returns the scores in the order given (OLS must be
/// among them: it is the reference).
pub fn compare_unmixing(tubes: &[Tube], d: usize, m: &[f64], f: usize, lib: Option<(&[f64], usize)>, models: &[Model]) -> Result<Vec<ModelScore>, SpectralError> {
    if !models.contains(&Model::Ols) {
        return Err(SpectralError::Msg("OLS is the reference and must be among the models".into()));
    }
    if tubes.iter().any(|t| t.absent.len() != f || t.events.len() != t.n * d) {
        return Err(SpectralError::Msg("every tube needs n x d events and one absent flag per dye".into()));
    }
    // one weight per detector for all models that use fixed weights: the pooled mean signal (Poisson variance)
    let pooled: Vec<f64> = tubes.iter().flat_map(|t| t.events.iter().copied()).collect();
    let total: usize = tubes.iter().map(|t| t.n).sum();
    let fixed = spectral::poisson_weights(&pooled, total, d, 1.0);
    // the brightest tenth of all events, by total signal
    let brightness: Vec<f64> = (0..total).map(|i| pooled[i * d..(i + 1) * d].iter().sum()).collect();
    let cut = stats::percentile(&brightness, 90.0);
    // below this the reference fits the bright events exactly (as many dyes as detectors): no ratio to speak of
    let exact = 1e-6 * stats::median(&brightness.iter().copied().filter(|&b| b >= cut).map(f64::abs).collect::<Vec<_>>()).max(1e-12);
    let mut raw = Vec::new();
    for &model in models {
        let mut absent_vals: Vec<Vec<f64>> = vec![Vec::new(); f];
        let mut bright_res = Vec::new();
        let mut offset_i = 0;
        for t in tubes {
            let (ab, res) = run_model(model, t.events, t.n, d, m, f, lib, &fixed)?;
            for i in 0..t.n {
                for k in (0..f).filter(|&k| t.absent[k]) {
                    absent_vals[k].push(ab[i * f + k]);
                }
                if brightness[offset_i + i] >= cut {
                    bright_res.push(res[i]);
                }
            }
            offset_i += t.n;
        }
        let spread: Vec<f64> = absent_vals.iter().map(|v| if v.is_empty() { f64::NAN } else { stats::percentile(v, 84.13) - stats::percentile(v, 50.0) }).collect();
        let offset: Vec<f64> = absent_vals.iter().map(|v| if v.is_empty() { f64::NAN } else { stats::median(v) }).collect();
        raw.push((model, spread, offset, stats::median(&bright_res)));
    }
    let reference = raw.iter().find(|r| r.0 == Model::Ols).cloned().unwrap();
    Ok(raw
        .into_iter()
        .map(|(model, spread, offset, br)| {
            let logs: Vec<f64> = (0..f).filter(|&k| spread[k].is_finite() && reference.1[k] > 0.0 && spread[k] > 0.0).map(|k| (spread[k] / reference.1[k]).ln()).collect();
            let ratio = if logs.is_empty() { f64::NAN } else { (logs.iter().sum::<f64>() / logs.len() as f64).exp() };
            ModelScore { model, spread, offset, ratio, bright_residual: if reference.3 > exact { br / reference.3 } else { f64::NAN } }
        })
        .collect())
}

/// Every `step`-th event, so a large tube is compared on a fixed, reproducible subset.
pub fn thin(events: &[f64], n: usize, d: usize, max: usize) -> (Vec<f64>, usize) {
    if n <= max || max == 0 {
        return (events[..n * d].to_vec(), n);
    }
    let idx: Vec<usize> = (0..max).map(|i| i * n / max).collect();
    (idx.iter().flat_map(|&i| events[i * d..(i + 1) * d].iter().copied()).collect(), max)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    fn gauss(rng: &mut Rng) -> f64 {
        let (u, v) = (rng.next_f64().max(1e-12), rng.next_f64());
        (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
    }

    /// Two dyes over five detectors, Poisson-like noise (variance = signal + 100), and cells with autofluorescence
    /// of one of two shapes. Returns tubes: unstained, dye-0 control, dye-1 control.
    fn tubes(rng: &mut Rng, af_amount: f64) -> (Vec<Vec<f64>>, Vec<f64>, Vec<f64>) {
        let m = vec![1.0, 0.6, 0.2, 0.05, 0.0, 0.0, 0.1, 0.5, 1.0, 0.4];
        let af = vec![0.2, 1.0, 0.6, 0.1, 0.05, 1.0, 0.3, 0.1, 0.05, 0.02];
        let (d, n) = (5, 3000);
        let mut out = Vec::new();
        for tube in 0..3 {
            let mut ev = Vec::with_capacity(n * d);
            for _ in 0..n {
                let a = [if tube == 1 { 5000.0 * (0.3 * gauss(rng)).exp() } else { 0.0 }, if tube == 2 { 5000.0 * (0.3 * gauss(rng)).exp() } else { 0.0 }];
                let which = if rng.next_f64() < 0.5 { 0 } else { 1 };
                let amount = af_amount * (0.3 * gauss(rng)).exp();
                for j in 0..d {
                    let mean = a[0] * m[j] + a[1] * m[d + j] + amount * af[which * d + j];
                    ev.push(mean + (mean.max(0.0) + 100.0).sqrt() * gauss(rng));
                }
            }
            out.push(ev);
        }
        (out, m, af)
    }

    #[test]
    fn per_cell_autofluorescence_wins_when_the_cells_glow_and_ols_is_the_reference() {
        let mut rng = Rng::new(11);
        let (ev, m, af) = tubes(&mut rng, 800.0);
        let (d, f, n) = (5, 2, 3000);
        let ts: Vec<Tube> = ev.iter().enumerate().map(|(t, e)| Tube { events: e, n, absent: vec![t != 1, t != 2] }).collect();
        let s = compare_unmixing(&ts, d, &m, f, Some((&af, 2)), &Model::ALL).unwrap();
        let get = |mm: Model| s.iter().find(|x| x.model == mm).unwrap();
        assert!((get(Model::Ols).ratio - 1.0).abs() < 1e-12 && (get(Model::Ols).bright_residual - 1.0).abs() < 1e-12);
        // autofluorescence unaccounted for lands on the dyes: a large offset under OLS, removed by the AF models
        assert!(get(Model::Ols).offset.iter().all(|&o| o > 50.0), "{:?}", get(Model::Ols).offset);
        assert!(get(Model::OlsCellAf).ratio < 0.6, "per-cell AF tightens the negatives: {:?}", get(Model::OlsCellAf));
        assert!(get(Model::OlsCellAf).ratio < get(Model::OlsAf).ratio, "two AF shapes beat one");
        assert!(get(Model::OlsCellAf).offset.iter().all(|&o| o.abs() < 40.0), "{:?}", get(Model::OlsCellAf).offset);
        // without autofluorescence the AF models have nothing to gain, and the extra unknown costs precision
        let mut rng = Rng::new(12);
        let (ev, m, af) = tubes(&mut rng, 0.0);
        let ts: Vec<Tube> = ev.iter().enumerate().map(|(t, e)| Tube { events: e, n, absent: vec![t != 1, t != 2] }).collect();
        let s = compare_unmixing(&ts, d, &m, f, Some((&af, 2)), &[Model::Ols, Model::WlsFixed, Model::OlsCellAf]).unwrap();
        assert!(s[1].ratio > 0.85 && s[1].ratio < 1.25, "{s:?}");
        assert!(s[2].ratio > 1.1, "an autofluorescence term the cells do not need widens the negatives: {s:?}");
        assert!(compare_unmixing(&ts, d, &m, f, None, &[Model::WlsFixed]).is_err());
        assert!(compare_unmixing(&ts, d, &m, f, None, &[Model::Ols, Model::OlsAf]).is_err());
    }

    #[test]
    fn per_event_weights_match_a_direct_weighted_solve_and_thinning_is_even() {
        let m = vec![1.0, 0.5, 0.1, 0.2, 0.6, 1.0];
        let y = vec![900.0, 700.0, 400.0];
        let (ab, _) = run_model(Model::WlsPerEvent, &y, 1, 3, &m, 2, None, &[1.0, 1.0, 1.0]).unwrap();
        // the same by the closed form with W = diag(1/y)
        let x = linalg::lstsq(&[1.0 / 30.0, 0.2 / 30.0, 0.5 / 700f64.sqrt(), 0.6 / 700f64.sqrt(), 0.1 / 20.0, 1.0 / 20.0], 3, 2, &[30.0, 700f64.sqrt(), 20.0]).unwrap();
        assert!((ab[0] - x[0]).abs() < 1e-8 && (ab[1] - x[1]).abs() < 1e-8, "{ab:?} vs {x:?}");
        let ev: Vec<f64> = (0..20).map(|i| i as f64).collect();
        let (t, k) = thin(&ev, 10, 2, 5);
        assert_eq!(k, 5);
        assert_eq!(t, vec![0.0, 1.0, 4.0, 5.0, 8.0, 9.0, 12.0, 13.0, 16.0, 17.0]);
    }
}
