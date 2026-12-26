//! Panel-design maths: predicted dye signatures from an instrument model, diagnostics of any signature
//! matrix, predicted unmixing spread, and marker-to-dye assignment.
//!
//! Layout here is **detectors x dyes** (`d x f`, row-major: `m[det * f + dye]`), the usual orientation of a
//! mixing matrix in the panel-design literature. [`crate::spectral`] stores signatures the other way round
//! (`f x d`, one dye per row); [`crate::linalg::transpose`] converts.
//!
//! No dye database is shipped: spectra come from the caller (a user's files or measured single-stain
//! controls), so nothing here carries a third party's licence.
//!
//! Sources (methods only, written from the publications):
//! * WLS unmixing and its covariance: Novo, Gregori & Rajwa, "Generalized unmixing model for multispectral
//!   flow cytometry utilizing nonsquare compensation matrices", Cytometry A 83:508-520, 2013.
//! * Spillover spreading as added SD per square root of the spilling signal: Nguyen, Perfetto, Mahnke,
//!   Chattopadhyay & Roederer, "Quantifying spillover spreading for comparing instrument performance and
//!   aiding in multicolor panel design", Cytometry A 83:306-315, 2013.
//! * Effective rank: Roy & Vetterli, "The effective rank: a measure of effective dimensionality", EUSIPCO 2007.
//! * A-, D-, E-optimality: the classical optimal-design criteria on the information matrix `M^T W M`
//!   (e.g. Pukelsheim, Optimal Design of Experiments, 1993).
//! * Assignment: Kuhn's Hungarian method (Kuhn 1955; Munkres 1957) in its O(n^3) shortest-augmenting-path
//!   form with potentials, and simulated annealing (Kirkpatrick, Gelatt & Vecchi, Science 1983).

use crate::rng::Rng;
use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub struct PanelError(pub String);

impl fmt::Display for PanelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for PanelError {}

fn fail<T>(m: impl Into<String>) -> Result<T, PanelError> {
    Err(PanelError(m.into()))
}

// ---- instrument model ---------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct Laser {
    pub name: String,
    pub wavelength_nm: f64,
    /// Used only when EVERY laser has a power: signal scales with power, so a dye's detectors on a weaker
    /// laser get proportionally less. With any power missing, all lasers count as equal.
    pub power_mw: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Transmission {
    /// Ideal band-pass: transmission 1 from `centre - bandwidth/2` to `centre + bandwidth/2`, 0 elsewhere.
    TopHat { centre_nm: f64, bandwidth_nm: f64 },
    /// A measured curve `(nm, fraction)`, linearly interpolated, 0 outside the sampled range.
    Sampled(Vec<(f64, f64)>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Detector {
    pub name: String,
    /// Index into [`Instrument::lasers`] of the laser this detector's pinhole collects from.
    pub laser: usize,
    pub filter: Transmission,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Instrument {
    pub lasers: Vec<Laser>,
    pub detectors: Vec<Detector>,
}

/// A dye's spectra as `(nm, value)` samples, supplied by the caller. Negative values (baseline noise in a
/// measured spectrum) are read as 0. Points outside the sampled range are 0.
#[derive(Debug, Clone, PartialEq)]
pub struct DyeSpectrum {
    pub name: String,
    pub excitation: Vec<(f64, f64)>,
    pub emission: Vec<(f64, f64)>,
    /// Relative brightness (extinction x quantum yield, or a measured stain index); 1 when `None`.
    pub brightness: Option<f64>,
}

/// Detector signatures PREDICTED from spectra and a filter model. They describe where a dye should land,
/// not what a real instrument measured: never use them as spillover values for compensation or unmixing
/// real data. Use [`diagnose`] on them, then replace them by signatures from single-stain controls.
#[derive(Debug, Clone, PartialEq)]
pub struct PredictedSignatures {
    pub detectors: Vec<String>,
    pub dyes: Vec<String>,
    /// `d x f`, each dye's column scaled so its brightest detector is 1.
    pub matrix: Vec<f64>,
    /// Each dye's unscaled peak relative to the brightest dye's (brightness, excitation and laser power
    /// included), so the scaling to 1 does not hide which dye is brighter.
    pub relative_brightness: Vec<f64>,
    /// `lasers x f`: excitation of each dye at each laser line (interpolated).
    pub excitation: Vec<f64>,
    /// `d x f`: fraction of each dye's emission passed by each detector's filter.
    pub filter_fraction: Vec<f64>,
    pub notes: Vec<String>,
}

/// Validated, sorted copy of a sampled curve (negatives read as 0).
fn curve(points: &[(f64, f64)], what: &str) -> Result<(Vec<f64>, Vec<f64>), PanelError> {
    if points.len() < 2 {
        return fail(format!("{what} needs at least two (nm, value) points"));
    }
    if points.iter().any(|(x, y)| !x.is_finite() || !y.is_finite()) {
        return fail(format!("{what} contains a value that is not a number"));
    }
    let mut p = points.to_vec();
    p.sort_by(|a, b| a.0.total_cmp(&b.0));
    if p.windows(2).any(|w| w[0].0 == w[1].0) {
        return fail(format!("{what} gives two values for the same wavelength"));
    }
    Ok((p.iter().map(|q| q.0).collect(), p.iter().map(|q| q.1.max(0.0)).collect()))
}

/// Linear interpolation, 0 outside `[xs[0], xs[last]]` (as `numpy.interp(x, xs, ys, left=0, right=0)`).
fn interp(x: f64, xs: &[f64], ys: &[f64]) -> f64 {
    let n = xs.len();
    if n == 0 || x < xs[0] || x > xs[n - 1] {
        return 0.0;
    }
    // first index with xs[i] > x
    let hi = xs.partition_point(|&v| v <= x);
    if hi == n {
        return ys[n - 1];
    }
    let lo = hi - 1;
    let t = (x - xs[lo]) / (xs[hi] - xs[lo]);
    ys[lo] + t * (ys[hi] - ys[lo])
}

fn trapezoid(x: &[f64], y: &[f64]) -> f64 {
    x.windows(2).zip(y.windows(2)).map(|(a, b)| (a[1] - a[0]) * (b[0] + b[1]) / 2.0).sum()
}

/// Sorted union of two sorted grids, exact duplicates removed (as `numpy.union1d`).
fn union(a: &[f64], b: &[f64]) -> Vec<f64> {
    let mut g: Vec<f64> = a.iter().chain(b).copied().collect();
    g.sort_by(f64::total_cmp);
    g.dedup();
    g
}

/// Fraction of the emission `(ex, ey)` that the filter passes: `int S T / int S` by the trapezoid rule on
/// the union of the emission samples and the filter's breakpoints, both linearly interpolated, so a narrow
/// filter between two emission samples is still integrated over its own edges.
fn filter_fraction(ex: &[f64], ey: &[f64], filter: &Transmission, total: f64) -> Result<f64, PanelError> {
    if total <= 0.0 {
        return Ok(0.0);
    }
    let pass = match filter {
        Transmission::TopHat { centre_nm, bandwidth_nm } => {
            if !(centre_nm.is_finite() && bandwidth_nm.is_finite() && *bandwidth_nm > 0.0) {
                return fail("a band-pass filter needs a finite centre and a positive bandwidth");
            }
            let (lo, hi) = (centre_nm - bandwidth_nm / 2.0, centre_nm + bandwidth_nm / 2.0);
            let inside: Vec<f64> = ex.iter().copied().filter(|&x| x > lo && x < hi).collect();
            let g = union(&inside, &[lo, hi]);
            let s: Vec<f64> = g.iter().map(|&x| interp(x, ex, ey)).collect();
            trapezoid(&g, &s)
        }
        Transmission::Sampled(points) => {
            let (tx, ty) = curve(points, "a filter transmission curve")?;
            let g = union(ex, &tx);
            let s: Vec<f64> = g.iter().map(|&x| interp(x, ex, ey) * interp(x, &tx, &ty)).collect();
            trapezoid(&g, &s)
        }
    };
    Ok(pass / total)
}

/// Predicted detector signature of every dye: `E[laser(d), j] * F[d, j] * power(laser(d)) * brightness_j`,
/// with `E` the excitation at the laser line and `F` the fraction of emission through the detector's
/// filter; each column then scaled to peak 1.
pub fn predict_signatures(instrument: &Instrument, dyes: &[DyeSpectrum]) -> Result<PredictedSignatures, PanelError> {
    let (nl, nd, nf) = (instrument.lasers.len(), instrument.detectors.len(), dyes.len());
    if nl == 0 || nd == 0 || nf == 0 {
        return fail("the instrument needs at least one laser and one detector, and at least one dye is needed");
    }
    for l in &instrument.lasers {
        if !(l.wavelength_nm.is_finite() && l.wavelength_nm > 0.0) {
            return fail(format!("laser {:?} has no valid wavelength", l.name));
        }
        if let Some(p) = l.power_mw {
            if !(p.is_finite() && p > 0.0) {
                return fail(format!("laser {:?} has a power that is not a positive number", l.name));
            }
        }
    }
    let mut notes = vec!["These signatures are PREDICTED from spectra and filter shapes, not measured; confirm them with single-stain controls before relying on them.".to_string()];
    let powers: Vec<f64> = if instrument.lasers.iter().all(|l| l.power_mw.is_some()) {
        let top = instrument.lasers.iter().map(|l| l.power_mw.unwrap_or(1.0)).fold(0.0, f64::max);
        instrument.lasers.iter().map(|l| l.power_mw.unwrap_or(1.0) / top).collect()
    } else {
        if instrument.lasers.iter().any(|l| l.power_mw.is_some()) {
            notes.push("Some lasers have a power and some do not, so laser power was ignored (all lasers count as equal).".into());
        }
        vec![1.0; nl]
    };
    for det in &instrument.detectors {
        if det.laser >= nl {
            return fail(format!("detector {:?} refers to laser {} but the instrument has {nl}", det.name, det.laser));
        }
    }
    let mut excitation = vec![0.0; nl * nf];
    let mut filter_frac = vec![0.0; nd * nf];
    let mut raw = vec![0.0; nd * nf];
    for (j, dye) in dyes.iter().enumerate() {
        let (xx, xy) = curve(&dye.excitation, &format!("the excitation spectrum of {:?}", dye.name))?;
        let (ex, ey) = curve(&dye.emission, &format!("the emission spectrum of {:?}", dye.name))?;
        let bright = dye.brightness.unwrap_or(1.0);
        if !(bright.is_finite() && bright > 0.0) {
            return fail(format!("the brightness of {:?} must be a positive number", dye.name));
        }
        for (l, laser) in instrument.lasers.iter().enumerate() {
            excitation[l * nf + j] = interp(laser.wavelength_nm, &xx, &xy);
        }
        let total = trapezoid(&ex, &ey);
        if !(total > 0.0) {
            return fail(format!("the emission spectrum of {:?} is zero everywhere", dye.name));
        }
        for (d, det) in instrument.detectors.iter().enumerate() {
            let frac = filter_fraction(&ex, &ey, &det.filter, total)?;
            filter_frac[d * nf + j] = frac;
            raw[d * nf + j] = excitation[det.laser * nf + j] * frac * powers[det.laser] * bright;
        }
    }
    let peaks: Vec<f64> = (0..nf).map(|j| (0..nd).map(|d| raw[d * nf + j]).fold(0.0, f64::max)).collect();
    if let Some(j) = (0..nf).find(|&j| !(peaks[j] > 0.0)) {
        return fail(format!(
            "{:?} gives no signal in any detector: its excitation is zero at every laser line or its emission misses every filter",
            dyes[j].name
        ));
    }
    let top = peaks.iter().cloned().fold(0.0, f64::max);
    let matrix = (0..nd * nf).map(|idx| raw[idx] / peaks[idx % nf]).collect();
    Ok(PredictedSignatures {
        detectors: instrument.detectors.iter().map(|d| d.name.clone()).collect(),
        dyes: dyes.iter().map(|d| d.name.clone()).collect(),
        matrix,
        relative_brightness: peaks.iter().map(|p| p / top).collect(),
        excitation,
        filter_fraction: filter_frac,
        notes,
    })
}

// ---- SVD ----------------------------------------------------------------------------------------------

/// Thin SVD of a tall `r x c` matrix (`r >= c`) by one-sided Jacobi (Hestenes): `A = U diag(s) V^T`,
/// singular values descending. Returns `(U r x c, s, V c x c)`. One-sided Jacobi gives every singular value
/// to high RELATIVE accuracy, the small ones included, which is what condition numbers and inverse Gram
/// matrices of near-collinear signatures need. ([`crate::linalg::singular_values`] is the same iteration
/// without the vectors.)
pub fn svd(a: &[f64], r: usize, c: usize) -> Result<(Vec<f64>, Vec<f64>, Vec<f64>), PanelError> {
    if a.len() != r * c || r < c || c == 0 {
        return fail(format!("the SVD needs a tall matrix (rows >= columns > 0); got {r} x {c} with {} values", a.len()));
    }
    if a.iter().any(|v| !v.is_finite()) {
        return fail("the matrix contains a value that is not a number");
    }
    let mut cols: Vec<Vec<f64>> = (0..c).map(|j| (0..r).map(|i| a[i * c + j]).collect()).collect();
    let mut v: Vec<Vec<f64>> = (0..c).map(|j| (0..c).map(|i| if i == j { 1.0 } else { 0.0 }).collect()).collect();
    for _sweep in 0..80 {
        let mut rotated = false;
        for p in 0..c {
            for q in p + 1..c {
                let (mut alpha, mut beta, mut gamma) = (0.0, 0.0, 0.0);
                for i in 0..r {
                    alpha += cols[p][i] * cols[p][i];
                    beta += cols[q][i] * cols[q][i];
                    gamma += cols[p][i] * cols[q][i];
                }
                if gamma == 0.0 || gamma.abs() <= 1e-15 * (alpha * beta).sqrt() {
                    continue;
                }
                rotated = true;
                let zeta = (beta - alpha) / (2.0 * gamma);
                let t = if zeta == 0.0 { 1.0 } else { zeta.signum() / (zeta.abs() + (1.0 + zeta * zeta).sqrt()) };
                let cs = 1.0 / (1.0 + t * t).sqrt();
                let sn = cs * t;
                for i in 0..r {
                    let (x, y) = (cols[p][i], cols[q][i]);
                    cols[p][i] = cs * x - sn * y;
                    cols[q][i] = sn * x + cs * y;
                }
                for i in 0..c {
                    let (x, y) = (v[p][i], v[q][i]);
                    v[p][i] = cs * x - sn * y;
                    v[q][i] = sn * x + cs * y;
                }
            }
        }
        if !rotated {
            break;
        }
    }
    let norms: Vec<f64> = cols.iter().map(|col| col.iter().map(|x| x * x).sum::<f64>().sqrt()).collect();
    let mut order: Vec<usize> = (0..c).collect();
    order.sort_by(|&x, &y| norms[y].total_cmp(&norms[x]));
    let s: Vec<f64> = order.iter().map(|&j| norms[j]).collect();
    let mut u = vec![0.0; r * c];
    let mut vm = vec![0.0; c * c];
    for (new, &old) in order.iter().enumerate() {
        for i in 0..r {
            u[i * c + new] = if norms[old] > 0.0 { cols[old][i] / norms[old] } else { 0.0 };
        }
        for i in 0..c {
            vm[i * c + new] = v[old][i];
        }
    }
    Ok((u, s, vm))
}

/// A singular value this small relative to the largest is treated as zero (numpy's `matrix_rank` rule).
fn rank_tol(s: &[f64], r: usize, c: usize) -> f64 {
    s.first().copied().unwrap_or(0.0) * r.max(c) as f64 * f64::EPSILON
}

fn check_matrix(m: &[f64], d: usize, f: usize) -> Result<(), PanelError> {
    if m.len() != d * f || d == 0 || f == 0 {
        return fail(format!("the signature matrix has {} values, not {d} detectors x {f} dyes", m.len()));
    }
    if d < f {
        return fail(format!("{f} dyes on {d} detectors: a panel needs at least as many detectors as dyes to be unmixed"));
    }
    if m.iter().any(|v| !v.is_finite()) {
        return fail("the signature matrix contains a value that is not a number");
    }
    Ok(())
}

/// `sqrt(W) M` for `W = diag(1 / variance)`.
fn weighted(m: &[f64], d: usize, f: usize, variance: Option<&[f64]>) -> Result<Vec<f64>, PanelError> {
    match variance {
        None => Ok(m.to_vec()),
        Some(var) => {
            if var.len() != d {
                return fail(format!("{} detector variances for {d} detectors", var.len()));
            }
            if var.iter().any(|v| !(v.is_finite() && *v > 0.0)) {
                return fail("every detector variance must be a positive number");
            }
            Ok((0..d * f).map(|idx| m[idx] / var[idx / f].sqrt()).collect())
        }
    }
}

// ---- diagnostics --------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct Diagnostics {
    /// `f x f` cosine similarity of the dye columns (1 = identical shape).
    pub cosine: Vec<f64>,
    /// Singular values of `M`, descending.
    pub singular_values: Vec<f64>,
    /// 2-norm condition number of `M` (largest / smallest singular value; infinite when one is 0).
    pub condition: f64,
    /// Effective rank of `M` (Roy & Vetterli 2007): `exp(-sum p_k ln p_k)`, `p_k = s_k / sum s`. Between 1 and
    /// `f`; well below `f` means some dyes add little independent information.
    pub effective_rank: f64,
    /// Per dye: `[(M^T W M)^-1]_jj * (M^T W M)_jj`. 1 for a dye orthogonal to all others; the factor by which
    /// the others inflate the variance of its unmixed amount (the uncentred variance inflation factor,
    /// `1 / (1 - R_j^2)` with `R_j` the cosine between dye `j` and its best fit from the others; the square of
    /// [`crate::spectral::Qc::collinearity`] when `W = I`). Infinite when the set is singular.
    pub vif: Vec<f64>,
    /// `trace((M^T W M)^-1)`: total unmixing variance per unit detector noise (smaller is better).
    pub a_optimality: f64,
    /// `ln det(M^T W M)` (larger is better; minus infinity when singular).
    pub d_optimality: f64,
    /// Smallest eigenvalue of `M^T W M` (larger is better): the worst direction's information.
    pub e_optimality: f64,
    pub notes: Vec<String>,
}

fn dye_name(names: Option<&[String]>, j: usize) -> String {
    names.and_then(|n| n.get(j)).cloned().unwrap_or_else(|| format!("dye {}", j + 1))
}

/// Diagnostics of a signature matrix `m` (`d x f`, predicted or measured). `detector_variance` sets
/// `W = diag(1 / variance)` for the VIF and optimality criteria (`None`: `W = I`, the OLS view); singular
/// values, condition and effective rank are always those of `M` itself.
pub fn diagnose(m: &[f64], d: usize, f: usize, detector_variance: Option<&[f64]>, names: Option<&[String]>) -> Result<Diagnostics, PanelError> {
    check_matrix(m, d, f)?;
    let col_norm: Vec<f64> = (0..f).map(|j| (0..d).map(|i| m[i * f + j].powi(2)).sum::<f64>().sqrt()).collect();
    let mut cosine = vec![0.0; f * f];
    for a in 0..f {
        for b in 0..f {
            let dot: f64 = (0..d).map(|i| m[i * f + a] * m[i * f + b]).sum();
            cosine[a * f + b] = if col_norm[a] > 0.0 && col_norm[b] > 0.0 { dot / (col_norm[a] * col_norm[b]) } else { 0.0 };
        }
    }
    let (_, s, _) = svd(m, d, f)?;
    let smin = *s.last().unwrap_or(&0.0);
    let condition = if smin > 0.0 { s[0] / smin } else { f64::INFINITY };
    let total: f64 = s.iter().sum();
    let effective_rank = if total > 0.0 {
        (-s.iter().map(|&x| x / total).filter(|&p| p > 0.0).map(|p| p * p.ln()).sum::<f64>()).exp()
    } else {
        0.0
    };
    // information matrix G = A^T A with A = sqrt(W) M; from A's SVD, G^-1 = V diag(1/s^2) V^T without forming
    // G (forming it squares the condition number)
    let a = weighted(m, d, f, detector_variance)?;
    let (_, sa, va) = svd(&a, d, f)?;
    let singular = sa.last().map_or(true, |&x| x <= rank_tol(&sa, d, f));
    let gdiag: Vec<f64> = (0..f).map(|j| (0..d).map(|i| a[i * f + j].powi(2)).sum()).collect();
    let (vif, a_opt, d_opt) = if singular {
        (vec![f64::INFINITY; f], f64::INFINITY, f64::NEG_INFINITY)
    } else {
        let ginv_diag: Vec<f64> = (0..f).map(|j| (0..f).map(|k| va[j * f + k].powi(2) / sa[k].powi(2)).sum()).collect();
        (
            (0..f).map(|j| ginv_diag[j] * gdiag[j]).collect(),
            sa.iter().map(|x| 1.0 / (x * x)).sum(),
            sa.iter().map(|x| 2.0 * x.ln()).sum(),
        )
    };
    let e_opt = sa.last().map_or(0.0, |x| x * x);
    let mut notes = Vec::new();
    for a in 0..f {
        for b in a + 1..f {
            let c = cosine[a * f + b];
            if c >= 0.98 {
                notes.push(format!("{} and {} have almost the same spectrum (cosine {c:.3}); unmixing will spread one into the other badly.", dye_name(names, a), dye_name(names, b)));
            } else if c >= 0.9 {
                notes.push(format!("{} and {} are similar (cosine {c:.3}); avoid putting co-expressed markers on them.", dye_name(names, a), dye_name(names, b)));
            }
        }
    }
    if singular {
        notes.push("The signature set is singular: at least one dye is a combination of the others and cannot be unmixed.".into());
    } else {
        if condition > 1000.0 {
            notes.push(format!("Condition number {condition:.0}: the set is close to unmixable; expect strong spreading."));
        }
        let worst = (0..f).max_by(|&x, &y| vif[x].total_cmp(&vif[y])).unwrap_or(0);
        if vif[worst] > 10.0 {
            notes.push(format!("{} has the worst variance inflation ({:.1}x): the other dyes explain most of its spectrum.", dye_name(names, worst), vif[worst]));
        }
    }
    Ok(Diagnostics { cosine, singular_values: s, condition, effective_rank, vif, a_optimality: a_opt, d_optimality: d_opt, e_optimality: e_opt, notes })
}

// ---- hotspots -----------------------------------------------------------------------------------------

/// Where a panel spreads, from its signatures alone (Mage, Konecny & Mair, Cytometry A 2026;109(6):436-455,
/// doi:10.1002/cyto.a.70044): `H = sqrt(|(X^T X)^-1|)` with every signature `X_j` scaled to length 1.
#[derive(Debug, Clone, PartialEq)]
pub struct Hotspots {
    /// `f x f`. The diagonal is [`Hotspots::sif`]; a large value off it names the dyes that cause a hotspot together.
    pub matrix: Vec<f64>,
    /// Spreading inflation factor per dye: how many times wider its unmixed amount is than alone on the detectors
    /// (the square root of [`Diagnostics::vif`]). 1 is none; infinite when the set cannot be unmixed.
    pub sif: Vec<f64>,
    /// Per dye, the others it is entangled with (half or more of the way to inseparable), the worst first.
    pub with: Vec<Vec<usize>>,
}

impl Hotspots {
    /// Dye `j`'s factor in the same panel without dye `q`. Dropping a row and column of a matrix changes its inverse by
    /// `inv_jj - inv_jq^2 / inv_qq` (Schur complement), so nothing is solved again.
    pub fn without(&self, j: usize, q: usize) -> f64 {
        let f = self.sif.len();
        if !self.sif[j].is_finite() || !self.sif[q].is_finite() {
            return f64::INFINITY; // the set cannot be unmixed, so its inverse says nothing about the smaller one
        }
        (self.sif[j].powi(2) - self.matrix[j * f + q].powi(4) / self.sif[q].powi(2)).max(1.0).sqrt()
    }
}

/// The paper's rough guide: below 3 of little concern, 3 to 8 to manage in the design, above 8 severe.
pub const SIF_MODERATE: f64 = 3.0;
pub const SIF_SEVERE: f64 = 8.0;

/// `m` is `d x f`, as everywhere in this module.
pub fn hotspots(m: &[f64], d: usize, f: usize) -> Result<Hotspots, PanelError> {
    check_matrix(m, d, f)?;
    let len: Vec<f64> = (0..f).map(|j| (0..d).map(|i| m[i * f + j].powi(2)).sum::<f64>().sqrt()).collect();
    let x: Vec<f64> = (0..d * f).map(|k| if len[k % f] > 0.0 { m[k] / len[k % f] } else { 0.0 }).collect();
    let (_, s, v) = svd(&x, d, f)?;
    if s.last().map_or(true, |&l| l <= rank_tol(&s, d, f)) {
        return Ok(Hotspots { matrix: vec![f64::INFINITY; f * f], sif: vec![f64::INFINITY; f], with: vec![Vec::new(); f] });
    }
    let inv = |a: usize, b: usize| (0..f).map(|k| v[a * f + k] * v[b * f + k] / (s[k] * s[k])).sum::<f64>();
    let matrix: Vec<f64> = (0..f * f).map(|k| inv(k / f, k % f).abs().sqrt()).collect();
    let sif: Vec<f64> = (0..f).map(|j| matrix[j * f + j].max(1.0)).collect();
    let with = (0..f)
        .map(|a| {
            // |inverse_ab| / sqrt(inverse_aa inverse_bb): the correlation of the two unmixed amounts
            let mut w: Vec<(f64, usize)> = (0..f).filter(|&b| b != a).map(|b| (matrix[a * f + b].powi(2) / (sif[a] * sif[b]), b)).filter(|(r, _)| *r >= 0.5).collect();
            w.sort_by(|p, q| q.0.total_cmp(&p.0).then(p.1.cmp(&q.1)));
            w.into_iter().map(|(_, b)| b).collect()
        })
        .collect();
    Ok(Hotspots { matrix, sif, with })
}

// ---- spread prediction --------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Estimator<'a> {
    /// Ordinary least squares, `U = (M^T M)^-1 M^T`.
    Ols,
    /// Weighted least squares with the per-detector variance used as weights, `W = diag(1 / variance)`,
    /// `U = (M^T W M)^-1 M^T W` (Novo, Gregori & Rajwa 2013).
    Wls { detector_variance: &'a [f64] },
}

#[derive(Debug, Clone, PartialEq)]
pub struct SpreadPrediction {
    /// `f x d` unmixing matrix: `abundance = U y`.
    pub unmixing: Vec<f64>,
    /// Predicted variance of each dye's unmixed amount at the given intensities.
    pub variance: Vec<f64>,
    pub sd: Vec<f64>,
    /// `f x f`, row = spilling dye `k`, column = receiving dye `i`: `sqrt(gain * sum_d U_id^2 M_dk)`, the SD
    /// added to dye `i` per square root of dye `k`'s amount (Nguyen et al. 2013's spillover spreading, here
    /// predicted from `M` instead of measured). The diagonal is a dye's own photon noise.
    pub spreading: Vec<f64>,
}

/// Predicted unmixing spread from `M` alone.
///
/// Noise model (Poisson-like, the assumption behind WLS unmixing): detector `d` has variance
/// `background_d + gain * signal_d` with `signal_d = sum_k M_dk a_k` (`a` = `intensities`, each dye's amount in
/// units of its own peak detector, since `M` is peak-scaled). For a fixed linear unmixing `abundance = U y`
/// the covariance is `U Sigma U^T`, so dye `i`'s variance is exactly
/// `sum_d U_id^2 (background_d + gain sum_k M_dk a_k)`: linear in every other dye's intensity, which is why
/// spreading grows with the square root of the spilling signal. When the WLS weights equal the true
/// variance, this reduces to the diagonal of `(M^T Sigma^-1 M)^-1`, the WLS covariance of Novo et al.
///
/// Assumptions: detectors independent; `M` exact (signature errors add a bias that grows with the signal
/// itself, not covered here); no autofluorescence unless it is a column of `M`; no negative signals.
pub fn predict_spread(m: &[f64], d: usize, f: usize, estimator: Estimator, background_variance: &[f64], gain: f64, intensities: &[f64]) -> Result<SpreadPrediction, PanelError> {
    check_matrix(m, d, f)?;
    if background_variance.len() != d || intensities.len() != f {
        return fail(format!("need {d} background variances and {f} intensities (got {} and {})", background_variance.len(), intensities.len()));
    }
    if background_variance.iter().chain(intensities).any(|v| !(v.is_finite() && *v >= 0.0)) || !(gain.is_finite() && gain >= 0.0) {
        return fail("background variances, intensities and the gain must be non-negative numbers");
    }
    let unmixing = unmixing_matrix(m, d, f, estimator)?;
    let signal: Vec<f64> = (0..d).map(|i| (0..f).map(|k| m[i * f + k] * intensities[k]).sum()).collect();
    let var_det: Vec<f64> = (0..d).map(|i| background_variance[i] + gain * signal[i]).collect();
    let variance: Vec<f64> = (0..f).map(|i| (0..d).map(|j| unmixing[i * d + j].powi(2) * var_det[j]).sum()).collect();
    let mut spreading = vec![0.0; f * f];
    for k in 0..f {
        for i in 0..f {
            spreading[k * f + i] = (gain * (0..d).map(|j| unmixing[i * d + j].powi(2) * m[j * f + k]).sum::<f64>()).max(0.0).sqrt();
        }
    }
    Ok(SpreadPrediction { unmixing, sd: variance.iter().map(|v| v.sqrt()).collect(), variance, spreading })
}

/// `U (f x d)` for the estimator, as the pseudo-inverse of `A = sqrt(W) M` from its SVD (`A+ = V S^-1 U_A^T`)
/// times `sqrt(W)`: accurate to the condition number of `M`, not its square.
pub fn unmixing_matrix(m: &[f64], d: usize, f: usize, estimator: Estimator) -> Result<Vec<f64>, PanelError> {
    check_matrix(m, d, f)?;
    let var = match estimator {
        Estimator::Ols => None,
        Estimator::Wls { detector_variance } => Some(detector_variance),
    };
    let a = weighted(m, d, f, var)?;
    let (ua, s, v) = svd(&a, d, f)?;
    if s.last().map_or(true, |&x| x <= rank_tol(&s, d, f)) {
        return fail("the signature set is singular (a dye is a combination of the others), so it cannot be unmixed");
    }
    let mut u = vec![0.0; f * d];
    for i in 0..f {
        for j in 0..d {
            let scale = var.map_or(1.0, |w| 1.0 / w[j].sqrt());
            u[i * d + j] = scale * (0..f).map(|k| v[i * f + k] * ua[j * f + k] / s[k]).sum::<f64>();
        }
    }
    Ok(u)
}

// ---- assignment ---------------------------------------------------------------------------------------

/// Minimum-cost assignment of rows to columns (rectangular allowed; every row is assigned when
/// `rows <= cols`, every column when `rows > cols`). Hungarian method, O(n^2 m) with potentials.
/// Returns `(column of each row or None, total cost)`. Same optimum as `scipy.optimize.linear_sum_assignment`;
/// with ties the chosen assignment may differ.
pub fn hungarian_min(cost: &[f64], rows: usize, cols: usize) -> Result<(Vec<Option<usize>>, f64), PanelError> {
    if cost.len() != rows * cols {
        return fail(format!("the cost matrix has {} values, not {rows} x {cols}", cost.len()));
    }
    if cost.iter().any(|v| !v.is_finite()) {
        return fail("every cost must be a finite number");
    }
    if rows == 0 || cols == 0 {
        return Ok((vec![None; rows], 0.0));
    }
    if rows > cols {
        let t: Vec<f64> = (0..cols * rows).map(|idx| cost[(idx % rows) * cols + idx / rows]).collect();
        let (col_to_row, total) = hungarian_min(&t, cols, rows)?;
        let mut out = vec![None; rows];
        for (c, r) in col_to_row.iter().enumerate() {
            if let Some(r) = r {
                out[*r] = Some(c);
            }
        }
        return Ok((out, total));
    }
    let (n, m) = (rows, cols);
    let a = |i: usize, j: usize| cost[(i - 1) * m + (j - 1)];
    // 1-based: index 0 is the virtual start column
    let (mut u, mut v) = (vec![0.0f64; n + 1], vec![0.0f64; m + 1]);
    let (mut p, mut way) = (vec![0usize; m + 1], vec![0usize; m + 1]);
    for i in 1..=n {
        p[0] = i;
        let mut j0 = 0usize;
        let mut minv = vec![f64::INFINITY; m + 1];
        let mut used = vec![false; m + 1];
        loop {
            used[j0] = true;
            let (i0, mut delta, mut j1) = (p[j0], f64::INFINITY, 0usize);
            for j in 1..=m {
                if !used[j] {
                    let cur = a(i0, j) - u[i0] - v[j];
                    if cur < minv[j] {
                        minv[j] = cur;
                        way[j] = j0;
                    }
                    if minv[j] < delta {
                        delta = minv[j];
                        j1 = j;
                    }
                }
            }
            if j1 == 0 {
                return fail("the assignment did not converge (costs too large to compare?)");
            }
            for j in 0..=m {
                if used[j] {
                    u[p[j]] += delta;
                    v[j] -= delta;
                } else {
                    minv[j] -= delta;
                }
            }
            j0 = j1;
            if p[j0] == 0 {
                break;
            }
        }
        loop {
            let j1 = way[j0];
            p[j0] = p[j1];
            j0 = j1;
            if j0 == 0 {
                break;
            }
        }
    }
    let mut out = vec![None; n];
    for j in 1..=m {
        if p[j] != 0 {
            out[p[j] - 1] = Some(j - 1);
        }
    }
    let total = out.iter().enumerate().map(|(i, c)| c.map_or(0.0, |c| cost[i * m + c])).sum();
    Ok((out, total))
}

#[derive(Debug, Clone, PartialEq)]
pub struct MarkerSpec {
    pub name: String,
    /// Relative antigen density (1 = typical, 0.1 = dim, 10 = very bright). Must be > 0.
    pub expression: f64,
    /// How much resolving this marker matters (1 = normal).
    pub importance: f64,
    /// Dyes this marker is available on (reagent catalogue); `None` = any dye.
    pub allowed_dyes: Option<Vec<usize>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DyeOption {
    pub name: String,
    /// Relative brightness (stain index or extinction x quantum yield; the brightest dye is often 1).
    pub brightness: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AssignConfig {
    /// Weight of the penalty for co-expressed markers on similar dyes.
    pub similarity_weight: f64,
    /// Weight of the penalty for spreading from one marker's dye into a co-expressed marker's dye.
    pub spreading_weight: f64,
    /// Cosine below which two dyes count as unrelated (the similarity penalty is 0 there).
    pub similarity_floor: f64,
    /// Annealing steps per chain, and number of chains.
    pub iterations: usize,
    pub chains: usize,
    pub seed: u64,
}

impl Default for AssignConfig {
    fn default() -> Self {
        AssignConfig { similarity_weight: 1.0, spreading_weight: 1.0, similarity_floor: 0.6, iterations: 20_000, chains: 4, seed: 1 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScoreBreakdown {
    /// `sum_i importance_i * brightness(dye_i) / expression_i`: bright dyes on dim, important markers score most.
    pub benefit: f64,
    /// `sum_{a<b} coexp_ab * max(0, cos(dye_a, dye_b) - floor) / (1 - floor)` (before its weight).
    pub similarity_penalty: f64,
    /// `sum_{a != b} coexp_ab * SS^2(dye_a -> dye_b) * S_a / S_b^2` with `S = brightness * expression` and
    /// `SS` the predicted spreading of [`predict_spread`] (OLS, gain 1): the variance marker `a` spreads into
    /// marker `b`'s dye relative to `b`'s squared signal (before its weight). A relative ranking quantity.
    pub spreading_penalty: f64,
    /// `benefit - similarity_weight * similarity_penalty - spreading_weight * spreading_penalty`.
    pub total: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PanelAssignment {
    /// Dye index for each marker.
    pub dye_of_marker: Vec<usize>,
    pub score: ScoreBreakdown,
    /// "hungarian" when there were no pairwise penalties (the result is the exact optimum); "annealing" when
    /// pairwise penalties applied (best found, started from the Hungarian answer, never worse than it).
    pub method: &'static str,
    /// Score of the brightness-only optimum under the full objective, for comparison.
    pub brightness_only: ScoreBreakdown,
    pub notes: Vec<String>,
}

/// Everything the objective needs, validated once.
struct Problem<'a> {
    markers: &'a [MarkerSpec],
    dyes: &'a [DyeOption],
    coexp: Vec<f64>,
    cosine: Vec<f64>,
    /// `f x f`: SS^2 from row dye into column dye.
    ss2: Vec<f64>,
    allowed: Vec<Vec<bool>>,
    cfg: &'a AssignConfig,
}

impl Problem<'_> {
    fn score(&self, dye_of: &[usize]) -> ScoreBreakdown {
        let (k, f) = (self.markers.len(), self.dyes.len());
        let benefit: f64 = (0..k).map(|i| self.markers[i].importance * self.dyes[dye_of[i]].brightness / self.markers[i].expression).sum();
        let (mut sim, mut spread) = (0.0, 0.0);
        let floor = self.cfg.similarity_floor;
        let sig = |i: usize| self.dyes[dye_of[i]].brightness * self.markers[i].expression;
        for a in 0..k {
            for b in 0..k {
                let c = self.coexp[a * k + b];
                if a == b || c == 0.0 {
                    continue;
                }
                let (ja, jb) = (dye_of[a], dye_of[b]);
                if a < b {
                    sim += c * ((self.cosine[ja * f + jb] - floor).max(0.0) / (1.0 - floor));
                }
                spread += c * self.ss2[ja * f + jb] * sig(a) / sig(b).powi(2);
            }
        }
        let total = benefit - self.cfg.similarity_weight * sim - self.cfg.spreading_weight * spread;
        ScoreBreakdown { benefit, similarity_penalty: sim, spreading_penalty: spread, total }
    }
}

fn build_problem<'a>(markers: &'a [MarkerSpec], dyes: &'a [DyeOption], signatures: &[f64], d: usize, co_expression: &[f64], cfg: &'a AssignConfig) -> Result<Problem<'a>, PanelError> {
    let (k, f) = (markers.len(), dyes.len());
    if k == 0 {
        return fail("no markers to assign");
    }
    if k > f {
        return fail(format!("{k} markers but only {f} dyes: every marker needs its own dye"));
    }
    for mk in markers {
        if !(mk.expression.is_finite() && mk.expression > 0.0 && mk.importance.is_finite() && mk.importance >= 0.0) {
            return fail(format!("marker {:?} needs a positive expression and a non-negative importance", mk.name));
        }
        if let Some(list) = &mk.allowed_dyes {
            if let Some(&j) = list.iter().find(|&&j| j >= f) {
                return fail(format!("marker {:?} lists dye {j}, but there are only {f}", mk.name));
            }
        }
    }
    if let Some(dy) = dyes.iter().find(|dy| !(dy.brightness.is_finite() && dy.brightness > 0.0)) {
        return fail(format!("dye {:?} needs a positive brightness", dy.name));
    }
    if !(cfg.similarity_floor >= 0.0 && cfg.similarity_floor < 1.0) || !(cfg.similarity_weight >= 0.0 && cfg.spreading_weight >= 0.0) {
        return fail("the similarity floor must lie in [0, 1) and the penalty weights must be non-negative");
    }
    let coexp = if co_expression.is_empty() {
        vec![0.0; k * k]
    } else {
        if co_expression.len() != k * k {
            return fail(format!("the co-expression matrix has {} values, not {k} x {k}", co_expression.len()));
        }
        for a in 0..k {
            for b in 0..k {
                let c = co_expression[a * k + b];
                if !(0.0..=1.0).contains(&c) || (c - co_expression[b * k + a]).abs() > 1e-12 {
                    return fail("co-expression values must lie between 0 and 1 and be symmetric (CD4 with CD8 = CD8 with CD4)");
                }
            }
        }
        co_expression.to_vec()
    };
    let diag = diagnose(signatures, d, f, None, None)?;
    // spreading from OLS at gain 1: the shape of the spreading, independent of an instrument's units
    let pred = predict_spread(signatures, d, f, Estimator::Ols, &vec![0.0; d], 1.0, &vec![0.0; f])?;
    let ss2 = pred.spreading.iter().map(|s| s * s).collect();
    let allowed = markers.iter().map(|mk| match &mk.allowed_dyes {
        None => vec![true; f],
        Some(list) => (0..f).map(|j| list.contains(&j)).collect(),
    }).collect();
    Ok(Problem { markers, dyes, coexp, cosine: diag.cosine, ss2, allowed, cfg })
}

/// Score a given assignment under the same objective as [`assign_panel`].
pub fn score_assignment(markers: &[MarkerSpec], dyes: &[DyeOption], signatures: &[f64], d: usize, co_expression: &[f64], cfg: &AssignConfig, dye_of_marker: &[usize]) -> Result<ScoreBreakdown, PanelError> {
    let p = build_problem(markers, dyes, signatures, d, co_expression, cfg)?;
    if dye_of_marker.len() != markers.len() || dye_of_marker.iter().any(|&j| j >= dyes.len()) {
        return fail("the assignment must name one existing dye per marker");
    }
    let mut seen = vec![false; dyes.len()];
    for &j in dye_of_marker {
        if std::mem::replace(&mut seen[j], true) {
            return fail(format!("dye {:?} is used twice", dyes[j].name));
        }
    }
    Ok(p.score(dye_of_marker))
}

/// Assign each marker its own dye, maximising [`ScoreBreakdown::total`]. `signatures` is `d x f` (one column
/// per entry of `dyes`, predicted or measured); `co_expression` is `k x k` in [0, 1] (how often two markers
/// are on the same cells), or empty for none.
///
/// Without co-expression (or with both penalty weights 0) the objective is a sum of independent marker-dye
/// terms and the Hungarian method gives the exact optimum. Otherwise seeded simulated annealing (moves: give a
/// marker an unused dye, or swap two markers' dyes) runs `chains` chains from the Hungarian answer and keeps
/// the best assignment seen; it is a heuristic, so the result is the best found, never worse than the start.
pub fn assign_panel(markers: &[MarkerSpec], dyes: &[DyeOption], signatures: &[f64], d: usize, co_expression: &[f64], cfg: &AssignConfig) -> Result<PanelAssignment, PanelError> {
    let p = build_problem(markers, dyes, signatures, d, co_expression, cfg)?;
    let (k, f) = (markers.len(), dyes.len());
    // Hungarian on the independent part; a forbidden pair costs more than any feasible assignment can gain
    let benefit = |i: usize, j: usize| markers[i].importance * dyes[j].brightness / markers[i].expression;
    let span: f64 = (0..k).flat_map(|i| (0..f).map(move |j| (i, j))).map(|(i, j)| benefit(i, j).abs()).sum::<f64>() + 1.0;
    let forbidden = 2.0 * span;
    let cost: Vec<f64> = (0..k * f).map(|idx| if p.allowed[idx / f][idx % f] { -benefit(idx / f, idx % f) } else { forbidden }).collect();
    let (rows, _) = hungarian_min(&cost, k, f)?;
    let start: Vec<usize> = rows.iter().map(|c| c.unwrap_or(0)).collect();
    if (0..k).any(|i| !p.allowed[i][start[i]]) {
        return fail("no assignment gives every marker one of its available dyes (two markers may be available only on the same dye)");
    }
    let start_score = p.score(&start);
    let pairwise = p.coexp.iter().any(|&c| c > 0.0) && (cfg.similarity_weight > 0.0 || cfg.spreading_weight > 0.0);
    let (best, method) = if !pairwise { (start.clone(), "hungarian") } else { (anneal(&p, &start, cfg), "annealing") };
    let score = p.score(&best);
    let notes = explain(&p, &best, &score, &start, &start_score, method);
    Ok(PanelAssignment { dye_of_marker: best, score, method, brightness_only: start_score, notes })
}

fn anneal(p: &Problem, start: &[usize], cfg: &AssignConfig) -> Vec<usize> {
    let (k, f) = (p.markers.len(), p.dyes.len());
    let mut rng = Rng::new(cfg.seed);
    let mut best = start.to_vec();
    let mut best_total = p.score(start).total;
    // propose a feasible move on `state` (returns false when the drawn move is not allowed)
    let propose = |state: &mut Vec<usize>, owner: &mut Vec<Option<usize>>, rng: &mut Rng| -> Option<(usize, usize, Option<usize>)> {
        let a = rng.below(k);
        let free: usize = f - k;
        if free > 0 && (k < 2 || rng.next_f64() < 0.5) {
            // move marker a to a free dye
            let mut nth = rng.below(free);
            let j = (0..f).find(|&j| owner[j].is_none() && { let hit = nth == 0; nth = nth.wrapping_sub(1); hit })?;
            if !p.allowed[a][j] {
                return None;
            }
            let old = state[a];
            owner[old] = None;
            owner[j] = Some(a);
            state[a] = j;
            Some((a, old, None))
        } else if k >= 2 {
            let b = (a + 1 + rng.below(k - 1)) % k;
            let (ja, jb) = (state[a], state[b]);
            if !p.allowed[a][jb] || !p.allowed[b][ja] {
                return None;
            }
            state.swap(a, b);
            owner[ja] = Some(b);
            owner[jb] = Some(a);
            Some((a, ja, Some(b)))
        } else {
            None
        }
    };
    let undo = |state: &mut Vec<usize>, owner: &mut Vec<Option<usize>>, mv: (usize, usize, Option<usize>)| match mv {
        (a, old, None) => {
            owner[state[a]] = None;
            owner[old] = Some(a);
            state[a] = old;
        }
        (a, _, Some(b)) => {
            let (ja, jb) = (state[a], state[b]);
            state.swap(a, b);
            owner[ja] = Some(b);
            owner[jb] = Some(a);
        }
    };
    let owners = |state: &[usize]| {
        let mut o = vec![None; f];
        for (i, &j) in state.iter().enumerate() {
            o[j] = Some(i);
        }
        o
    };
    for _chain in 0..cfg.chains.max(1) {
        let mut state = start.to_vec();
        let mut owner = owners(&state);
        let mut cur = p.score(&state).total;
        // starting temperature: the typical size of a score change, so early moves are accepted freely
        let mut deltas = Vec::new();
        for _ in 0..200 {
            if let Some(mv) = propose(&mut state, &mut owner, &mut rng) {
                deltas.push((p.score(&state).total - cur).abs());
                undo(&mut state, &mut owner, mv);
            }
        }
        let t0 = (deltas.iter().sum::<f64>() / deltas.len().max(1) as f64).max(1e-12);
        let steps = cfg.iterations.max(1);
        let cooling = (1e-4f64).powf(1.0 / steps as f64);
        let mut t = t0;
        for _ in 0..steps {
            if let Some(mv) = propose(&mut state, &mut owner, &mut rng) {
                let next = p.score(&state).total;
                let delta = next - cur;
                if delta >= 0.0 || rng.next_f64() < (delta / t).exp() {
                    cur = next;
                    if cur > best_total {
                        best_total = cur;
                        best = state.clone();
                    }
                } else {
                    undo(&mut state, &mut owner, mv);
                }
            }
            t *= cooling;
        }
    }
    best
}

fn explain(p: &Problem, best: &[usize], score: &ScoreBreakdown, start: &[usize], start_score: &ScoreBreakdown, method: &str) -> Vec<String> {
    let (k, f) = (p.markers.len(), p.dyes.len());
    let mut notes = Vec::new();
    let mname = |i: usize| p.markers[i].name.as_str();
    let dname = |i: usize| p.dyes[best[i]].name.as_str();
    // the dimmest marker and where it went
    if let Some(dim) = (0..k).min_by(|&a, &b| p.markers[a].expression.total_cmp(&p.markers[b].expression)) {
        let rank = (0..f).filter(|&j| p.dyes[j].brightness > p.dyes[best[dim]].brightness).count() + 1;
        notes.push(format!("The dimmest marker, {}, is on {} (brightness rank {rank} of {f}).", mname(dim), dname(dim)));
    }
    if method == "annealing" {
        let moved = (0..k).filter(|&i| best[i] != start[i]).count();
        if moved == 0 {
            notes.push("The brightness-only optimum already handles the co-expression penalties well; no marker was moved.".into());
        } else {
            notes.push(format!(
                "Co-expression penalties moved {moved} marker(s) away from the brightness-only optimum, raising the total score from {:.3} to {:.3} (brightness benefit {:.3} -> {:.3}).",
                start_score.total, score.total, start_score.benefit, score.benefit
            ));
        }
    }
    // the worst remaining similar pair and spreading pair among co-expressed markers
    let mut worst_sim: Option<(f64, usize, usize)> = None;
    let mut worst_spread: Option<(f64, usize, usize)> = None;
    for a in 0..k {
        for b in 0..k {
            let c = p.coexp[a * k + b];
            if a == b || c == 0.0 {
                continue;
            }
            let cos = p.cosine[best[a] * f + best[b]];
            if a < b && cos > p.cfg.similarity_floor && worst_sim.map_or(true, |w| c * cos > w.0) {
                worst_sim = Some((c * cos, a, b));
            }
            let s = c * p.ss2[best[a] * f + best[b]] * p.dyes[best[a]].brightness * p.markers[a].expression / (p.dyes[best[b]].brightness * p.markers[b].expression).powi(2);
            if worst_spread.map_or(true, |w| s > w.0) {
                worst_spread = Some((s, a, b));
            }
        }
    }
    if let Some((_, a, b)) = worst_sim {
        notes.push(format!(
            "Watch {} on {} and {} on {}: they are co-expressed ({:.2}) on dyes with similar spectra (cosine {:.3}).",
            mname(a), dname(a), mname(b), dname(b), p.coexp[a * k + b], p.cosine[best[a] * f + best[b]]
        ));
    }
    if let Some((s, a, b)) = worst_spread {
        if s > 0.0 {
            notes.push(format!(
                "The largest predicted spreading is from {} on {} into {} on {}; gate {} with an FMO control.",
                mname(a), dname(a), mname(b), dname(b), mname(b)
            ));
        }
    }
    notes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gauss(centre: f64, width: f64, from: f64, to: f64, step: f64) -> Vec<(f64, f64)> {
        let n = ((to - from) / step).round() as usize;
        (0..=n).map(|i| {
            let x = from + i as f64 * step;
            (x, (-0.5 * ((x - centre) / width).powi(2)).exp())
        }).collect()
    }

    #[test]
    fn interpolation_and_filters_behave_like_numpy() {
        let (xs, ys) = (vec![400.0, 410.0, 430.0], vec![0.0, 1.0, 3.0]);
        assert_eq!(interp(405.0, &xs, &ys), 0.5);
        assert_eq!(interp(420.0, &xs, &ys), 2.0);
        assert_eq!(interp(430.0, &xs, &ys), 3.0);
        assert_eq!(interp(431.0, &xs, &ys), 0.0);
        assert_eq!(interp(399.0, &xs, &ys), 0.0);
        // a flat emission over 400-500 nm: a 20 nm top hat inside it passes exactly 20%
        let flat: Vec<(f64, f64)> = (0..=100).map(|i| (400.0 + i as f64, 1.0)).collect();
        let (ex, ey) = curve(&flat, "x").unwrap();
        let total = trapezoid(&ex, &ey);
        let fr = filter_fraction(&ex, &ey, &Transmission::TopHat { centre_nm: 450.3, bandwidth_nm: 20.0 }, total).unwrap();
        assert!((fr - 0.2).abs() < 1e-12, "{fr}");
        // the same filter as a sampled curve with vertical-ish edges
        let samp = Transmission::Sampled(vec![(440.3, 0.0), (440.30001, 1.0), (460.29999, 1.0), (460.3, 0.0)]);
        assert!((filter_fraction(&ex, &ey, &samp, total).unwrap() - 0.2).abs() < 1e-6);
    }

    #[test]
    fn predicted_signatures_peak_at_one_and_reject_bad_input() {
        let inst = Instrument {
            lasers: vec![Laser { name: "violet".into(), wavelength_nm: 405.0, power_mw: None }, Laser { name: "blue".into(), wavelength_nm: 488.0, power_mw: None }],
            detectors: (0..8).map(|i| Detector { name: format!("V{i}"), laser: 0, filter: Transmission::TopHat { centre_nm: 430.0 + 30.0 * i as f64, bandwidth_nm: 20.0 } })
                .chain((0..6).map(|i| Detector { name: format!("B{i}"), laser: 1, filter: Transmission::TopHat { centre_nm: 510.0 + 30.0 * i as f64, bandwidth_nm: 20.0 } }))
                .collect(),
        };
        let dye = |name: &str, ex: f64, em: f64, b: f64| DyeSpectrum { name: name.into(), excitation: gauss(ex, 25.0, 300.0, 700.0, 1.0), emission: gauss(em, 20.0, 380.0, 800.0, 1.0), brightness: Some(b) };
        let dyes = vec![dye("A", 405.0, 450.0, 1.0), dye("B", 410.0, 520.0, 0.5), dye("C", 488.0, 530.0, 2.0)];
        let s = predict_signatures(&inst, &dyes).unwrap();
        for j in 0..3 {
            let peak = (0..14).map(|d| s.matrix[d * 3 + j]).fold(0.0, f64::max);
            assert!((peak - 1.0).abs() < 1e-15);
        }
        assert!((s.relative_brightness.iter().cloned().fold(0.0, f64::max) - 1.0).abs() < 1e-15);
        assert!(s.notes[0].contains("PREDICTED"));
        // C is excited at 488 and lands in the blue detectors
        let peak_c = (0..14).max_by(|&a, &b| s.matrix[a * 3 + 2].total_cmp(&s.matrix[b * 3 + 2])).unwrap();
        assert!(peak_c >= 8);
        let mut dark = dyes.clone();
        dark[0].excitation = gauss(650.0, 5.0, 600.0, 700.0, 1.0);
        assert!(predict_signatures(&inst, &dark).unwrap_err().0.contains("no signal"));
        let mut bad = inst.clone();
        bad.detectors[0].laser = 5;
        assert!(predict_signatures(&bad, &dyes).is_err());
    }

    #[test]
    fn svd_reconstructs_and_diagnostics_flag_a_dependent_set() {
        let (d, f) = (10, 4);
        let m: Vec<f64> = (0..d * f).map(|idx| (-0.5 * (((idx / f) as f64 - 2.5 * (idx % f) as f64) / 1.5).powi(2)).exp()).collect();
        let (u, s, v) = svd(&m, d, f).unwrap();
        for i in 0..d {
            for j in 0..f {
                let rec: f64 = (0..f).map(|k| u[i * f + k] * s[k] * v[j * f + k]).sum();
                assert!((rec - m[i * f + j]).abs() < 1e-13);
            }
        }
        let dg = diagnose(&m, d, f, None, None).unwrap();
        assert!(dg.vif.iter().all(|&x| x >= 1.0 - 1e-12) && dg.effective_rank > 1.0 && dg.effective_rank <= f as f64);
        let mut dep = m.clone();
        for i in 0..d {
            dep[i * f + 3] = 0.5 * m[i * f] + 0.5 * m[i * f + 1];
        }
        let dd = diagnose(&dep, d, f, None, None).unwrap();
        assert!(dd.vif.iter().all(|x| x.is_infinite()) && dd.d_optimality == f64::NEG_INFINITY && dd.notes.iter().any(|n| n.contains("singular")));
        assert!(diagnose(&m, 3, 4, None, None).is_err());
    }

    #[test]
    fn hotspots_find_the_third_dye_that_similarity_misses() {
        // a and b overlap a little, c is almost their sum: no pair is alike, the three together cannot be told apart
        let (d, f) = (4, 4);
        let col = [[1.0, 0.2, 0.0, 0.0], [0.0, 0.2, 1.0, 0.0], [0.7, 0.35, 0.7, 0.0], [0.0, 0.0, 0.0, 1.0]];
        let m: Vec<f64> = (0..d).flat_map(|i| (0..f).map(move |j| col[j][i])).collect();
        let (h, g) = (hotspots(&m, d, f).unwrap(), diagnose(&m, d, f, None, None).unwrap());
        for j in 0..f {
            assert!((h.sif[j] - g.vif[j].sqrt()).abs() < 1e-9, "the factor is the root of the variance inflation");
        }
        assert!(g.cosine[1] < 0.1 && g.cosine[2] < 0.75, "{:?}", g.cosine);
        assert!(h.sif[2] > SIF_MODERATE && (h.sif[3] - 1.0).abs() < 1e-9, "{:?}", h.sif);
        assert!(h.with[2].contains(&0) && h.with[2].contains(&1) && h.with[3].is_empty(), "{:?}", h.with);
        // the factor after a removal, against the smaller panel solved from the start
        for q in 0..f {
            let keep: Vec<usize> = (0..f).filter(|&j| j != q).collect();
            let small: Vec<f64> = (0..d).flat_map(|i| keep.iter().map(move |&j| (i, j))).map(|(i, j)| m[i * f + j]).collect();
            let s = hotspots(&small, d, f - 1).unwrap();
            for (k, &j) in keep.iter().enumerate() {
                assert!((h.without(j, q) - s.sif[k]).abs() < 1e-9, "{j} without {q}");
            }
        }
        // the scale of a signature changes nothing
        let m2: Vec<f64> = m.iter().enumerate().map(|(k, v)| v * (1.0 + (k % f) as f64)).collect();
        assert!(hotspots(&m2, d, f).unwrap().sif.iter().zip(&h.sif).all(|(a, b)| (a - b).abs() < 1e-9));
        // two dyes with one spectrum: unbounded, not a large number
        assert!(hotspots(&[1.0, 1.0, 0.5, 0.5, 0.0, 0.0], 3, 2).unwrap().sif[0].is_infinite());
    }

    #[test]
    fn wls_with_the_true_variance_gives_the_novo_covariance() {
        let (d, f) = (12, 4);
        let m: Vec<f64> = (0..d * f).map(|idx| 0.02 + (-0.5 * (((idx / f) as f64 - 3.0 * (idx % f) as f64 - 1.0) / 1.8).powi(2)).exp()).collect();
        let a = [3000.0, 200.0, 0.0, 9000.0];
        let bg = vec![400.0; d];
        let var: Vec<f64> = (0..d).map(|i| bg[i] + 2.0 * (0..f).map(|k| m[i * f + k] * a[k]).sum::<f64>()).collect();
        let p = predict_spread(&m, d, f, Estimator::Wls { detector_variance: &var }, &bg, 2.0, &a).unwrap();
        // (M^T Sigma^-1 M)^-1 diagonal via the diagnostics' A-optimality pieces
        let g: Vec<f64> = (0..f * f).map(|idx| (0..d).map(|i| m[i * f + idx / f] * m[i * f + idx % f] / var[i]).sum()).collect();
        let ginv = crate::linalg::invert(&g, f).unwrap();
        for i in 0..f {
            assert!((p.variance[i] - ginv[i * f + i]).abs() < 1e-9 * ginv[i * f + i], "{} vs {}", p.variance[i], ginv[i * f + i]);
        }
        // OLS is never better than WLS with the true weights
        let o = predict_spread(&m, d, f, Estimator::Ols, &bg, 2.0, &a).unwrap();
        assert!((0..f).all(|i| o.variance[i] >= p.variance[i] * (1.0 - 1e-12)));
        // spreading grows with the square root of the spilling dye: variance is linear in each intensity
        let mut a2 = a;
        a2[3] *= 4.0;
        let o2 = predict_spread(&m, d, f, Estimator::Ols, &bg, 2.0, &a2).unwrap();
        for i in 0..f {
            let added = o2.variance[i] - o.variance[i];
            assert!((added - o.spreading[3 * f + i].powi(2) * 3.0 * a[3]).abs() < 1e-8 * o2.variance[i]);
        }
    }

    fn small_panel() -> (Vec<MarkerSpec>, Vec<DyeOption>, Vec<f64>, usize) {
        let d = 16;
        let peaks = [1.0, 1.6, 5.0, 8.0, 8.5, 12.0, 14.0];
        let f = peaks.len();
        let m: Vec<f64> = (0..d * f).map(|idx| (-0.5 * (((idx / f) as f64 - peaks[idx % f]) / 1.3).powi(2)).exp()).collect();
        let dyes: Vec<DyeOption> = [1.0, 0.9, 0.3, 0.8, 0.7, 0.5, 0.2].iter().enumerate().map(|(j, &b)| DyeOption { name: format!("D{j}"), brightness: b }).collect();
        let markers: Vec<MarkerSpec> = [0.1, 0.5, 2.0, 5.0, 0.3].iter().enumerate().map(|(i, &e)| MarkerSpec { name: format!("M{i}"), expression: e, importance: 1.0, allowed_dyes: None }).collect();
        (markers, dyes, m, d)
    }

    fn brute_force(markers: &[MarkerSpec], dyes: &[DyeOption], m: &[f64], d: usize, co: &[f64], cfg: &AssignConfig) -> f64 {
        let (k, f) = (markers.len(), dyes.len());
        let mut best = f64::NEG_INFINITY;
        let mut cur = vec![0usize; k];
        fn rec(pos: usize, k: usize, f: usize, cur: &mut Vec<usize>, used: &mut Vec<bool>, visit: &mut dyn FnMut(&[usize])) {
            if pos == k {
                visit(cur);
                return;
            }
            for j in 0..f {
                if !used[j] {
                    used[j] = true;
                    cur[pos] = j;
                    rec(pos + 1, k, f, cur, used, visit);
                    used[j] = false;
                }
            }
        }
        let mut used = vec![false; f];
        rec(0, k, f, &mut cur, &mut used, &mut |a| {
            let s = score_assignment(markers, dyes, m, d, co, cfg, a).unwrap().total;
            if s > best {
                best = s;
            }
        });
        best
    }

    #[test]
    fn hungarian_puts_the_brightest_dyes_on_the_dimmest_markers() {
        let (markers, dyes, m, d) = small_panel();
        let r = assign_panel(&markers, &dyes, &m, d, &[], &AssignConfig::default()).unwrap();
        assert_eq!(r.method, "hungarian");
        assert_eq!(r.dye_of_marker[0], 0, "dimmest marker on the brightest dye");
        let cfg = AssignConfig::default();
        assert!((r.score.total - brute_force(&markers, &dyes, &m, d, &[], &cfg)).abs() < 1e-12);
        // availability is respected, and an impossible one is a plain error
        let mut limited = markers.clone();
        limited[0].allowed_dyes = Some(vec![6]);
        assert_eq!(assign_panel(&limited, &dyes, &m, d, &[], &cfg).unwrap().dye_of_marker[0], 6);
        limited[1].allowed_dyes = Some(vec![6]);
        assert!(assign_panel(&limited, &dyes, &m, d, &[], &cfg).unwrap_err().0.contains("available"));
    }

    #[test]
    fn annealing_finds_the_brute_force_optimum_with_pairwise_penalties() {
        let (markers, dyes, m, d) = small_panel();
        let k = markers.len();
        let mut co = vec![0.0; k * k];
        for (a, b, c) in [(0, 1, 1.0), (0, 3, 0.8), (1, 3, 0.6), (2, 4, 0.9), (1, 4, 0.5)] {
            co[a * k + b] = c;
            co[b * k + a] = c;
        }
        let cfg = AssignConfig { similarity_weight: 2.0, spreading_weight: 0.05, ..Default::default() };
        let r = assign_panel(&markers, &dyes, &m, d, &co, &cfg).unwrap();
        assert_eq!(r.method, "annealing");
        let opt = brute_force(&markers, &dyes, &m, d, &co, &cfg);
        assert!((r.score.total - opt).abs() < 1e-9, "annealing {} vs brute force {opt}", r.score.total);
        assert!(r.score.total > r.brightness_only.total + 1e-9, "the penalties must change the answer here, or this test does not exercise the annealing");
        assert_eq!(r, assign_panel(&markers, &dyes, &m, d, &co, &cfg).unwrap(), "seeded and reproducible");
        assert!(!r.notes.is_empty());
    }

    #[test]
    fn hungarian_handles_rectangles_and_rejects_nan() {
        // [[4,1,3],[2,0,5]]: optimum 3, reached two ways (1+2 and 3+0)
        let (a, t) = hungarian_min(&[4.0, 1.0, 3.0, 2.0, 0.0, 5.0], 2, 3).unwrap();
        assert_eq!(t, 3.0);
        assert!(a == vec![Some(1), Some(0)] || a == vec![Some(2), Some(1)], "{a:?}");
        // the transpose-shaped problem [[4,2],[1,0],[3,5]]: optimum 3, one row left out
        let (b, t2) = hungarian_min(&[4.0, 2.0, 1.0, 0.0, 3.0, 5.0], 3, 2).unwrap();
        assert_eq!(t2, 3.0);
        assert_eq!(b.iter().filter(|x| x.is_some()).count(), 2);
        assert!(hungarian_min(&[f64::NAN], 1, 1).is_err());
    }
}
