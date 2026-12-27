//! Spectral unmixing. Port of `engine/spectral.py`, and checked against it (see `tests/reference.rs`).
//!
//! Clean-room from published methods (no third-party source was used):
//! * OLS / WLS unmixing: Novo, Gregori & Rajwa, Cytometry A 2013. `X = E Wt`,
//!   `W = (M Omega^-1 M^T)^-1 M Omega^-1`, Omega = diag(per-detector mean) (Poisson noise); OLS is
//!   Omega = I.
//! * Per-cell autofluorescence: a library of AF spectra from an unstained sample; every event is
//!   unmixed against each candidate and keeps the one with the lowest residual.
//! * Signature QC: cosine similarity and a collinearity index from the inverse Gram matrix.
//!
//! Layout: events are `n x d` row-major (`d` detectors); the signature matrix `M` is `f x d` (one
//! fluorophore per row, each scaled so its peak detector is 1).

use crate::kmeans::kmeans;
use crate::linalg::{self, LinAlgError};
use crate::stats;
use std::fmt;

const EPS: f64 = 1e-12;

#[derive(Debug)]
pub enum SpectralError {
    LinAlg(LinAlgError),
    Msg(String),
}

impl fmt::Display for SpectralError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SpectralError::LinAlg(e) => write!(f, "unmixing failed: {e}"),
            SpectralError::Msg(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for SpectralError {}

impl From<LinAlgError> for SpectralError {
    fn from(e: LinAlgError) -> Self {
        SpectralError::LinAlg(e)
    }
}

fn msg<T>(m: impl Into<String>) -> Result<T, SpectralError> {
    Err(SpectralError::Msg(m.into()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Ols,
    Wls,
    /// Weighted like [`Method::Wls`] but with every abundance constrained to be >= 0 (Lawson-Hanson, per event).
    /// Slower; it never reports a negative amount of a fluorochrome.
    Nnls,
}

impl Method {
    pub fn parse(s: &str) -> Result<Method, SpectralError> {
        match s.to_ascii_lowercase().as_str() {
            "ols" => Ok(Method::Ols),
            "wls" => Ok(Method::Wls),
            "nnls" => Ok(Method::Nnls),
            other => msg(format!("Unknown unmixing method {other:?} (use 'ols', 'wls' or 'nnls').")),
        }
    }
}

fn column(events: &[f64], n: usize, d: usize, j: usize) -> Vec<f64> {
    (0..n).map(|i| events[i * d + j]).collect()
}

// ---- numpy-faithful Otsu (identical binning to np.histogram with equal bins) ----------------------

/// `np.histogram(v, bins)` for equal-width bins over `[min, max]`, replicating numpy's index
/// computation *and* its edge-correction steps so boundary values land in the same bin.
fn np_histogram(v: &[f64], bins: usize) -> (Vec<f64>, Vec<f64>) {
    let (lo, hi) = (stats::min(v), stats::max(v));
    let step = (hi - lo) / bins as f64;
    let mut edges: Vec<f64> = (0..=bins).map(|i| i as f64 * step + lo).collect();
    edges[bins] = hi;
    let norm = bins as f64 / (hi - lo);
    let mut hist = vec![0.0; bins];
    for &x in v {
        let mut i = ((x - lo) * norm) as usize;
        if i == bins {
            i -= 1;
        }
        if x < edges[i] {
            i -= 1;
        } else if x >= edges[i + 1] && i != bins - 1 {
            i += 1;
        }
        hist[i] += 1.0;
    }
    (hist, edges)
}

fn otsu_np(v: &[f64]) -> Option<f64> {
    let v: Vec<f64> = v.iter().copied().filter(|x| x.is_finite()).collect();
    if v.len() < 2 || stats::max(&v) - stats::min(&v) <= 0.0 {
        return None;
    }
    let bins = 256;
    let (hist, edges) = np_histogram(&v, bins);
    let total: f64 = hist.iter().sum();
    let p: Vec<f64> = hist.iter().map(|h| h / total).collect();
    let centres: Vec<f64> = (0..bins).map(|i| (edges[i] + edges[i + 1]) / 2.0).collect();
    let (mut w0, mut m) = (vec![0.0; bins], vec![0.0; bins]);
    let (mut cw, mut cm) = (0.0, 0.0);
    for i in 0..bins {
        cw += p[i];
        cm += p[i] * centres[i];
        w0[i] = cw;
        m[i] = cm;
    }
    let mt = m[bins - 1];
    let mut best: Option<(usize, f64)> = None;
    for i in 0..bins {
        let denom = w0[i] * (1.0 - w0[i]);
        if denom <= 0.0 {
            continue;
        }
        let between = (mt * w0[i] - m[i]).powi(2) / denom;
        if between.is_nan() {
            continue;
        }
        if best.map_or(true, |(_, b)| between > b) {
            best = Some((i, between));
        }
    }
    best.map(|(i, _)| centres[i])
}

// ---- signatures --------------------------------------------------------------------------------

/// True for events NOT pinned at the top of the detector range in any detector.
/// `ceiling` is per-detector (`None` = the observed column maximum); `frac` is typically 0.999.
pub fn saturation_mask(events: &[f64], n: usize, d: usize, ceiling: Option<&[f64]>, frac: f64) -> Vec<bool> {
    let top: Vec<f64> = match ceiling {
        Some(c) => c.to_vec(),
        None => (0..d).map(|j| stats::max(&column(events, n, d, j))).collect(),
    };
    (0..n).map(|i| !(0..d).any(|j| top[j] > 0.0 && events[i * d + j] >= frac * top[j])).collect()
}

/// The detector that best characterises a single-stain control: argmax |loading| of the first
/// principal component of the median-centred events. Robust to a dim control whose brightest
/// *median* detector is dominated by autofluorescence.
pub fn peak_detector(events: &[f64], n: usize, d: usize) -> usize {
    let med: Vec<f64> = (0..d).map(|j| stats::median(&column(events, n, d, j))).collect();
    if n < 2 {
        return med.iter().enumerate().fold((0, f64::MIN), |b, (j, &v)| if v > b.1 { (j, v) } else { b }).0;
    }
    let mut cov = vec![0.0; d * d];
    for i in 0..n {
        for a in 0..d {
            let xa = events[i * d + a] - med[a];
            for b in a..d {
                cov[a * d + b] += xa * (events[i * d + b] - med[b]);
            }
        }
    }
    for a in 0..d {
        for b in 0..a {
            cov[a * d + b] = cov[b * d + a];
        }
    }
    let (_, vecs) = linalg::sym_eig(&cov, d).expect("square by construction");
    (0..d).fold((0, -1.0f64), |best, j| if vecs[j * d].abs() > best.1 { (j, vecs[j * d].abs()) } else { best }).0
}

#[derive(Debug, Clone, Default)]
pub struct Signature {
    pub ok: bool,
    pub reason: String,
    pub peak: Option<usize>,
    pub n_pos: usize,
    pub n_neg: usize,
    pub n_saturated: usize,
    pub threshold: Option<f64>,
    /// Peak-scaled signature (`d` values) when `ok`.
    pub signature: Option<Vec<f64>>,
}

/// Signature of one single-stain control: `median(positive) - negative baseline`, peak-scaled to 1.
/// `negative` is a per-detector baseline (e.g. the unstained median); `None` uses the control's own
/// negative population. `saturation` is a per-detector ceiling for excluding pinned events.
pub fn build_signature(events: &[f64], n: usize, d: usize, negative: Option<&[f64]>, min_pos: usize, saturation: Option<&[f64]>) -> Signature {
    let mut out = Signature::default();
    if n < min_pos * 2 {
        out.reason = format!("too few events ({n})");
        return out;
    }
    let (ev, n, n_saturated) = without_saturated(events, n, d, saturation, min_pos);
    out.n_saturated = n_saturated;
    let pk = peak_detector(&ev, n, d);
    out.peak = Some(pk);
    let Some((thr_raw, pos)) = split_positive(&ev, n, d, pk) else {
        out.reason = "no bimodal split on the peak detector".into();
        return out;
    };
    out.threshold = Some(thr_raw);
    out.n_pos = pos.iter().filter(|p| **p).count();
    out.n_neg = n - out.n_pos;
    if out.n_pos < min_pos {
        out.reason = format!("only {} positive events", out.n_pos);
        return out;
    }
    let median_of = |select: bool| -> Vec<f64> {
        (0..d).map(|j| stats::median(&(0..n).filter(|&i| pos[i] == select).map(|i| ev[i * d + j]).collect::<Vec<_>>())).collect()
    };
    let base: Vec<f64> = match negative {
        Some(b) => b.to_vec(),
        None if out.n_neg < min_pos => vec![0.0; d],
        None => median_of(false),
    };
    let pos_med = median_of(true);
    let sig: Vec<f64> = (0..d).map(|j| (pos_med[j] - base[j]).max(0.0)).collect();
    if sig[pk] <= 0.0 {
        out.reason = "positive population is not brighter than the negative".into();
        return out;
    }
    out.signature = Some(sig.iter().map(|v| v / sig[pk]).collect());
    out.ok = true;
    out
}

/// Signature of a single-stain control with autofluorescence-matched negatives (the idea of AutoSpectral's matched
/// negatives, written from its published description): a dye lights only some detectors, and in the rest ("dark"
/// detectors) a positive cell shows its own autofluorescence. So every positive is paired with the `k` unstained
/// events nearest to it in the dark detectors (asinh, cofactor 150), their mean spectrum is its own background, and
/// the signature is the per-detector median of (positive - its background), negatives set to 0, scaled to peak 1.
/// Dark detectors are those where the plain signature ([`build_signature`] against the unstained median) is below
/// `dark_max` of the peak; at least two are needed. Positives are thinned to 1000 and the unstained events to 5000,
/// evenly by index (no randomness). Returns the signature and the dark detectors used.
#[allow(clippy::too_many_arguments)]
pub fn build_signature_af_matched(events: &[f64], n: usize, d: usize, unstained: &[f64], nu: usize, min_pos: usize, saturation: Option<&[f64]>, dark_max: f64, k: usize) -> (Signature, Vec<usize>) {
    let base: Vec<f64> = (0..d).map(|j| stats::median(&(0..nu).map(|i| unstained[i * d + j]).collect::<Vec<_>>())).collect();
    let mut out = build_signature(events, n, d, Some(&base), min_pos, saturation);
    if !out.ok || nu < k.max(1) * 10 {
        if out.ok {
            out.ok = false;
            out.signature = None;
            out.reason = format!("the unstained tube has too few events ({nu}) to match negatives");
        }
        return (out, vec![]);
    }
    let plain = out.signature.clone().unwrap();
    let pk = out.peak.unwrap_or(0);
    let dark: Vec<usize> = (0..d).filter(|&j| j != pk && plain[j] < dark_max).collect();
    if dark.len() < 2 {
        out.ok = false;
        out.signature = None;
        out.reason = format!("only {} detector(s) below {:.0}% of the peak: nothing dark to match autofluorescence on", dark.len(), 100.0 * dark_max);
        return (out, dark);
    }
    let (ev, n2, _) = without_saturated(events, n, d, saturation, min_pos);
    let thr = out.threshold.unwrap_or(f64::INFINITY);
    let pos: Vec<usize> = (0..n2).filter(|&i| ev[i * d + pk] > thr).collect();
    let thin = |len: usize, max: usize| -> Vec<usize> { if len <= max { (0..len).collect() } else { (0..max).map(|t| t * len / max).collect() } };
    let pos: Vec<usize> = thin(pos.len(), 1000).into_iter().map(|t| pos[t]).collect();
    let uidx = thin(nu, 5000);
    let a = |x: f64| (x / 150.0).asinh();
    let udark: Vec<Vec<f64>> = uidx.iter().map(|&i| dark.iter().map(|&j| a(unstained[i * d + j])).collect()).collect();
    let k = k.max(1).min(uidx.len());
    let mut diffs: Vec<Vec<f64>> = vec![Vec::with_capacity(pos.len()); d];
    let mut best: Vec<(f64, usize)> = Vec::with_capacity(k + 1);
    for &i in &pos {
        let q: Vec<f64> = dark.iter().map(|&j| a(ev[i * d + j])).collect();
        best.clear();
        for (u, ud) in udark.iter().enumerate() {
            let dist: f64 = q.iter().zip(ud).map(|(x, y)| (x - y) * (x - y)).sum();
            if best.len() < k || dist < best[best.len() - 1].0 {
                let at = best.partition_point(|b| b.0 <= dist);
                best.insert(at, (dist, u));
                best.truncate(k);
            }
        }
        for j in 0..d {
            let bg = best.iter().map(|&(_, u)| unstained[uidx[u] * d + j]).sum::<f64>() / best.len() as f64;
            diffs[j].push(ev[i * d + j] - bg);
        }
    }
    let sig: Vec<f64> = diffs.iter().map(|v| stats::median(v).max(0.0)).collect();
    if !(sig[pk] > 0.0) {
        out.ok = false;
        out.signature = None;
        out.reason = "positives are not brighter than their matched negatives".into();
        return (out, dark);
    }
    out.signature = Some(sig.iter().map(|v| v / sig[pk]).collect());
    (out, dark)
}

/// The events without those pinned at a detector's ceiling (kept as they are if too few would remain).
/// Returns (events, n, how many were saturated).
fn without_saturated(events: &[f64], n: usize, d: usize, saturation: Option<&[f64]>, min_pos: usize) -> (Vec<f64>, usize, usize) {
    let Some(ceil) = saturation else { return (events[..n * d].to_vec(), n, 0) };
    let keep = saturation_mask(events, n, d, Some(ceil), 0.999);
    let n_sat = keep.iter().filter(|k| !**k).count();
    let kept = n - n_sat;
    if kept < min_pos * 2 {
        return (events[..n * d].to_vec(), n, n_sat);
    }
    let mut e2 = Vec::with_capacity(kept * d);
    for i in 0..n {
        if keep[i] {
            e2.extend_from_slice(&events[i * d..(i + 1) * d]);
        }
    }
    (e2, kept, n_sat)
}

/// Positive events of a control: Otsu's threshold on the peak detector (asinh, cofactor 150).
fn split_positive(ev: &[f64], n: usize, d: usize, pk: usize) -> Option<(f64, Vec<bool>)> {
    let pkcol = column(ev, n, d, pk);
    let scaled: Vec<f64> = pkcol.iter().map(|x| (x / 150.0).asinh()).collect();
    let thr = otsu_np(&scaled)?;
    let thr_raw = thr.sinh() * 150.0;
    Some((thr_raw, pkcol.iter().map(|&x| x > thr_raw).collect()))
}

/// Does a control's spectrum stay the same from its dim to its bright events? The positives (as for
/// [`build_signature`]) are ranked on the peak detector; the signature of the dimmest third and of the brightest
/// third (median minus the baseline, as in [`build_signature`]) are compared by cosine. Below about 0.98 the
/// control is not one spectrum: a tandem dye breaking down, dim positives whose own autofluorescence is a large part
/// of their signal, or a mix of dyes or of cell types. Returns (cosine, events per third), or None when a third would hold fewer than `min_pos`.
pub fn brightness_consistency(events: &[f64], n: usize, d: usize, negative: Option<&[f64]>, min_pos: usize, saturation: Option<&[f64]>) -> Option<(f64, usize)> {
    let (ev, n, _) = without_saturated(events, n, d, saturation, min_pos);
    if n < 2 * min_pos {
        return None;
    }
    let pk = peak_detector(&ev, n, d);
    let (_, pos) = split_positive(&ev, n, d, pk)?;
    let mut idx: Vec<usize> = (0..n).filter(|&i| pos[i]).collect();
    let third = idx.len() / 3;
    if third < min_pos {
        return None;
    }
    idx.sort_by(|&a, &b| ev[a * d + pk].total_cmp(&ev[b * d + pk]));
    let base: Vec<f64> = match negative {
        Some(b) => b.to_vec(),
        None => {
            let neg: Vec<usize> = (0..n).filter(|&i| !pos[i]).collect();
            if neg.len() < min_pos {
                vec![0.0; d]
            } else {
                (0..d).map(|j| stats::median(&neg.iter().map(|&i| ev[i * d + j]).collect::<Vec<_>>())).collect()
            }
        }
    };
    let sig = |rows: &[usize]| -> Vec<f64> { (0..d).map(|j| (stats::median(&rows.iter().map(|&i| ev[i * d + j]).collect::<Vec<_>>()) - base[j]).max(0.0)).collect() };
    let (dim, bright) = (sig(&idx[..third]), sig(&idx[idx.len() - third..]));
    let dot: f64 = dim.iter().zip(&bright).map(|(a, b)| a * b).sum();
    let na = dim.iter().map(|a| a * a).sum::<f64>().sqrt();
    let nb = bright.iter().map(|b| b * b).sum::<f64>().sqrt();
    if na <= 0.0 || nb <= 0.0 {
        return None;
    }
    Some((dot / (na * nb), third))
}

#[derive(Debug, Clone)]
pub struct Qc {
    /// `f x f` cosine similarity of the signatures.
    pub cosine: Vec<f64>,
    /// Per-fluorophore collinearity index: 1.0 for an orthogonal set, growing without bound as a
    /// fluorophore becomes explainable by the others (unmixing then amplifies noise by that factor).
    pub collinearity: Vec<f64>,
    /// 2-norm condition number of `M`.
    pub condition: f64,
}

/// Norm of `v` after removing its projection onto span(`rows`), by modified Gram-Schmidt with
/// re-orthogonalisation. Rank-tolerant: a row already in the span adds nothing to the basis, so a
/// *dependent* set is handled rather than producing rounding garbage.
fn span_residual(rows: &[&[f64]], v: &[f64], rel_tol: f64) -> f64 {
    let norm = |x: &[f64]| x.iter().map(|a| a * a).sum::<f64>().sqrt();
    let project_out = |w: &mut Vec<f64>, basis: &[Vec<f64>]| {
        for _ in 0..2 {
            for q in basis {
                let dot: f64 = q.iter().zip(w.iter()).map(|(a, b)| a * b).sum();
                for (wi, qi) in w.iter_mut().zip(q) {
                    *wi -= dot * qi;
                }
            }
        }
    };
    let mut basis: Vec<Vec<f64>> = Vec::new();
    for r in rows {
        let mut w = r.to_vec();
        let n0 = norm(&w);
        project_out(&mut w, &basis);
        let n1 = norm(&w);
        if n0 > 0.0 && n1 > rel_tol * n0 {
            basis.push(w.iter().map(|x| x / n1).collect());
        }
    }
    let mut w = v.to_vec();
    project_out(&mut w, &basis);
    norm(&w)
}

/// Cosine similarity, collinearity index and condition number of a signature set `m (f x d)`.
///
/// Collinearity of row `i` is `||m_i|| / dist(m_i, span of the other rows)` = `sqrt((G^-1)_ii) ||m_i||`
/// for the Gram matrix `G = M M^T`, computed without inverting `G`. It is `inf` when a fluorophore lies
/// in the span of the others (to a relative 1e-9): such a set cannot be unmixed. (Inverting `G` instead
/// gives rounding garbage for a dependent set, which an earlier Python version clipped to 0.0.)
pub fn signature_qc(m: &[f64], f: usize, d: usize) -> Qc {
    const REL_TOL: f64 = 1e-9;
    let row = |i: usize| &m[i * d..(i + 1) * d];
    let norms: Vec<f64> = (0..f).map(|i| row(i).iter().map(|x| x * x).sum::<f64>().sqrt()).collect();
    let mut cosine = vec![0.0; f * f];
    for a in 0..f {
        for b in 0..f {
            let dot: f64 = (0..d).map(|j| m[a * d + j] * m[b * d + j]).sum();
            cosine[a * f + b] = dot / (norms[a].max(EPS) * norms[b].max(EPS));
        }
    }
    let collinearity = (0..f)
        .map(|i| {
            let others: Vec<&[f64]> = (0..f).filter(|&k| k != i).map(row).collect();
            let res = span_residual(&others, row(i), REL_TOL);
            if norms[i] == 0.0 || res <= REL_TOL * norms[i] { f64::INFINITY } else { norms[i] / res }
        })
        .collect();
    // 2-norm condition number from the singular values of M (not of the Gram matrix, which squares it)
    let condition = match linalg::singular_values(m, f, d) {
        _ if f > d => f64::INFINITY, // more dyes than detectors: no unique answer
        Ok(sv) if !sv.is_empty() => {
            let (hi, lo) = (sv[0], sv[sv.len() - 1]);
            if lo <= 0.0 { f64::INFINITY } else { hi / lo }
        }
        _ => f64::NAN,
    };
    Qc { cosine, collinearity, condition }
}

// ---- unmixing -----------------------------------------------------------------------------------

/// A weight is a variance: a missing or negative one would be floored to almost 0 and rule the fit.
fn check_weights(w: &[f64]) -> Result<(), SpectralError> {
    match w.iter().position(|v| !(*v >= 0.0)) {
        Some(j) => msg(format!("the weight of detector {} is {}, not a variance", j + 1, w[j])),
        None => Ok(()),
    }
}

/// `W (f x d)` with `abundances = events @ W^T`. `weights = None` is OLS; `Some(w)` is WLS with
/// `Omega = diag(w)`, floored so a silent detector cannot dominate.
pub fn unmixing_matrix(m: &[f64], f: usize, d: usize, weights: Option<&[f64]>) -> Result<Vec<f64>, SpectralError> {
    let mt = linalg::transpose(m, f, d);
    match weights {
        None => Ok(linalg::solve(&linalg::matmul(m, &mt, f, d, f), f, m, d)?),
        Some(w) => {
            if w.len() != d {
                return msg(format!("{} weights for {d} detectors", w.len()));
            }
            check_weights(w)?;
            let mw: Vec<f64> = (0..f * d).map(|idx| m[idx] / w[idx % d].max(EPS)).collect();
            Ok(linalg::solve(&linalg::matmul(&mw, &mt, f, d, f), f, &mw, d)?)
        }
    }
}

/// Per-detector mean of the (non-negative part of the) events, floored: the Poisson variance estimate.
pub fn poisson_weights(events: &[f64], n: usize, d: usize, floor: f64) -> Vec<f64> {
    (0..d).map(|j| ((0..n).map(|i| events[i * d + j].max(0.0)).sum::<f64>() / n.max(1) as f64).max(floor)).collect()
}

/// Unmix `events (n x d)` against `m (f x d)`. Returns `(abundances n x f, W f x d)`.
pub fn unmix(events: &[f64], n: usize, d: usize, m: &[f64], f: usize, method: Method, weights: Option<&[f64]>) -> Result<(Vec<f64>, Vec<f64>), SpectralError> {
    let w = match method {
        Method::Ols => unmixing_matrix(m, f, d, None)?,
        Method::Wls | Method::Nnls => {
            let own;
            let wt = match weights {
                Some(w) => w,
                None => {
                    own = poisson_weights(events, n, d, 1.0);
                    &own
                }
            };
            unmixing_matrix(m, f, d, Some(wt))?
        }
    };
    if method == Method::Nnls {
        let own;
        let wt = match weights {
            Some(w) => w,
            None => {
                own = poisson_weights(events, n, d, 1.0);
                &own
            }
        };
        let ab = nnls_abundances(events, n, d, m, f, wt)?;
        return Ok((ab, w));
    }
    let ab = linalg::matmul(events, &linalg::transpose(&w, f, d), n, d, f);
    Ok((ab, w))
}

/// Per-event non-negative weighted least squares: minimise sum_j (y_j - sum_k a_k M_kj)^2 / w_j with a >= 0.
fn nnls_abundances(events: &[f64], n: usize, d: usize, m: &[f64], f: usize, weights: &[f64]) -> Result<Vec<f64>, SpectralError> {
    if weights.len() != d {
        return msg(format!("{} weights for {d} detectors", weights.len()));
    }
    check_weights(weights)?;
    let sw: Vec<f64> = weights.iter().map(|w| 1.0 / w.max(EPS).sqrt()).collect();
    let mut a = vec![0.0; d * f];
    for j in 0..d {
        for k in 0..f {
            a[j * f + k] = sw[j] * m[k * d + j];
        }
    }
    let mut out = vec![0.0; n * f];
    let mut b = vec![0.0; d];
    for i in 0..n {
        for j in 0..d {
            b[j] = sw[j] * events[i * d + j];
        }
        let x = linalg::nnls(&a, d, f, &b)?;
        out[i * f..(i + 1) * f].copy_from_slice(&x);
    }
    Ok(out)
}

/// Root-sum-square residual per event: how much the model failed to explain.
pub fn residuals(events: &[f64], n: usize, d: usize, m: &[f64], f: usize, abundances: &[f64]) -> Vec<f64> {
    (0..n)
        .map(|i| {
            (0..d)
                .map(|j| {
                    let model: f64 = (0..f).map(|k| abundances[i * f + k] * m[k * d + j]).sum();
                    (events[i * d + j] - model).powi(2)
                })
                .sum::<f64>()
                .sqrt()
        })
        .collect()
}

/// Where a model leaves light unexplained.
#[derive(Debug, Clone, PartialEq)]
pub struct ResidualSummary {
    /// Median over the brighter half of events (by total signal) of |residual| / |event|: the share of an event's
    /// signal the model does not explain (the dimmer half is mostly noise, which no model explains).
    pub relative_median: f64,
    /// Per detector: sum of (measured - fitted) over sum of |measured|. Positive = more light than the model
    /// accounts for (a dye or autofluorescence it lacks); negative = the model puts light there that is not measured.
    /// Noise cancels in the sums; a systematic misfit does not.
    pub per_detector: Vec<f64>,
}

/// [`ResidualSummary`] of `events` against the model's `fitted` values (both n x d).
pub fn residual_summary(events: &[f64], fitted: &[f64], n: usize, d: usize) -> ResidualSummary {
    let norm = |v: &[f64]| v.iter().map(|x| x * x).sum::<f64>().sqrt();
    let size: Vec<f64> = (0..n).map(|i| norm(&events[i * d..(i + 1) * d])).collect();
    let cut = stats::median(&size);
    let rel: Vec<f64> = (0..n)
        .filter(|&i| size[i] > 0.0 && size[i] >= cut)
        .map(|i| norm(&(0..d).map(|j| events[i * d + j] - fitted[i * d + j]).collect::<Vec<_>>()) / size[i])
        .collect();
    let per_detector = (0..d)
        .map(|j| {
            let (num, den) = (0..n).fold((0.0, 0.0), |(a, b), i| (a + events[i * d + j] - fitted[i * d + j], b + events[i * d + j].abs()));
            if den > 0.0 { num / den } else { 0.0 }
        })
        .collect();
    ResidualSummary { relative_median: if rel.is_empty() { f64::NAN } else { stats::median(&rel) }, per_detector }
}

#[derive(Debug, Clone)]
pub struct AfResult {
    /// `n x (f + 1)`; the last column is the autofluorescence abundance.
    pub abundances: Vec<f64>,
    /// Chosen library entry per event.
    pub af_index: Vec<usize>,
    /// **Squared** residual of the chosen candidate (matches the Python reference).
    pub residual2: Vec<f64>,
}

/// Per-cell autofluorescence: unmix against `M` plus each library signature; keep the lowest residual
/// (the first candidate wins ties).
pub fn unmix_with_af(events: &[f64], n: usize, d: usize, m: &[f64], f: usize, lib: &[f64], k: usize, method: Method, weights: Option<&[f64]>) -> Result<AfResult, SpectralError> {
    let own;
    let w: Option<&[f64]> = match (method, weights) {
        (Method::Ols, _) => None,
        (Method::Wls | Method::Nnls, Some(w)) => Some(w),
        (Method::Wls | Method::Nnls, None) => {
            own = poisson_weights(events, n, d, 1.0);
            Some(&own)
        }
    };
    let (f1, mut abundances) = (f + 1, vec![0.0; n * (f + 1)]);
    let (mut af_index, mut best, mut residual2) = (vec![0usize; n], vec![f64::INFINITY; n], vec![f64::INFINITY; n]);
    // the candidates are compared by the same (weighted) misfit the fit itself minimises
    let iw: Vec<f64> = w.map_or_else(|| vec![1.0; d], |w| w.iter().map(|v| 1.0 / v.max(EPS)).collect());
    for c in 0..k {
        let mut mk = m.to_vec();
        mk.extend_from_slice(&lib[c * d..(c + 1) * d]);
        let wk = unmixing_matrix(&mk, f1, d, w)?;
        let constrained = if method == Method::Nnls { Some(nnls_abundances(events, n, d, &mk, f1, w.unwrap_or(&[]))?) } else { None };
        for i in 0..n {
            let ev = &events[i * d..(i + 1) * d];
            let ab: Vec<f64> = match &constrained {
                Some(c) => c[i * f1..(i + 1) * f1].to_vec(),
                None => (0..f1).map(|a| (0..d).map(|j| wk[a * d + j] * ev[j]).sum()).collect(),
            };
            let (mut res, mut plain) = (0.0, 0.0);
            for j in 0..d {
                let e = (ev[j] - (0..f1).map(|a| ab[a] * mk[a * d + j]).sum::<f64>()).powi(2);
                res += e * iw[j];
                plain += e;
            }
            if res < best[i] {
                best[i] = res;
                residual2[i] = plain;
                af_index[i] = c;
                abundances[i * f1..(i + 1) * f1].copy_from_slice(&ab);
            }
        }
    }
    Ok(AfResult { abundances, af_index, residual2 })
}

/// Cluster an unstained sample into up to `k` autofluorescence signatures (shape-based: spectra are
/// L2-normalised before clustering). Seeded and reproducible. Returns `(library k' x d, counts)`,
/// largest cluster first; `k'` may be smaller than `k` for a small sample.
pub fn extract_af_library(unstained: &[f64], n: usize, d: usize, k: usize, seed: u64, min_events: usize) -> Result<(Vec<f64>, Vec<usize>), SpectralError> {
    let rows: Vec<usize> = (0..n).filter(|&i| unstained[i * d..(i + 1) * d].iter().map(|x| x.max(0.0).powi(2)).sum::<f64>() > 0.0).collect();
    if rows.len() < min_events {
        return msg(format!("Unstained sample has only {} usable events (need >= {min_events}) for an autofluorescence library.", rows.len()));
    }
    let nn = rows.len();
    let e: Vec<f64> = rows.iter().flat_map(|&i| unstained[i * d..(i + 1) * d].iter().map(|x| x.max(0.0))).collect();
    let unit: Vec<f64> = (0..nn)
        .flat_map(|i| {
            let norm = e[i * d..(i + 1) * d].iter().map(|x| x * x).sum::<f64>().sqrt();
            e[i * d..(i + 1) * d].iter().map(move |x| x / norm)
        })
        .collect();
    let k = k.clamp(1, (nn / 50).max(1));
    let km = kmeans(&unit, nn, d, k, 10, 300, seed).map_err(SpectralError::Msg)?;
    let mut lib = Vec::new();
    let mut counts = Vec::new();
    for c in 0..k {
        let members: Vec<usize> = (0..nn).filter(|&i| km.labels[i] == c).collect();
        if members.is_empty() {
            continue;
        }
        let sig: Vec<f64> = (0..d).map(|j| stats::median(&members.iter().map(|&i| e[i * d + j]).collect::<Vec<_>>())).collect();
        let mx = sig.iter().cloned().fold(f64::MIN, f64::max).max(EPS);
        lib.push(sig.iter().map(|v| v / mx).collect::<Vec<f64>>());
        counts.push(members.len());
    }
    let mut order: Vec<usize> = (0..lib.len()).collect();
    order.sort_by_key(|&i| counts[i]); // stable ascending ...
    order.reverse(); // ... then largest first
    Ok((order.iter().flat_map(|&i| lib[i].clone()).collect(), order.iter().map(|&i| counts[i]).collect()))
}

/// How many autofluorescence signatures an unstained tube needs, from the data.
#[derive(Debug, Clone, PartialEq)]
pub struct AfCount {
    /// The chosen number.
    pub k: usize,
    /// Misfit for 1, 2, ... signatures (as far as they were tried): the share of the events' energy (sum of squared
    /// detector values) that the best-fitting single signature per event leaves unexplained, 1 - cos^2; the
    /// brightest 1% of events are left out.
    pub misfit: Vec<f64>,
}

/// Choose the number of autofluorescence signatures (1..=`max_k`): add one more while it cuts the misfit by at
/// least 10% of what is left and by at least 0.5% of the total energy, so a signature is only added when a real
/// group of cells needs it. Libraries come from [`extract_af_library`] (spherical k-means, seeded).
pub fn choose_af_count(unstained: &[f64], n: usize, d: usize, max_k: usize, seed: u64, min_events: usize) -> Result<AfCount, SpectralError> {
    let rows: Vec<&[f64]> = (0..n).map(|i| &unstained[i * d..(i + 1) * d]).collect();
    let mut energy: Vec<f64> = rows.iter().map(|r| r.iter().map(|x| x.max(0.0).powi(2)).sum()).collect();
    // the brightest 1% (aggregates, debris, saturated events) would carry most of the energy and decide alone:
    // they are left out of the misfit
    let cap = stats::percentile(&energy, 99.0);
    energy.iter_mut().filter(|e| **e > cap).for_each(|e| *e = 0.0);
    let total: f64 = energy.iter().sum();
    if !(total > 0.0) {
        return msg("the unstained tube has no positive signal to learn autofluorescence from");
    }
    let misfit_of = |lib: &[f64], k: usize| -> f64 {
        let units: Vec<Vec<f64>> = (0..k)
            .map(|c| {
                let s = &lib[c * d..(c + 1) * d];
                let norm = s.iter().map(|x| x * x).sum::<f64>().sqrt().max(EPS);
                s.iter().map(|x| x / norm).collect()
            })
            .collect();
        let left: f64 = rows
            .iter()
            .zip(&energy)
            .filter(|&(_, &e)| e > 0.0)
            .map(|(r, &e)| {
                let best = units.iter().map(|u| r.iter().zip(u).map(|(x, w)| x.max(0.0) * w).sum::<f64>().max(0.0).powi(2)).fold(0.0, f64::max);
                (e - best).max(0.0)
            })
            .sum();
        left / total
    };
    let mut misfit = Vec::new();
    let mut k = 1;
    for kk in 1..=max_k.max(1) {
        let (lib, counts) = extract_af_library(unstained, n, d, kk, seed, min_events)?;
        let got = counts.len();
        let m = misfit_of(&lib, got);
        if got < kk {
            break; // too few events for more clusters
        }
        if let Some(&prev) = misfit.last() {
            let prev: f64 = prev;
            if !(prev - m >= 0.10 * prev && prev - m >= 0.005) {
                misfit.push(m);
                break;
            }
            k = kk;
        }
        misfit.push(m);
    }
    Ok(AfCount { k, misfit })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    const D: usize = 12;

    fn sigs() -> Vec<f64> {
        let mut m = Vec::new();
        for pk in [1.0, 4.0, 7.0, 10.0] {
            m.extend((0..D).map(|x| (-0.5 * ((x as f64 - pk) / 1.4).powi(2)).exp()));
        }
        m
    }

    #[test]
    fn residuals_say_which_detector_holds_light_the_model_lacks() {
        // two dyes in the model; the events also carry a third dye (peak at detector 10) the model does not know
        let m = sigs();
        let model: Vec<f64> = m[..2 * D].to_vec();
        let mut rng = Rng::new(3);
        let n = 2000;
        let ev: Vec<f64> = (0..n)
            .flat_map(|_| {
                let (a, b, c) = (1000.0 * rng.next_f64(), 1000.0 * rng.next_f64(), 300.0 * rng.next_f64());
                (0..D).map(|j| a * m[j] + b * m[D + j] + c * m[3 * D + j] + 10.0 * (rng.next_f64() - 0.5)).collect::<Vec<f64>>()
            })
            .collect();
        let (ab, _) = unmix(&ev, n, D, &model, 2, Method::Ols, None).unwrap();
        let fitted: Vec<f64> = (0..n).flat_map(|i| (0..D).map(|j| ab[i * 2] * model[j] + ab[i * 2 + 1] * model[D + j]).collect::<Vec<f64>>()).collect();
        let r = residual_summary(&ev, &fitted, n, D);
        let worst = (0..D).max_by(|&a, &b| r.per_detector[a].total_cmp(&r.per_detector[b])).unwrap();
        assert!((9..=11).contains(&worst) && r.per_detector[worst] > 0.5, "{r:?}");
        assert!(r.relative_median > 0.05, "{r:?}");
        // the right model explains everything but the noise
        let full: Vec<f64> = m[..2 * D].iter().chain(&m[3 * D..4 * D]).copied().collect();
        let (ab, _) = unmix(&ev, n, D, &full, 3, Method::Ols, None).unwrap();
        let fitted: Vec<f64> = (0..n).flat_map(|i| (0..D).map(|j| (0..3).map(|k| ab[i * 3 + k] * full[k * D + j]).sum::<f64>()).collect::<Vec<f64>>()).collect();
        let r = residual_summary(&ev, &fitted, n, D);
        assert!(r.per_detector.iter().all(|x| x.abs() < 0.02) && r.relative_median < 0.02, "{r:?}");
    }

    #[test]
    fn a_control_whose_spectrum_changes_with_brightness_is_caught() {
        // one dye (peak at detector 4); in the second control the bright events carry a second spectrum too,
        // as a breaking tandem would (acceptor peak at detector 10 growing with brightness)
        let m = sigs();
        let mut rng = Rng::new(8);
        let make = |rng: &mut Rng, tandem: bool| -> Vec<f64> {
            (0..6000)
                .flat_map(|i| {
                    let amount = if i % 2 == 0 { 0.0 } else { 20.0 * (rng.next_f64() * 6.0).exp() };
                    let leak = if tandem { amount * amount / 4_000.0 } else { 0.0 };
                    (0..D).map(|j| amount * m[D + j] + leak * m[3 * D + j] + 20.0 * (rng.next_f64() - 0.5)).collect::<Vec<f64>>()
                })
                .collect()
        };
        let (c, k) = brightness_consistency(&make(&mut rng, false), 6000, D, None, 50, None).unwrap();
        assert!(c > 0.99 && k >= 300, "{c} {k}");
        let (c, _) = brightness_consistency(&make(&mut rng, true), 6000, D, None, 50, None).unwrap();
        assert!(c < 0.97, "{c}");
        assert!(brightness_consistency(&make(&mut rng, false)[..100 * D], 100, D, None, 50, None).is_none());
    }

    #[test]
    fn the_number_of_autofluorescence_signatures_follows_the_cells() {
        // two kinds of cells with different autofluorescence shapes, then one kind only
        let shapes = [sigs()[0..D].to_vec(), sigs()[2 * D..3 * D].to_vec()];
        let mut rng = Rng::new(5);
        let make = |rng: &mut Rng, kinds: usize| -> Vec<f64> {
            (0..4000)
                .flat_map(|i| {
                    let s = &shapes[i % kinds];
                    let amount = 500.0 * (0.3 * (rng.next_f64() - 0.5)).exp();
                    s.iter().map(|v| amount * v + 5.0 * (rng.next_f64() - 0.5)).collect::<Vec<f64>>()
                })
                .collect()
        };
        let two = choose_af_count(&make(&mut rng, 2), 4000, D, 6, 42, 100).unwrap();
        assert_eq!(two.k, 2, "{two:?}");
        assert!(two.misfit[1] < 0.2 * two.misfit[0], "{two:?}");
        let one = choose_af_count(&make(&mut rng, 1), 4000, D, 6, 42, 100).unwrap();
        assert_eq!(one.k, 1, "{one:?}");
        assert!(choose_af_count(&vec![0.0; 10 * D], 10, D, 6, 42, 5).is_err());
    }

    #[test]
    fn ols_is_wls_with_unit_weights_and_w_mt_is_identity() {
        let m = sigs();
        let (ols, wls) = (unmixing_matrix(&m, 4, D, None).unwrap(), unmixing_matrix(&m, 4, D, Some(&[1.0; D])).unwrap());
        for (a, b) in ols.iter().zip(&wls) {
            assert!((a - b).abs() < 1e-12);
        }
        let wmt = linalg::matmul(&ols, &linalg::transpose(&m, 4, D), 4, D, 4);
        for i in 0..4 {
            for j in 0..4 {
                assert!((wmt[i * 4 + j] - if i == j { 1.0 } else { 0.0 }).abs() < 1e-9, "W M^T != I");
            }
        }
    }

    #[test]
    fn unknown_method_and_bad_weights_are_errors() {
        assert!(Method::parse("nope").unwrap_err().to_string().contains("nope"));
        assert!(unmixing_matrix(&sigs(), 4, D, Some(&[1.0; 3])).is_err());
    }

    #[test]
    fn near_collinear_is_large_but_finite_and_a_dependent_set_is_infinite_not_zero() {
        let m = sigs();
        let mut rng = Rng::new(0);
        let noise: Vec<f64> = (0..D).map(|_| rng.next_f64()).collect();
        let mut near = m.clone();
        near.extend((0..D).map(|j| 0.97 * m[D + j] + 0.03 * noise[j]));
        let q = signature_qc(&near, 5, D);
        assert!(q.cosine[1 * 5 + 4] > 0.99);
        assert!(q.collinearity.iter().all(|c| c.is_finite()), "{:?}", q.collinearity);
        assert!(q.collinearity[1] > 5.0 * q.collinearity[0] && q.collinearity[4] > 5.0 * q.collinearity[0], "{:?}", q.collinearity);

        // a signature that is an exact combination of two others: rows 1, 2 and 4 are mutually
        // dependent -> infinite; the independent rows 0 and 3 stay small
        let mut dep = m.clone();
        dep.extend((0..D).map(|j| 0.97 * m[D + j] + 0.03 * m[2 * D + j]));
        let c = signature_qc(&dep, 5, D).collinearity;
        assert!(c[1].is_infinite() && c[2].is_infinite() && c[4].is_infinite(), "{c:?}");
        assert!(c[0].is_finite() && c[3].is_finite() && c[0] < 2.0 && c[3] < 2.0, "{c:?}");
        assert!(signature_qc(&dep, 5, D).condition > 1e12);
    }

    #[test]
    fn af_library_is_deterministic_and_finds_two_spectral_shapes() {
        let mut rng = Rng::new(2);
        let shapes = [(0..D).map(|j| if j < 6 { 1.0 } else { 0.1 }).collect::<Vec<f64>>(), (0..D).map(|j| if j >= 6 { 1.0 } else { 0.1 }).collect()];
        let mut ev = Vec::new();
        for i in 0..2000 {
            let s = &shapes[i % 2];
            let bright = 200.0 + 100.0 * rng.next_f64();
            ev.extend(s.iter().map(|x| bright * x * (1.0 + 0.05 * (rng.next_f64() - 0.5))));
        }
        let (a, ca) = extract_af_library(&ev, 2000, D, 2, 7, 200).unwrap();
        let (b, cb) = extract_af_library(&ev, 2000, D, 2, 7, 200).unwrap();
        assert_eq!((a.clone(), ca.clone()), (b, cb));
        assert_eq!(ca.iter().sum::<usize>(), 2000);
        // one entry is "left-heavy", the other "right-heavy"
        let left = |s: &[f64]| s[..6].iter().sum::<f64>() > s[6..].iter().sum::<f64>();
        assert_ne!(left(&a[..D]), left(&a[D..]));
        assert!(extract_af_library(&ev[..10 * D], 10, D, 2, 7, 200).is_err());
    }

    #[test]
    fn unmixing_recovers_truth_and_per_cell_af_beats_ignoring_af() {
        let m = sigs();
        let mut rng = Rng::new(3);
        let afs: Vec<f64> = (0..2 * D).map(|i| if (i / D == 0) == (i % D < 6) { 1.0 } else { 0.15 }).collect();
        let n = 3000;
        let (mut ev, mut truth) = (Vec::new(), Vec::new());
        for i in 0..n {
            let t: Vec<f64> = (0..4).map(|_| 2000.0 * rng.next_f64()).collect();
            let c = i % 2;
            ev.extend((0..D).map(|j| (0..4).map(|k| t[k] * m[k * D + j]).sum::<f64>() + 400.0 * afs[c * D + j]));
            truth.extend(t);
        }
        let (plain, _) = unmix(&ev, n, D, &m, 4, Method::Wls, None).unwrap();
        let af = unmix_with_af(&ev, n, D, &m, 4, &afs, 2, Method::Wls, None).unwrap();
        let err = |ab: &[f64], stride: usize| (0..n).map(|i| (0..4).map(|k| (ab[i * stride + k] - truth[i * 4 + k]).powi(2)).sum::<f64>()).sum::<f64>() / n as f64;
        let (e_plain, e_af) = (err(&plain, 4), err(&af.abundances, 5));
        assert!(e_af < e_plain * 0.01, "AF-aware error {e_af} vs ignoring AF {e_plain}");
        assert!((0..n).all(|i| af.af_index[i] == i % 2), "AF candidate chosen wrongly");
    }

    #[test]
    fn nnls_unmixing_never_goes_negative_and_agrees_with_wls_when_signal_is_strong() {
        use crate::rng::Rng;
        let (d, f, n) = (10usize, 3usize, 600usize);
        let m: Vec<f64> = (0..f).flat_map(|k| (0..d).map(move |j| (-0.5 * ((j as f64 - 1.0 - 3.5 * k as f64) / 1.6).powi(2)).exp())).collect();
        let mut rng = Rng::new(5);
        let mut gauss = || {
            let (u1, u2) = (rng.next_f64().max(1e-300), rng.next_f64());
            (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos()
        };
        let mut ev = vec![0.0; n * d];
        let mut truth = vec![0.0; n * f];
        for i in 0..n {
            // fluor 0 bright, fluor 1 sometimes, fluor 2 absent (true abundance 0): noise makes unconstrained estimates negative
            let a = [3000.0 * (1.0 + 0.2 * gauss()).abs(), if i % 3 == 0 { 800.0 } else { 0.0 }, 0.0];
            for k in 0..f {
                truth[i * f + k] = a[k];
            }
            for j in 0..d {
                let sig: f64 = (0..f).map(|k| a[k] * m[k * d + j]).sum();
                ev[i * d + j] = sig + (30.0 + 0.5 * sig.max(0.0)).sqrt() * gauss();
            }
        }
        let (ols, _) = unmix(&ev, n, d, &m, f, Method::Ols, None).unwrap();
        let (wls, _) = unmix(&ev, n, d, &m, f, Method::Wls, None).unwrap();
        let (nn, _) = unmix(&ev, n, d, &m, f, Method::Nnls, None).unwrap();
        assert!((0..n).filter(|&i| ols[i * f + 2] < 0.0).count() > n / 4, "plain least squares reports negative amounts of an absent fluorochrome");
        assert!(nn.iter().all(|&v| v >= 0.0), "NNLS never goes negative");
        // the bright fluorochrome is the same to within noise
        let rel = (0..n).map(|i| (nn[i * f] - wls[i * f]).abs() / 3000.0).sum::<f64>() / n as f64;
        assert!(rel < 0.02, "mean relative difference {rel}");
        assert_eq!(Method::parse("NNLS").unwrap(), Method::Nnls);
        // with per-cell autofluorescence the constrained path agrees on a clean library
        let lib: Vec<f64> = (0..d).map(|j| (-0.5 * ((j as f64 - 8.0) / 2.5).powi(2)).exp()).collect();
        let af = unmix_with_af(&ev, n, d, &m, f, &lib, 1, Method::Nnls, None).unwrap();
        assert!(af.abundances.iter().all(|&v| v >= 0.0) && af.residual2.len() == n);
        let _ = truth;
    }

    #[test]
    fn af_matched_negatives_remove_the_stained_cell_types_own_autofluorescence() {
        // two cell types: dim (AF 200) and bright (AF 2000), same AF spectrum shape; the dye stains only the bright
        // type. Against the unstained median the signature keeps the bright type's extra AF; matched negatives do not.
        let d = 6;
        let dye = [1.0, 0.4, 0.0, 0.0, 0.0, 0.0];
        let af = [0.1, 0.2, 0.5, 1.0, 0.8, 0.6];
        let mut rng = Rng::new(21);
        let cell = |stained: bool, bright: bool, rng: &mut Rng| -> Vec<f64> {
            let a = if bright { 2000.0 } else { 200.0 } * (0.8 + 0.4 * rng.next_f64());
            let x = if stained && bright { 20_000.0 * (0.7 + 0.6 * rng.next_f64()) } else { 0.0 };
            (0..d).map(|j| x * dye[j] + a * af[j] + 20.0 * (rng.next_f64() - 0.5)).collect()
        };
        let unstained: Vec<f64> = (0..4000).flat_map(|i| cell(false, i % 2 == 0, &mut rng)).collect();
        let control: Vec<f64> = (0..4000).flat_map(|i| cell(true, i % 2 == 0, &mut rng)).collect();
        let err = |sig: &[f64]| (0..d).map(|j| (sig[j] - dye[j]).abs()).fold(0.0, f64::max);
        let base: Vec<f64> = (0..d).map(|j| stats::median(&(0..4000).map(|i| unstained[i * d + j]).collect::<Vec<_>>())).collect();
        let plain = build_signature(&control, 4000, d, Some(&base), 50, None);
        let (matched, dark) = build_signature_af_matched(&control, 4000, d, &unstained, 4000, 50, None, 0.1, 5);
        assert!(plain.ok && matched.ok, "{} / {}", plain.reason, matched.reason);
        assert_eq!(dark, vec![2, 3, 4, 5]);
        let (ep, em) = (err(plain.signature.as_ref().unwrap()), err(matched.signature.as_ref().unwrap()));
        assert!(ep > 0.03 && em < 0.01 && em < ep / 4.0, "plain {ep:.4} ({:?}), matched {em:.4} ({:?})", plain.signature, matched.signature);
        // a dye that lights every detector leaves nothing to match on
        let flat: Vec<f64> = (0..2000).flat_map(|i| (0..d).map(move |_| if i % 2 == 0 { 5000.0 } else { 10.0 })).collect();
        let (none, _) = build_signature_af_matched(&flat, 2000, d, &unstained, 4000, 50, None, 0.1, 5);
        assert!(!none.ok && none.reason.contains("nothing dark"), "{}", none.reason);
    }
}
