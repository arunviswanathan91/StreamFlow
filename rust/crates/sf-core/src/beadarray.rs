//! Cytometric bead arrays: concentrations read off a standard curve.
//!
//! Each capture bead is one analyte; its reporter median over a dilution series of the standard is the curve, and an
//! unknown's median is turned back into a concentration.
//!
//! * The 4- or 5-parameter log-logistic curve ([`crate::dose`]) is fitted to log10 of the median: a bead median's
//!   error is a share of its size, so on the raw scale the top standards alone would decide the curve.
//! * Every standard is read back off the curve. Its recovery, `100 x read back / nominal`, says where the curve can
//!   be trusted: the quantitative range is the longest run of neighbouring standards that recover 80 to 120 %
//!   (75 to 125 % at the run's lowest standard), the accuracy the FDA's Bioanalytical Method Validation guidance
//!   (2018) asks of ligand-binding assays.
//! * The detection limit is the concentration at the mean of the zero-standard medians plus 2 SD.
//! * An unknown's confidence interval comes from the delta method on ln(concentration): the curve's covariance plus
//!   the residual scatter of one measurement.

use crate::distrib::t_ppf;
use crate::dose::{fit_dose_response, predict, DoseFit, DoseModel};

/// The dose at which the curve takes the value `y`, or `None` when `y` is on or beyond a plateau.
pub fn inverse(model: DoseModel, p: &[f64], y: f64) -> Option<f64> {
    let (b, c, d, e) = (p[0], p[1], p[2], p[3]);
    let g = if model == DoseModel::Ll5 { p[4] } else { 1.0 };
    let share = (y - c) / (d - c);
    if !(share > 0.0 && share < 1.0) {
        return None;
    }
    let x = e * (share.powf(-1.0 / g) - 1.0).powf(1.0 / b);
    (x.is_finite() && x > 0.0).then_some(x)
}

/// One level of the standard: replicates of a concentration together.
#[derive(Debug, Clone, PartialEq)]
pub struct Level {
    pub conc: f64,
    pub n: usize,
    /// Geometric mean of the replicates' medians.
    pub mfi: f64,
    /// The concentration the curve gives for `mfi` (`None` beyond a plateau).
    pub back: Option<f64>,
    /// 100 x back / conc.
    pub recovery: Option<f64>,
    /// Inside the quantitative range.
    pub in_range: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// Inside the quantitative range.
    InRange,
    /// On the curve, but outside the range where the standards read back right.
    BelowRange,
    AboveRange,
    /// On or beyond the curve's lower or upper plateau: no concentration.
    OffLow,
    OffHigh,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    pub place: Place,
    pub conc: Option<f64>,
    /// Confidence interval of `conc` at the curve's level.
    pub ci: Option<(f64, f64)>,
}

/// Zero standards needed for a detection limit: the SD of two near-equal tubes can come out as almost nothing.
pub const MIN_BLANKS: usize = 3;

#[derive(Debug, Clone)]
pub struct Curve {
    /// Fitted to log10 of the medians.
    pub fit: DoseFit,
    pub levels: Vec<Level>,
    /// Lowest and highest standard of the quantitative range.
    pub range: Option<(f64, f64)>,
    /// Mean + 2 SD of the zero standards' medians, with the number of them; needs [`MIN_BLANKS`].
    pub blank_limit: Option<(f64, usize)>,
    /// The concentration at `blank_limit`.
    pub lod: Option<f64>,
    pub notes: Vec<String>,
    /// Whether the medians rise with concentration.
    rising: bool,
    level: f64,
}

/// Fit the standard curve of one analyte. `conc` 0 is a zero standard (blank); `mfi` are bead medians.
pub fn standard_curve(conc: &[f64], mfi: &[f64], model: DoseModel, level: f64) -> Result<Curve, String> {
    if conc.len() != mfi.len() {
        return Err("one median per standard".into());
    }
    if let Some(i) = mfi.iter().position(|v| !(v.is_finite() && *v > 0.0)) {
        return Err(format!("the standard at {} has the median {}: a median must be above 0 for a curve on the log scale", conc[i], mfi[i]));
    }
    let y: Vec<f64> = mfi.iter().map(|v| v.log10()).collect();
    let fit = fit_dose_response(conc, &y, model, level)?;
    let mut notes = Vec::new();
    if !fit.converged {
        notes.push("the fitter stopped before converging: treat the concentrations with care".to_string());
    }

    let mut doses: Vec<f64> = conc.iter().copied().filter(|&c| c > 0.0).collect();
    doses.sort_by(f64::total_cmp);
    doses.dedup();
    let mut levels: Vec<Level> = doses
        .iter()
        .map(|&c| {
            let v: Vec<f64> = conc.iter().zip(&y).filter(|(x, _)| **x == c).map(|(_, y)| *y).collect();
            let m = v.iter().sum::<f64>() / v.len() as f64;
            let back = inverse(model, &fit.params, m);
            Level { conc: c, n: v.len(), mfi: 10f64.powf(m), back, recovery: back.map(|b| 100.0 * b / c), in_range: false }
        })
        .collect();
    let (first, last) = (doses[0], doses[doses.len() - 1]);
    let rising = predict(model, &fit.params, last) > predict(model, &fit.params, first);
    if !rising {
        notes.push("the medians fall as the concentration rises (a competitive assay, or the standards are in the wrong order)".to_string());
    }
    // the hook effect: past saturation the medians turn back, and a curve that only rises cannot follow them
    let k = levels.len();
    let turned = |a: f64, b: f64| if rising { b < 0.9 * a } else { b > a / 0.9 };
    if turned(levels[k - 2].mfi, levels[k - 1].mfi) {
        notes.push(format!("the highest standard ({}) is past the turn of the curve (hook effect?): leave it out and fit again", last));
    }

    // the longest run of neighbouring standards that read back right; its lowest may be a little further off
    let ok = |i: usize, tol: f64| levels[i].recovery.is_some_and(|r| (r - 100.0).abs() <= tol);
    let mut best: Option<(usize, usize)> = None;
    for i in 0..k {
        if !ok(i, 25.0) {
            continue;
        }
        let mut j = i;
        while j + 1 < k && ok(j + 1, 20.0) {
            j += 1;
        }
        if j > i && best.is_none_or(|(a, b)| j - i > b - a) {
            best = Some((i, j));
        }
    }
    if let Some((a, b)) = best {
        levels[a..=b].iter_mut().for_each(|l| l.in_range = true);
    } else {
        notes.push("no two neighbouring standards read back within 20 % of their concentration: the curve has no quantitative range".to_string());
    }
    let range = best.map(|(a, b)| (doses[a], doses[b]));

    let blanks: Vec<f64> = conc.iter().zip(mfi).filter(|(c, _)| **c == 0.0).map(|(_, m)| *m).collect();
    let mut blank_limit = None;
    let mut lod = None;
    if blanks.len() >= MIN_BLANKS {
        let m = blanks.iter().sum::<f64>() / blanks.len() as f64;
        let sd = (blanks.iter().map(|v| (v - m).powi(2)).sum::<f64>() / (blanks.len() - 1) as f64).sqrt();
        let limit = m + 2.0 * sd;
        blank_limit = Some((limit, blanks.len()));
        lod = inverse(model, &fit.params, limit.log10());
        if lod.is_some_and(|l| l < first) {
            notes.push("the detection limit lies below the lowest standard, where the curve is extrapolated: a guide, not a measured limit".to_string());
        }
        if lod.is_none() {
            notes.push("the blank limit lies on the curve's plateau, so it gives no detection limit".to_string());
        }
    }
    Ok(Curve { fit, levels, range, blank_limit, lod, notes, rising, level })
}

impl Curve {
    /// The concentration of an unknown with the bead median `mfi`.
    pub fn read(&self, mfi: f64) -> Reading {
        let (model, p) = (self.fit.model, &self.fit.params);
        let off = |low: bool| Reading { place: if low { Place::OffLow } else { Place::OffHigh }, conc: None, ci: None };
        if !(mfi.is_finite() && mfi > 0.0) {
            return off(self.rising);
        }
        let y = mfi.log10();
        let Some(x) = inverse(model, p, y) else {
            // which plateau: compare with the middle of the curve
            let below = y < 0.5 * (p[1] + p[2]);
            return off(below == self.rising);
        };
        let place = match self.range {
            Some((lo, _)) if x < lo => Place::BelowRange,
            Some((_, hi)) if x > hi => Place::AboveRange,
            Some(_) => Place::InRange,
            None if x < self.fit.ec50 => Place::BelowRange,
            None => Place::AboveRange,
        };
        Reading { place, conc: Some(x), ci: self.interval(y, x) }
    }

    /// exp(ln x +- t se), with se from the curve's covariance and one measurement's residual scatter.
    fn interval(&self, y: f64, x: f64) -> Option<(f64, f64)> {
        let (model, p) = (self.fit.model, &self.fit.params);
        let k = p.len();
        let ln_at = |q: &[f64], y: f64| inverse(model, q, y).map(f64::ln);
        let mut grad = vec![0.0; k];
        for j in 0..k {
            let h = 1e-6 * p[j].abs().max(1e-6);
            let (mut up, mut dn) = (p.clone(), p.clone());
            up[j] += h;
            dn[j] -= h;
            grad[j] = (ln_at(&up, y)? - ln_at(&dn, y)?) / (2.0 * h);
        }
        let h = 1e-6 * y.abs().max(1e-6);
        let dy = (ln_at(p, y + h)? - ln_at(p, y - h)?) / (2.0 * h);
        let curve: f64 = (0..k).map(|a| (0..k).map(|b| grad[a] * self.fit.cov[a * k + b] * grad[b]).sum::<f64>()).sum();
        let se = (curve.max(0.0) + (dy * self.fit.residual_sd).powi(2)).sqrt();
        let t = t_ppf(0.5 + self.level / 2.0, self.fit.df as f64);
        let (lo, hi) = ((x.ln() - t * se).exp(), (x.ln() + t * se).exp());
        (lo.is_finite() && hi.is_finite()).then_some((lo, hi))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONC: [f64; 21] = [0.0, 0.0, 0.0, 20.0, 40.0, 80.0, 156.0, 312.0, 625.0, 1250.0, 2500.0, 5000.0, 20.0, 40.0, 80.0, 156.0, 312.0, 625.0, 1250.0, 2500.0, 5000.0];
    const MFI: [f64; 21] = [11.2, 12.1, 10.7, 21.5, 33.9, 61.0, 118.0, 246.0, 540.0, 1190.0, 2480.0, 4630.0, 20.4, 35.6, 58.2, 125.0, 236.0, 561.0, 1130.0, 2590.0, 4480.0];

    fn close(a: f64, b: f64, rel: f64) -> bool {
        (a - b).abs() <= rel * b.abs()
    }

    #[test]
    fn curve_recoveries_and_unknowns_match_the_scipy_reference() {
        // tools/gen_beadarray_reference.py (curve_fit on log10, a root finder for the inverse)
        let c = standard_curve(&CONC, &MFI, DoseModel::Ll4, 0.95).unwrap();
        for (got, want) in c.fit.params.iter().zip([0.66797848, 4.19657794, 1.04064454, 490.43519109]) {
            assert!(close(*got, want, 2e-4), "{:?}", c.fit.params);
        }
        assert!(close(c.fit.residual_sd, 0.0302423427, 1e-5));
        let want = [75.1784, 100.7084, 102.7722, 109.4353, 99.9773, 98.9675, 93.5870, 100.6557, 104.7456];
        for (l, w) in c.levels.iter().zip(want) {
            assert!(l.n == 2 && l.in_range && close(l.recovery.unwrap(), w, 2e-4), "{l:?} {w}");
        }
        assert_eq!(c.range, Some((20.0, 5000.0)));
        assert!(close(c.blank_limit.unwrap().0, 12.75225311, 1e-8) && close(c.lod.unwrap(), 1.510668, 2e-3), "{:?}", c.lod);
        assert!(c.notes.iter().any(|n| n.contains("extrapolated")), "{:?}", c.notes);
        let r = c.read(300.0);
        let ci = r.ci.unwrap();
        assert!(r.place == Place::InRange && close(r.conc.unwrap(), 374.690510, 1e-4) && close(ci.0, 328.799110, 1e-3) && close(ci.1, 426.987099, 1e-3), "{r:?}");
        let ci = c.read(25.0).ci.unwrap();
        assert!(close(ci.0, 16.279262, 2e-3) && close(ci.1, 31.119850, 2e-3), "{ci:?}");
    }

    #[test]
    fn a_reading_outside_the_curve_never_becomes_a_number_in_range() {
        let c = standard_curve(&CONC, &MFI, DoseModel::Ll4, 0.95).unwrap();
        assert_eq!((c.read(5.0).place, c.read(5.0).conc), (Place::OffLow, None));
        assert_eq!((c.read(1e6).place, c.read(1e6).conc), (Place::OffHigh, None));
        assert_eq!(c.read(-3.0).place, Place::OffLow);
        assert_eq!(c.read(14.0).place, Place::BelowRange);
        assert_eq!(c.read(9000.0).place, Place::AboveRange);
    }

    #[test]
    fn a_hook_effect_and_unusable_standards_are_said() {
        let (mut conc, mut mfi) = (CONC.to_vec(), MFI.to_vec());
        conc.push(10_000.0);
        mfi.push(1500.0);
        let c = standard_curve(&conc, &mfi, DoseModel::Ll4, 0.95).unwrap();
        assert!(c.notes.iter().any(|n| n.contains("hook")), "{:?}", c.notes);
        assert!(standard_curve(&[1.0, 2.0], &[1.0], DoseModel::Ll4, 0.95).is_err());
        mfi[4] = -2.0;
        assert!(standard_curve(&conc, &mfi, DoseModel::Ll4, 0.95).unwrap_err().contains("above 0"));
        // one or two blanks give no limit: the SD of two near-equal tubes can be anything
        for k in [1, 2] {
            let c = standard_curve(&CONC[k..], &MFI[k..], DoseModel::Ll4, 0.95).unwrap();
            assert!(c.blank_limit.is_none() && c.lod.is_none());
        }
    }

    #[test]
    fn the_inverse_undoes_the_curve_for_both_models_and_directions() {
        for (m, p) in [(DoseModel::Ll4, vec![0.9, 4.0, 1.0, 300.0]), (DoseModel::Ll5, vec![-1.2, 1.0, 4.0, 300.0, 0.6]), (DoseModel::Ll5, vec![1.1, 0.5, 3.0, 50.0, 1.8])] {
            for x in [0.5, 20.0, 300.0, 9000.0] {
                assert!(close(inverse(m, &p, predict(m, &p, x)).unwrap(), x, 1e-9), "{m:?} {x}");
            }
        }
    }
}
