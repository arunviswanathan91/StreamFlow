//! Per-cell spectral methods that go beyond the plain model in [`crate::spectral`]:
//!
//! * [`build_signature_brightest`]: a fluorochrome's signature from the brightest, least
//!   autofluorescence-like events of its control, each with the background of unstained cells of the same
//!   size and granularity subtracted;
//! * [`af_library_som`]: a library of many autofluorescence spectra from the unstained tube
//!   (self-organising map), instead of a handful of k-means centres;
//! * [`unmix_af_joint`]: one library spectrum per cell, chosen by how much it removes from BOTH the part of
//!   the cell the panel cannot explain and the false fluorochrome signal that spectrum would cause.
//!
//! Method source: Burton et al., "AutoSpectral improves spectral flow cytometry accuracy through optimised
//! spectral unmixing and autofluorescence-matching at the cellular level", bioRxiv 2025
//! (doi:10.1101/2025.10.27.684855) and the method's public documentation. Written from the description of
//! the method; no code was taken from its (AGPL) implementation. The reasons, in the authors' words: cells
//! differ in autofluorescence, so a control's negative must share its positive's background; the brightest
//! events give the most accurate spectrum; a few autofluorescence spectra cannot represent cell-to-cell
//! variation; and in a large panel most autofluorescence lies INSIDE the span of the fluorochromes, where
//! the unexplained residual cannot see it.
//!
//! None of these is the application's default. In a clean simulation (`tests/spectral_methods.rs`) the
//! brightest-event signatures were far more accurate than the plain median method, but on real single-stain
//! controls they were far worse (the brightest, least autofluorescence-like events of a real tube are largely
//! debris, dead cells and aggregates); the larger library and the joint score did not beat the plain handling
//! even in simulation. [`build_signature_slope`] is the robust alternative that held up on both.
//!
//! Layout as in [`crate::spectral`]: events `n x d` row-major, signatures `f x d`, each peak-scaled to 1.

use crate::cluster::Som;
use crate::spectral::{saturation_mask, unmixing_matrix, AfResult, Signature, SpectralError};
use crate::stats;

fn dot(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

fn norm(a: &[f64]) -> f64 {
    dot(a, a).sqrt()
}

/// Cosine of the angle between two spectra (0 when either is all zero).
pub fn cosine(a: &[f64], b: &[f64]) -> f64 {
    let (na, nb) = (norm(a), norm(b));
    if na > 0.0 && nb > 0.0 { dot(a, b) / (na * nb) } else { 0.0 }
}

fn column_medians(rows: &[&[f64]], d: usize) -> Vec<f64> {
    (0..d).map(|j| stats::median(&rows.iter().map(|r| r[j]).collect::<Vec<_>>())).collect()
}

fn column_means(data: &[f64], n: usize, d: usize) -> Vec<f64> {
    (0..d).map(|j| (0..n).map(|i| data[i * d + j]).sum::<f64>() / n.max(1) as f64).collect()
}

fn peak_scale(v: &[f64]) -> Option<Vec<f64>> {
    let top = v.iter().fold(0.0f64, |m, x| m.max(x.abs()));
    (top > 0.0 && top.is_finite()).then(|| v.iter().map(|x| x / top).collect())
}

// ---- signatures ----------------------------------------------------------------------------------------

/// How many of the control's brightest events are considered, and how many of those are kept.
pub const BRIGHTEST: usize = 1000;
pub const KEPT: usize = 200;

/// Signature of a single-stain control from its brightest events against scatter-matched unstained cells.
///
/// 1. Events pinned at a detector's ceiling are dropped (`saturation`, per detector).
/// 2. The peak detector is where the control is brightest once the unstained tube's mean spectrum has been
///    projected out of every event, so a dim dye on bright autofluorescence still finds its own detector.
/// 3. Of the [`BRIGHTEST`] events in that detector, the [`KEPT`] least like the unstained median spectrum
///    (lowest cosine) are used: the ones most dominated by the dye.
/// 4. Each kept event has its own background removed: the mean spectrum of the two unstained events
///    nearest to it in scatter (`scatter` / `unstained_scatter`, `s` columns each, e.g. FSC-A and SSC-A),
///    because autofluorescence follows cell size and granularity.
/// 5. The signature is the per-detector median of those differences, negatives set to 0, scaled to peak 1.
///
/// With `s == 0` (no scatter channels) step 4 uses the unstained median spectrum for every event.
#[allow(clippy::too_many_arguments)]
pub fn build_signature_brightest(events: &[f64], n: usize, d: usize, scatter: &[f64], s: usize, unstained: &[f64], nu: usize, unstained_scatter: &[f64], saturation: Option<&[f64]>) -> Signature {
    let mut out = Signature::default();
    let fail = |mut out: Signature, why: String| {
        out.reason = why;
        out
    };
    if events.len() != n * d || unstained.len() != nu * d || scatter.len() != n * s || unstained_scatter.len() != nu * s {
        return fail(out, "the control, its scatter and the unstained tube do not have matching sizes".into());
    }
    if nu < 20 {
        return fail(out, format!("the unstained tube has only {nu} events"));
    }
    let keep: Vec<usize> = match saturation {
        Some(ceil) => {
            let mask = saturation_mask(events, n, d, Some(ceil), 0.999);
            out.n_saturated = mask.iter().filter(|k| !**k).count();
            (0..n).filter(|&i| mask[i]).collect()
        }
        None => (0..n).collect(),
    };
    if keep.len() < 50 {
        return fail(out, format!("too few events ({})", keep.len()));
    }
    let row = |i: usize| &events[i * d..(i + 1) * d];
    let urow = |i: usize| &unstained[i * d..(i + 1) * d];
    // unit direction of the mean autofluorescence
    let af_mean = column_means(unstained, nu, d);
    let af_norm = norm(&af_mean);
    let u: Vec<f64> = if af_norm > 0.0 { af_mean.iter().map(|v| v / af_norm).collect() } else { vec![0.0; d] };
    let mut rest = vec![0.0; d];
    for &i in &keep {
        let p = dot(row(i), &u);
        for j in 0..d {
            rest[j] += row(i)[j] - p * u[j];
        }
    }
    let pk = (0..d).fold(0, |b, j| if rest[j] > rest[b] { j } else { b });
    out.peak = Some(pk);
    // the brightest events in the peak detector
    let mut bright = keep.clone();
    bright.sort_by(|&a, &b| row(b)[pk].total_cmp(&row(a)[pk]).then(a.cmp(&b)));
    bright.truncate(BRIGHTEST.min(keep.len() / 2).max(50));
    out.threshold = bright.last().map(|&i| row(i)[pk]);
    // of those, the least autofluorescence-like
    let urows: Vec<&[f64]> = (0..nu).map(urow).collect();
    let af_median = column_medians(&urows, d);
    bright.sort_by(|&a, &b| cosine(row(a), &af_median).total_cmp(&cosine(row(b), &af_median)).then(a.cmp(&b)));
    bright.truncate(KEPT.min(bright.len()));
    out.n_pos = bright.len();
    out.n_neg = nu;
    // per-event background from scatter-matched unstained cells
    let cleaned: Vec<Vec<f64>> = bright
        .iter()
        .map(|&i| {
            let bg: Vec<f64> = if s == 0 {
                af_median.clone()
            } else {
                let here = &scatter[i * s..(i + 1) * s];
                let d2 = |k: usize| (0..s).map(|c| (unstained_scatter[k * s + c] - here[c]).powi(2)).sum::<f64>();
                let (mut a, mut b) = (0usize, 1usize);
                if d2(b) < d2(a) {
                    std::mem::swap(&mut a, &mut b);
                }
                for k in 2..nu {
                    let v = d2(k);
                    if v < d2(a) {
                        b = a;
                        a = k;
                    } else if v < d2(b) {
                        b = k;
                    }
                }
                (0..d).map(|j| (urow(a)[j] + urow(b)[j]) / 2.0).collect()
            };
            (0..d).map(|j| row(i)[j] - bg[j]).collect()
        })
        .collect();
    let refs: Vec<&[f64]> = cleaned.iter().map(Vec::as_slice).collect();
    let sig: Vec<f64> = column_medians(&refs, d).into_iter().map(|v| v.max(0.0)).collect();
    if !(sig[pk] > 0.0) {
        return fail(out, "the brightest events are not brighter than matched unstained cells".into());
    }
    match peak_scale(&sig) {
        Some(v) => {
            out.signature = Some(v);
            out.ok = true;
            out
        }
        None => fail(out, "the signature is empty".into()),
    }
}

// ---- autofluorescence library ----------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct AfLibrary {
    /// `k x d`, each row scaled to peak 1. Row 0 is the mean spectrum; the rest are ordered by their angle
    /// to it (most typical first).
    pub spectra: Vec<f64>,
    pub k: usize,
    /// Unstained events left out because they looked like a fluorochrome (a contaminated tube).
    pub contaminated_events: usize,
    /// Candidate spectra dropped because they were (nearly) a fluorochrome's signature.
    pub like_a_fluorochrome: usize,
    /// Candidate spectra dropped as near-duplicates of one already kept.
    pub duplicates: usize,
}

/// Unstained events whose spectrum, after removing the tube's mean, points along a fluorochrome: stained
/// cells that got into the unstained tube.
const CONTAMINANT_COSINE: f64 = 0.99;
/// Two library spectra this alike are the same spectrum.
const DUPLICATE_COSINE: f64 = 0.995;

/// A library of autofluorescence spectra from the unstained tube.
///
/// The events are clustered with a self-organising map on their detector values TOGETHER with what plain
/// unmixing makes of them (the false fluorochrome amounts an unstained cell produces), so cells are grouped by
/// how their autofluorescence would be mistaken for dyes, not only by raw brightness. Every occupied node gives
/// one spectrum. Spectra that are nearly a fluorochrome's signature are dropped, as are near-duplicates.
///
/// `grid` is the map's side (10 gives up to 100 spectra); it is reduced for small tubes. Seeded.
pub fn af_library_som(unstained: &[f64], n: usize, d: usize, m: &[f64], f: usize, grid: usize, seed: u64) -> Result<AfLibrary, String> {
    if unstained.len() != n * d || m.len() != f * d {
        return Err("the unstained events and the signatures do not match the number of detectors".into());
    }
    if n < 100 {
        return Err(format!("the unstained tube has only {n} events (need at least 100) for an autofluorescence library"));
    }
    if unstained.iter().any(|v| !v.is_finite()) {
        return Err("the unstained tube contains non-finite values".into());
    }
    let sig = |k: usize| &m[k * d..(k + 1) * d];
    let mean = column_means(unstained, n, d);
    let clean: Vec<usize> = (0..n)
        .filter(|&i| {
            let centred: Vec<f64> = (0..d).map(|j| unstained[i * d + j] - mean[j]).collect();
            !(0..f).any(|k| cosine(&centred, sig(k)) >= CONTAMINANT_COSINE)
        })
        .collect();
    let contaminated_events = n - clean.len();
    if clean.len() < 100 {
        return Err(format!("only {} unstained events are left after removing {contaminated_events} that look stained", clean.len()));
    }
    let p = unmixing_matrix(m, f, d, None).map_err(|e| e.to_string())?;
    let w = d + f;
    let mut feat = Vec::with_capacity(clean.len() * w);
    for &i in &clean {
        let e = &unstained[i * d..(i + 1) * d];
        feat.extend_from_slice(e);
        feat.extend((0..f).map(|k| dot(&p[k * d..(k + 1) * d], e)));
    }
    let nc = clean.len();
    let side = if nc < 500 { ((nc as f64 / 3.0).sqrt().floor() as usize).max(2).min(grid.max(2)) } else { grid.max(2) };
    let som = Som::train(&feat, nc, w, side, side, 10, seed)?;
    let assigned = som.assign(&feat, nc);
    let mut occupied = vec![false; side * side];
    assigned.iter().for_each(|&a| occupied[a] = true);
    let mut cand: Vec<Vec<f64>> = (0..side * side).filter(|&c| occupied[c]).filter_map(|c| peak_scale(&som.codebook[c * w..c * w + d])).collect();
    if cand.is_empty() {
        return Err("no autofluorescence spectrum could be formed (the unstained tube is all zero?)".into());
    }
    let avg: Vec<f64> = (0..d).map(|j| cand.iter().map(|c| c[j]).sum::<f64>() / cand.len() as f64).collect();
    let avg = peak_scale(&avg).ok_or("the mean autofluorescence spectrum is empty")?;
    cand.insert(0, avg.clone());
    let before = cand.len();
    cand.retain(|c| !(0..f).any(|k| cosine(c, sig(k)) > CONTAMINANT_COSINE));
    let like_a_fluorochrome = before - cand.len();
    let mut kept: Vec<Vec<f64>> = Vec::new();
    for c in cand {
        if kept.iter().all(|k| cosine(k, &c) < DUPLICATE_COSINE) {
            kept.push(c);
        }
    }
    if kept.is_empty() {
        return Err("every autofluorescence spectrum looked like a fluorochrome; check that the unstained tube is unstained".into());
    }
    let duplicates = before - like_a_fluorochrome - kept.len();
    kept.sort_by(|a, b| cosine(b, &avg).total_cmp(&cosine(a, &avg)));
    Ok(AfLibrary { k: kept.len(), spectra: kept.into_iter().flatten().collect(), contaminated_events, like_a_fluorochrome, duplicates })
}

// ---- per-cell assignment ---------------------------------------------------------------------------------

/// Unmix every event with ONE autofluorescence spectrum of the library, chosen per cell.
///
/// With `P` the unmixing matrix (`weights` as in [`unmixing_matrix`]), `x0 = P y` the amounts without
/// autofluorescence and `r = y - M^T x0` what the panel cannot explain, each library spectrum `a_j` has a part
/// the panel absorbs, `v_j = P a_j` (the false dye signal it causes), and a part it cannot, `r_j = a_j - M^T v_j`.
/// The amount of `a_j` in the cell is read from the part the dyes cannot fake,
/// `k_j = max(r_j . y, 0) / max(|r_j|^2, 1 % of the largest |r_j|^2)`, and the candidate's score is
///
/// `|r - k_j r_j| / |r|  *  |w (x0 - k_j v_j)| / |w x0|`
///
/// (how much unexplained signal is left, times how much dye signal is left, the dyes weighted by how much the
/// library's spectra disagree about them, `w_f = SD over j of v_jf`; `|r|` is measured under `weights`, as in the fit). The lowest score wins; the cell's amounts
/// are `x0 - k_j v_j` and its autofluorescence `k_j`. The amount is never negative, and a spectrum the panel
/// can fully imitate cannot run away through a tiny `|r_j|`.
///
/// Returns abundances `n x (f + 1)` (last column = autofluorescence), the chosen spectrum and the squared
/// residual of the final fit.
#[allow(clippy::too_many_arguments)]
pub fn unmix_af_joint(events: &[f64], n: usize, d: usize, m: &[f64], f: usize, lib: &[f64], k: usize, weights: Option<&[f64]>) -> Result<AfResult, SpectralError> {
    let bad = |s: &str| Err(SpectralError::Msg(s.to_string()));
    if events.len() != n * d || m.len() != f * d || lib.len() != k * d {
        return bad("events, signatures and autofluorescence library do not match the number of detectors");
    }
    if k == 0 {
        return bad("the autofluorescence library is empty");
    }
    let p = unmixing_matrix(m, f, d, weights)?;
    let prow = |a: usize| &p[a * d..(a + 1) * d];
    let mrow = |a: usize| &m[a * d..(a + 1) * d];
    let model = |x: &[f64], j: usize| -> f64 { (0..f).map(|a| x[a] * mrow(a)[j]).sum() };
    // per library spectrum: leakage v_j, out-of-panel part r_j
    let v: Vec<Vec<f64>> = (0..k).map(|c| (0..f).map(|a| dot(prow(a), &lib[c * d..(c + 1) * d])).collect()).collect();
    let r: Vec<Vec<f64>> = (0..k).map(|c| (0..d).map(|j| lib[c * d + j] - model(&v[c], j)).collect()).collect();
    // under weights the out-of-panel part is orthogonal to the dyes in the weighted inner product, not the plain one:
    // measured with the plain one, a pure dye would read as autofluorescence
    let iw: Vec<f64> = weights.map_or_else(|| vec![1.0; d], |w| w.iter().map(|v| 1.0 / v.max(1e-12)).collect());
    let rw: Vec<Vec<f64>> = r.iter().map(|x| x.iter().zip(&iw).map(|(a, b)| a * b).collect()).collect();
    let r2: Vec<f64> = r.iter().zip(&rw).map(|(x, y)| dot(x, y)).collect();
    let floor = 0.01 * r2.iter().cloned().fold(0.0, f64::max);
    if !(floor > 0.0) {
        return bad("the panel can imitate every autofluorescence spectrum exactly, so autofluorescence cannot be told from the dyes; use fewer fluorochromes or more detectors");
    }
    // dye weights: where the library's spectra disagree most about the false signal
    let mut w: Vec<f64> = (0..f)
        .map(|a| {
            let mean = v.iter().map(|x| x[a]).sum::<f64>() / k as f64;
            (v.iter().map(|x| (x[a] - mean).powi(2)).sum::<f64>() / k as f64).sqrt()
        })
        .collect();
    if w.iter().all(|x| *x <= 0.0) {
        w = vec![1.0; f]; // a single spectrum: nothing to disagree about
    }
    let f1 = f + 1;
    let mut abundances = vec![0.0; n * f1];
    let (mut af_index, mut residual2) = (vec![0usize; n], vec![0.0; n]);
    let mut x0 = vec![0.0; f];
    let mut res = vec![0.0; d];
    for i in 0..n {
        let y = &events[i * d..(i + 1) * d];
        for a in 0..f {
            x0[a] = dot(prow(a), y);
        }
        for j in 0..d {
            res[j] = y[j] - model(&x0, j);
        }
        // what is left is measured as the fit measures it: a noisy detector counts for less here too
        let rn = res.iter().zip(&iw).map(|(e, w)| e * e * w).sum::<f64>().sqrt();
        let xn = (0..f).map(|a| (w[a] * x0[a]).powi(2)).sum::<f64>().sqrt();
        let (mut best, mut best_k, mut best_score) = (0usize, 0.0f64, f64::INFINITY);
        for c in 0..k {
            let amount = dot(&rw[c], y).max(0.0) / r2[c].max(floor);
            let left_r = if rn > 0.0 { (0..d).map(|j| (res[j] - amount * r[c][j]).powi(2) * iw[j]).sum::<f64>().sqrt() / rn } else { 1.0 };
            let left_x = if xn > 0.0 { (0..f).map(|a| (w[a] * (x0[a] - amount * v[c][a])).powi(2)).sum::<f64>().sqrt() / xn } else { 1.0 };
            let score = left_r * left_x;
            if score < best_score {
                (best, best_k, best_score) = (c, amount, score);
            }
        }
        let out = &mut abundances[i * f1..(i + 1) * f1];
        for a in 0..f {
            out[a] = x0[a] - best_k * v[best][a];
        }
        out[f] = best_k;
        af_index[i] = best;
        residual2[i] = (0..d).map(|j| (y[j] - model(&out[..f], j) - best_k * lib[best * d + j]).powi(2)).sum();
    }
    Ok(AfResult { abundances, af_index, residual2 })
}

// ---- signature by slope ---------------------------------------------------------------------------------

/// Signature of a single-stain control as the SLOPE of every detector against the peak detector, fitted across
/// the control's positive events only.
///
/// Among cells that carry the dye, a brighter cell is brighter in every detector in proportion to the dye's
/// spectrum, so the slope of detector `j` against the peak detector is the signature's value there. Whatever
/// does not grow with the stain (autofluorescence, which differs between cell types, and electronic offset)
/// goes into the intercept and never into the slope, so no negative population and no unstained tube are
/// needed, and positives of a different cell type than the tube's negatives do not bias it. The fit is the
/// distance-weighted median of pairwise slopes between the medians of 20 brightness bins: bin medians shrug off
/// debris, dead cells and aggregates (which wreck any method that picks individual bright events), and the
/// weighting keeps pairs of nearly equally bright bins from adding noise.
///
/// The peak detector and the positive/negative split are those of [`crate::spectral::build_signature`].
pub fn build_signature_slope(events: &[f64], n: usize, d: usize, min_pos: usize, saturation: Option<&[f64]>) -> Signature {
    // peak detector, threshold and saturation count from the plain method (its own signature is not used)
    let mut out = crate::spectral::build_signature(events, n, d, None, min_pos, saturation);
    let (Some(pk), Some(thr)) = (out.peak, out.threshold) else { return out };
    out.ok = false;
    out.signature = None;
    let keep: Vec<bool> = match saturation {
        Some(ceil) => saturation_mask(events, n, d, Some(ceil), 0.999),
        None => vec![true; n],
    };
    let mut pos: Vec<usize> = (0..n).filter(|&i| keep[i] && events[i * d + pk] > thr).collect();
    const BINS: usize = 20;
    if pos.len() < BINS * 10 {
        out.reason = format!("only {} positive events: too few to fit a slope (need {})", pos.len(), BINS * 10);
        return out;
    }
    pos.sort_by(|&a, &b| events[a * d + pk].total_cmp(&events[b * d + pk]).then(a.cmp(&b)));
    // bin medians of every detector
    let per = pos.len() as f64 / BINS as f64;
    let med: Vec<Vec<f64>> = (0..BINS)
        .map(|b| {
            let rows = &pos[(b as f64 * per) as usize..(((b + 1) as f64 * per) as usize).min(pos.len())];
            (0..d).map(|j| stats::median(&rows.iter().map(|&i| events[i * d + j]).collect::<Vec<_>>())).collect()
        })
        .collect();
    let mut sig = vec![0.0; d];
    for j in 0..d {
        let mut slopes: Vec<(f64, f64)> = Vec::with_capacity(BINS * (BINS - 1) / 2);
        for a in 0..BINS {
            for b in (a + 1)..BINS {
                let dx = med[b][pk] - med[a][pk];
                if dx > 0.0 {
                    slopes.push(((med[b][j] - med[a][j]) / dx, dx));
                }
            }
        }
        if slopes.is_empty() {
            out.reason = "the positive events do not vary in brightness, so no slope can be fitted".into();
            return out;
        }
        slopes.sort_by(|a, b| a.0.total_cmp(&b.0));
        let half = slopes.iter().map(|s| s.1).sum::<f64>() / 2.0;
        let mut seen = 0.0;
        sig[j] = slopes.iter().find(|s| {
            seen += s.1;
            seen >= half
        }).map_or(0.0, |s| s.0).max(0.0);
    }
    match peak_scale(&sig) {
        Some(v) if sig[pk] > 0.0 => {
            out.signature = Some(v);
            out.ok = true;
        }
        _ => out.reason = "no detector rises with the stain".into(),
    }
    out
}
