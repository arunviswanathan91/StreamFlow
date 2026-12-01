//! Checks of a compensation matrix BEFORE (or after) it is applied: any matrix in the editor (calculated, imported,
//! embedded or edited by hand) is applied on the fly to a sample's raw detector values.
//!
//! * Residual correlation (the old engine's `comp_residual`): the Pearson r of every pair of compensated channels.
//!   After good compensation a single-stain control shows no correlation between its own channel and the others;
//!   |r| > 0.2 flags the pair: r > 0 = under-compensated (spill still there), r < 0 = over-compensated. In a STAINED
//!   sample, markers that are truly co-expressed also correlate, so a flag there is a question, not a verdict.
//! * Before/after: the raw and the compensated values of any two detectors, for a side-by-side picture.
//!
//! Large files are thinned to evenly spaced events (no randomness, so the numbers repeat).

use crate::sample::{CompInfo, LoadedSample};
use sf_core::compensation::{Compensation, Mode};

/// |r| above this is flagged (the old engine's default).
pub const RESIDUAL_THRESHOLD: f64 = 0.2;
/// At most this many events are used.
pub const MAX_EVENTS: usize = 50_000;

#[derive(Debug, Clone, PartialEq)]
pub struct Flag {
    pub a: usize,
    pub b: usize,
    pub r: f64,
}

impl Flag {
    /// "under" when spill remains (r > 0), "over" when too much was removed (r < 0).
    pub fn verdict(&self) -> &'static str {
        if self.r > 0.0 { "under-compensated" } else { "over-compensated" }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Residual {
    pub detectors: Vec<String>,
    /// `k x k` Pearson r, row-major; NaN where a channel is constant.
    pub r: Vec<f64>,
    /// Pairs with |r| above the threshold, strongest first.
    pub flagged: Vec<Flag>,
    /// Events used.
    pub n: usize,
}

/// Evenly spaced event rows, at most `max`.
fn rows(n: usize, max: usize) -> Vec<usize> {
    if n <= max {
        (0..n).collect()
    } else {
        (0..max).map(|k| k * n / max).collect()
    }
}

/// The raw detector values of the chosen rows (`rows.len() x k`, row-major) and the same compensated with `matrix`.
pub fn raw_and_compensated(sample: &LoadedSample, matrix: &CompInfo, mode: Mode, max: usize) -> Result<(Vec<f32>, Vec<f32>), String> {
    let k = matrix.detectors.len();
    if k == 0 {
        return Err("the matrix has no detectors".into());
    }
    let cols: Vec<usize> = matrix.detectors.iter().map(|d| sample.channel_index(d).ok_or_else(|| format!("{} has no detector {d}", sample.name))).collect::<Result<_, _>>()?;
    let d = sample.channels.len();
    let pick = rows(sample.n_events, max);
    let mut raw = Vec::with_capacity(pick.len() * k);
    for &r in &pick {
        for &c in &cols {
            raw.push(sample.events[r * d + c]);
        }
    }
    let comp_m = Compensation::new(matrix.detectors.clone(), matrix.spill.clone()).map_err(|e| format!("{e:?}"))?;
    let mut comp = raw.clone();
    comp_m.apply(&mut comp, k, &(0..k).collect::<Vec<_>>(), mode).map_err(|e| format!("{e:?}"))?;
    Ok((raw, comp))
}

/// Residual correlation of the compensated detectors of `sample` under `matrix`.
pub fn residual(sample: &LoadedSample, matrix: &CompInfo, mode: Mode, threshold: f64) -> Result<Residual, String> {
    let k = matrix.detectors.len();
    if k < 2 {
        return Err("a residual check needs at least two detectors".into());
    }
    let (_, comp) = raw_and_compensated(sample, matrix, mode, MAX_EVENTS)?;
    let n = comp.len() / k;
    if n < 3 {
        return Err(format!("{} has too few events", sample.name));
    }
    let col = |j: usize| -> Vec<f64> { (0..n).map(|i| comp[i * k + j] as f64).collect() };
    let columns: Vec<Vec<f64>> = (0..k).map(col).collect();
    let mut r = vec![f64::NAN; k * k];
    let mut flagged = Vec::new();
    for a in 0..k {
        r[a * k + a] = 1.0;
        for b in (a + 1)..k {
            let v = sf_core::stats::correlation(&columns[a], &columns[b]);
            r[a * k + b] = v;
            r[b * k + a] = v;
            if v.is_finite() && v.abs() > threshold {
                flagged.push(Flag { a, b, r: v });
            }
        }
    }
    flagged.sort_by(|x, y| y.r.abs().total_cmp(&x.r.abs()));
    Ok(Residual { detectors: matrix.detectors.clone(), r, flagged, n })
}

/// Raw and compensated (x, y) pairs of two detectors of the matrix, for the before/after picture.
pub fn preview(sample: &LoadedSample, matrix: &CompInfo, mode: Mode, x: &str, y: &str, max: usize) -> Result<(Vec<(f64, f64)>, Vec<(f64, f64)>), String> {
    let k = matrix.detectors.len();
    let xi = matrix.detectors.iter().position(|d| d == x).ok_or_else(|| format!("{x} is not in the matrix"))?;
    let yi = matrix.detectors.iter().position(|d| d == y).ok_or_else(|| format!("{y} is not in the matrix"))?;
    let (raw, comp) = raw_and_compensated(sample, matrix, mode, max)?;
    let n = raw.len() / k;
    let pts = |v: &[f32]| (0..n).map(|i| (v[i * k + xi] as f64, v[i * k + yi] as f64)).collect();
    Ok((pts(&raw), pts(&comp)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A FITC single-stain-like sample: FITC varies, 15 % of FITC spills into PE, PE has its own noise.
    fn sample() -> LoadedSample {
        let mut ev = Vec::new();
        for i in 0..4000 {
            let fitc = (i % 100) as f32 * 100.0;
            let pe_own = ((i * 37) % 50) as f32;
            ev.extend([fitc, pe_own + 0.15 * fitc]);
        }
        LoadedSample::synthetic("FITC single.fcs", &["FITC-A", "PE-A"], vec![262_144.0; 2], ev)
    }

    fn matrix(s: f64) -> CompInfo {
        CompInfo { detectors: vec!["FITC-A".into(), "PE-A".into()], spill: vec![1.0, s, 0.0, 1.0], source: "test".into() }
    }

    #[test]
    fn the_right_matrix_leaves_no_residual_and_wrong_ones_are_flagged_with_the_right_sign() {
        let s = sample();
        let good = residual(&s, &matrix(0.15), Mode::Standard, RESIDUAL_THRESHOLD).unwrap();
        assert!(good.flagged.is_empty(), "{:?}", good.flagged);
        assert!(good.r[1].abs() < 0.05, "r {}", good.r[1]);
        // nothing applied: the spill is all still there
        let none = residual(&s, &matrix(0.0), Mode::Standard, RESIDUAL_THRESHOLD).unwrap();
        assert_eq!(none.flagged.len(), 1);
        assert_eq!(none.flagged[0].verdict(), "under-compensated");
        // too much removed
        let over = residual(&s, &matrix(0.30), Mode::Standard, RESIDUAL_THRESHOLD).unwrap();
        assert_eq!(over.flagged[0].verdict(), "over-compensated");
        assert_eq!(good.n, 4000);
    }

    #[test]
    fn the_preview_shows_raw_and_compensated_values_of_the_two_detectors() {
        let s = sample();
        let (raw, comp) = preview(&s, &matrix(0.15), Mode::Standard, "FITC-A", "PE-A", 1000).unwrap();
        assert_eq!((raw.len(), comp.len()), (1000, 1000), "thinned evenly to the limit");
        // raw PE carries 15 % of FITC; compensated PE is back to its own value
        for ((rx, ry), (cx, cy)) in raw.iter().zip(&comp) {
            assert!((rx - cx).abs() < 1e-3);
            assert!((cy - (ry - 0.15 * rx)).abs() < 1e-2, "{cy} vs {}", ry - 0.15 * rx);
        }
        assert!(preview(&s, &matrix(0.15), Mode::Standard, "FITC-A", "APC-A", 10).is_err());
    }
}
