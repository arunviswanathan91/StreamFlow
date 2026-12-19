//! TRU-OLS: unmix every event with only the dyes that are actually on it.
//!
//! Method source: Kmet & Novo, "Reducing Spreading: Removing the Impact of Irrelevant Dyes Improves Unmixed
//! Flow Cytometry Data", Cytometry Part A 107(9):573-586, 2025 (doi:10.1002/cyto.a.24957). Written from the
//! published abstract and public descriptions of the method; no code was taken from any implementation.
//!
//! Why: ordinary least-squares unmixing puts every dye of the panel into every event's model. A dye that is
//! not on a cell still gets an estimated amount, and because that estimate shares the cell's photon noise with
//! the dyes that ARE on it (most of all with dyes of a similar spectrum), it widens - spreads - their unmixed
//! distributions. Each dye added to the mixing matrix increases the variance of the others, present or not.
//! Removing the dyes a cell does not carry from that cell's model removes the spreading they inject.
//!
//! The procedure (as published in outline, details as documented here):
//! 1. Unmix an unstained (or otherwise negative) reference with the FULL mixing matrix. For every dye, the
//!    cutoff is a high percentile (default 99.5th, type-7) of that dye's unmixed amount in the reference: the
//!    largest amount noise alone produces in a cell that carries none of it.
//! 2. Unmix each event with the full matrix. A dye whose amount does not exceed its cutoff cannot be told from
//!    zero, so it is declared irrelevant for that event. Endmembers listed in `always_keep` (autofluorescence)
//!    are never dropped.
//! 3. Re-unmix the event with the relevant dyes only (the same OLS or WLS model, restricted to those rows).
//!    Irrelevant dyes are reported as zero by default.
//! 4. Optionally (`rounds > 1`) repeat step 2 on the re-unmixed amounts until no further dye drops out
//!    (backward elimination); a dropped dye is never added back. The single pass is the default because it is
//!    what the published outline describes.
//!
//! What could NOT be verified from the paper itself (its full text was not accessible): whether the authors
//! iterate, whether the cutoff is one-sided exactly as here, and how their "unstained control mapping" option
//! fills in dropped dyes. [`DroppedValue::UnstainedDraw`] is this module's own display aid in that spirit, not
//! a reproduction. A known consequence of the rule, true of any cutoff: a dim dye that IS present but whose
//! full-model amount falls below its cutoff is dropped and reported as zero, so populations close to the
//! cutoff are truncated. [`TruOlsSummary`] reports how often each dye was dropped so this is visible.
//!
//! Layout as in [`crate::spectral`]: events `n x d` row-major, signatures `f x d` (one dye per row).

use crate::linalg;
use crate::rng::Rng;
use crate::spectral::{unmixing_matrix, SpectralError};
use crate::stats;
use std::collections::HashMap;

const EPS: f64 = 1e-12;
/// Distinct relevant-dye sets whose inverse Gram matrix is remembered. Most cells of a panel share a few
/// dozen combinations; past this many the rest are solved directly instead of growing memory without bound.
const CACHE_LIMIT: usize = 4096;

fn err<T>(m: impl Into<String>) -> Result<T, SpectralError> {
    Err(SpectralError::Msg(m.into()))
}

/// What a dye that was dropped from an event's model is reported as.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DroppedValue {
    /// Exactly zero: the honest value of "not distinguishable from zero". Plots show a spike at 0.
    Zero,
    /// A seeded random draw from the reference's own amounts of that dye at or below its cutoff, so a negative
    /// population is drawn with the spread an unstained cell has instead of a spike. A display aid only: these
    /// values carry no information about the event. Reproducible for a given seed and input order.
    UnstainedDraw { seed: u64 },
}

#[derive(Debug, Clone, PartialEq)]
pub struct TruOlsConfig {
    /// Percentile (0-100, type-7) of a dye's amount in the negative reference used as its cutoff.
    pub percentile: f64,
    /// Endmembers never dropped (autofluorescence; anything known to be on every cell).
    pub always_keep: Vec<usize>,
    /// 1 = drop once and re-unmix (default). More repeats the drop test on the re-unmixed amounts.
    pub rounds: usize,
    pub dropped: DroppedValue,
}

impl Default for TruOlsConfig {
    fn default() -> Self {
        TruOlsConfig { percentile: 99.5, always_keep: Vec::new(), rounds: 1, dropped: DroppedValue::Zero }
    }
}

/// Per-dye cutoffs learned from a negative reference.
#[derive(Debug, Clone, PartialEq)]
pub struct Cutoffs {
    /// Amount above which a dye counts as present (one per signature row).
    pub cutoff: Vec<f64>,
    pub percentile: f64,
    pub n_reference: usize,
    /// The reference's full-model amounts of each dye at or below its cutoff, sorted (for
    /// [`DroppedValue::UnstainedDraw`]).
    pub reference_below: Vec<Vec<f64>>,
}

/// Unmix a negative reference (`reference`, `n x d`, ideally an unstained tube of the same cells) with the full
/// matrix `m (f x d)` and take each dye's `percentile` (type-7) as its cutoff. `weights` as in
/// [`unmixing_matrix`]: `None` is OLS, `Some` is WLS with that per-detector variance; use the SAME weights
/// when unmixing the sample, or the cutoffs describe a different estimator.
pub fn cutoffs_from_reference(reference: &[f64], n: usize, d: usize, m: &[f64], f: usize, weights: Option<&[f64]>, percentile: f64) -> Result<Cutoffs, SpectralError> {
    if reference.len() != n * d || m.len() != f * d {
        return err(format!("the reference has {} values and the signatures {} for {n} events, {f} dyes and {d} detectors; they do not match", reference.len(), m.len()));
    }
    if !(percentile > 0.0 && percentile < 100.0) {
        return err(format!("the cutoff percentile must lie between 0 and 100 (got {percentile})"));
    }
    // fewer than this and the 99.5th percentile is decided by one or two events
    if n < 50 {
        return err(format!("the negative reference has only {n} events; at least 50 (better thousands) are needed to set a cutoff"));
    }
    if let Some(i) = reference.iter().position(|v| !v.is_finite()) {
        return err(format!("the negative reference contains a non-finite value (event {})", i / d.max(1)));
    }
    let u = unmixing_matrix(m, f, d, weights)?;
    let ab = linalg::matmul(reference, &linalg::transpose(&u, f, d), n, d, f);
    let mut cutoff = Vec::with_capacity(f);
    let mut reference_below = Vec::with_capacity(f);
    for k in 0..f {
        let col: Vec<f64> = (0..n).map(|i| ab[i * f + k]).collect();
        let c = stats::percentile(&col, percentile);
        let mut below: Vec<f64> = col.into_iter().filter(|v| *v <= c).collect();
        below.sort_by(f64::total_cmp);
        cutoff.push(c);
        reference_below.push(below);
    }
    Ok(Cutoffs { cutoff, percentile, n_reference: n, reference_below })
}

#[derive(Debug, Clone, PartialEq)]
pub struct TruOlsSummary {
    /// Events in which each dye was dropped (always 0 for `always_keep` endmembers).
    pub dropped_count: Vec<usize>,
    pub dropped_fraction: Vec<f64>,
    /// Mean number of endmembers kept per event.
    pub mean_relevant: f64,
    /// Number of distinct relevant-dye sets seen.
    pub distinct_sets: usize,
    /// Events whose model changed in a second or later round (0 when `rounds == 1`).
    pub changed_after_first_round: usize,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TruOlsResult {
    /// `n x f` amounts; a dropped dye holds the [`DroppedValue`].
    pub abundances: Vec<f64>,
    /// `n x f`: true where the dye was kept in that event's final model.
    pub relevant: Vec<bool>,
    pub summary: TruOlsSummary,
}

/// The weighted Gram matrix `G = M Omega^-1 M^T` and `M Omega^-1` (`f x d`), with the weight floor used by
/// [`unmixing_matrix`], so a restricted model is the full model with rows removed.
fn weighted_parts(m: &[f64], f: usize, d: usize, weights: Option<&[f64]>) -> (Vec<f64>, Vec<f64>) {
    let mw: Vec<f64> = match weights {
        None => m.to_vec(),
        Some(w) => (0..f * d).map(|idx| m[idx] / w[idx % d].max(EPS)).collect(),
    };
    let g = linalg::matmul(&mw, &linalg::transpose(m, f, d), f, d, f);
    (g, mw)
}

fn mask_key(keep: &[bool]) -> Vec<u64> {
    let mut key = vec![0u64; keep.len().div_ceil(64)];
    for (k, &on) in keep.iter().enumerate() {
        if on {
            key[k / 64] |= 1 << (k % 64);
        }
    }
    key
}

/// Solve the restricted normal equations `G_S x_S = b_S` for the kept set `S`, remembering `G_S^-1`.
fn solve_subset(g: &[f64], f: usize, keep: &[bool], b: &[f64], cache: &mut HashMap<Vec<u64>, Vec<f64>>) -> Result<Vec<f64>, SpectralError> {
    let idx: Vec<usize> = (0..f).filter(|&k| keep[k]).collect();
    let s = idx.len();
    let mut out = vec![0.0; f];
    if s == 0 {
        return Ok(out);
    }
    let bs: Vec<f64> = idx.iter().map(|&k| b[k]).collect();
    let key = mask_key(keep);
    let xs = if let Some(inv) = cache.get(&key) {
        linalg::matmul(inv, &bs, s, s, 1)
    } else {
        let gs: Vec<f64> = idx.iter().flat_map(|&a| idx.iter().map(move |&c| g[a * f + c])).collect();
        // a principal submatrix of a positive-definite Gram matrix is positive definite, so this only fails
        // when the full matrix was already (nearly) singular
        let inv = linalg::invert(&gs, s)?;
        let x = linalg::matmul(&inv, &bs, s, s, 1);
        if cache.len() < CACHE_LIMIT {
            cache.insert(key, inv);
        }
        x
    };
    for (pos, &k) in idx.iter().enumerate() {
        out[k] = xs[pos];
    }
    Ok(out)
}

/// TRU-OLS unmixing of `events (n x d)` against `m (f x d)` with the cutoffs of a negative reference.
/// `weights` must be the ones the cutoffs were computed with (`None` = OLS).
#[allow(clippy::too_many_arguments)]
pub fn unmix_truols(events: &[f64], n: usize, d: usize, m: &[f64], f: usize, weights: Option<&[f64]>, cutoffs: &Cutoffs, cfg: &TruOlsConfig) -> Result<TruOlsResult, SpectralError> {
    if events.len() != n * d || m.len() != f * d {
        return err(format!("the events have {} values and the signatures {} for {n} events, {f} dyes and {d} detectors; they do not match", events.len(), m.len()));
    }
    if cutoffs.cutoff.len() != f {
        return err(format!("{} cutoffs were given for {f} dyes; compute them from the reference with the same signatures", cutoffs.cutoff.len()));
    }
    if let Some(&k) = cfg.always_keep.iter().find(|&&k| k >= f) {
        return err(format!("always_keep names endmember {k}, but there are only {f}"));
    }
    if let Some(w) = weights {
        if w.len() != d {
            return err(format!("{} weights for {d} detectors", w.len()));
        }
    }
    if let Some(i) = events.iter().position(|v| !v.is_finite()) {
        return err(format!("event {} contains a non-finite value", i / d.max(1)));
    }
    let rounds = cfg.rounds.max(1);
    let full = unmixing_matrix(m, f, d, weights)?;
    let (g, mw) = weighted_parts(m, f, d, weights);
    let mut fixed = vec![false; f];
    for &k in &cfg.always_keep {
        fixed[k] = true;
    }
    let mut rng = match cfg.dropped {
        DroppedValue::UnstainedDraw { seed } => Some(Rng::new(seed)),
        DroppedValue::Zero => None,
    };
    let mut cache: HashMap<Vec<u64>, Vec<f64>> = HashMap::new();
    let mut sets: HashMap<Vec<u64>, usize> = HashMap::new();
    let mut abundances = vec![0.0; n * f];
    let mut relevant = vec![false; n * f];
    let mut dropped_count = vec![0usize; f];
    let mut changed_after_first_round = 0usize;
    let mut kept_total = 0usize;
    for i in 0..n {
        let y = &events[i * d..(i + 1) * d];
        let mut x: Vec<f64> = (0..f).map(|k| (0..d).map(|j| full[k * d + j] * y[j]).sum()).collect();
        let b: Vec<f64> = (0..f).map(|k| (0..d).map(|j| mw[k * d + j] * y[j]).sum()).collect();
        let mut keep = vec![true; f];
        for round in 0..rounds {
            let mut changed = false;
            for k in 0..f {
                if keep[k] && !fixed[k] && !(x[k] > cutoffs.cutoff[k]) {
                    keep[k] = false;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
            if round > 0 {
                changed_after_first_round += 1;
            }
            x = solve_subset(&g, f, &keep, &b, &mut cache)?;
        }
        *sets.entry(mask_key(&keep)).or_insert(0) += 1;
        for k in 0..f {
            relevant[i * f + k] = keep[k];
            if keep[k] {
                kept_total += 1;
                abundances[i * f + k] = x[k];
            } else {
                dropped_count[k] += 1;
                abundances[i * f + k] = match rng.as_mut() {
                    None => 0.0,
                    Some(r) => {
                        let pool = &cutoffs.reference_below[k];
                        if pool.is_empty() { 0.0 } else { pool[r.below(pool.len())] }
                    }
                };
            }
        }
    }
    let nn = n.max(1) as f64;
    let dropped_fraction: Vec<f64> = dropped_count.iter().map(|&c| c as f64 / nn).collect();
    let mut notes = Vec::new();
    if cutoffs.n_reference < 1000 {
        notes.push(format!(
            "The cutoffs come from only {} reference events, so the {}th percentile rests on a handful of them; a larger unstained tube gives steadier cutoffs.",
            cutoffs.n_reference, cutoffs.percentile
        ));
    }
    for k in 0..f {
        if fixed[k] || n == 0 {
            continue;
        }
        if dropped_fraction[k] > 0.99 {
            notes.push(format!("Dye {k} was dropped from {:.1}% of events: it is on almost no cell above the unstained level. Check that it belongs to this panel and that the control is right.", 100.0 * dropped_fraction[k]));
        } else if dropped_count[k] == 0 {
            notes.push(format!("Dye {k} was never dropped: every event carries more of it than the reference's cutoff. If it should be negative on some cells, the reference may not match these cells (autofluorescence?)."));
        }
    }
    Ok(TruOlsResult {
        abundances,
        relevant,
        summary: TruOlsSummary { dropped_count, dropped_fraction, mean_relevant: kept_total as f64 / nn, distinct_sets: sets.len(), changed_after_first_round, notes },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spectral::{unmix, Method};

    struct Gauss(Rng);
    impl Gauss {
        fn next(&mut self) -> f64 {
            let (u1, u2) = (self.0.next_f64().max(1e-300), self.0.next_f64());
            (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos()
        }
    }

    const D: usize = 32;
    /// Ten dyes with three highly similar pairs (cosine about 0.98) plus one broad autofluorescence endmember
    /// (last row). Synthetic Gaussian-shaped spectra, each with a small second bump as cross-laser excitation
    /// gives real dyes.
    fn panel() -> (Vec<f64>, usize) {
        let peaks = [2.0, 2.6, 7.0, 11.0, 11.6, 16.0, 20.0, 24.0, 24.6, 29.0];
        let mut m = Vec::new();
        for (k, &p) in peaks.iter().enumerate() {
            let second = (p + 9.0 + k as f64 * 0.7) % D as f64;
            let row: Vec<f64> = (0..D).map(|j| {
                let x = j as f64;
                (-0.5 * ((x - p) / 2.0).powi(2)).exp() + 0.15 * (-0.5 * ((x - second) / 2.5).powi(2)).exp()
            }).collect();
            let top = row.iter().cloned().fold(0.0, f64::max);
            m.extend(row.iter().map(|v| v / top));
        }
        let af: Vec<f64> = (0..D).map(|j| 0.3 + (-0.5 * ((j as f64 - 9.0) / 8.0).powi(2)).exp()).collect();
        let top = af.iter().cloned().fold(0.0, f64::max);
        m.extend(af.iter().map(|v| v / top));
        (m, peaks.len() + 1)
    }

    /// Detector signal with Poisson-like noise: variance = read noise^2 + signal (gain 1).
    fn observe(m: &[f64], f: usize, a: &[f64], g: &mut Gauss) -> Vec<f64> {
        (0..D).map(|j| {
            let s: f64 = (0..f).map(|k| a[k] * m[k * D + j]).sum();
            s + (25.0f64.powi(2) + s.max(0.0)).sqrt() * g.next()
        }).collect()
    }

    fn simulate(n: usize, seed: u64, stained: bool) -> (Vec<f64>, Vec<f64>) {
        let (m, f) = panel();
        let mut g = Gauss(Rng::new(seed));
        let (mut ev, mut truth) = (Vec::with_capacity(n * D), Vec::with_capacity(n * f));
        for _ in 0..n {
            let mut a = vec![0.0; f];
            if stained {
                for k in 0..f - 1 {
                    if g.0.next_f64() < 0.35 {
                        a[k] = 4000.0 + 16000.0 * g.0.next_f64();
                    }
                }
            }
            a[f - 1] = 300.0 * (1.0 + 0.2 * g.next()).max(0.2);
            ev.extend(observe(&m, f, &a, &mut g));
            truth.extend(a);
        }
        (ev, truth)
    }

    #[test]
    fn truols_removes_spreading_from_absent_dyes_and_leaves_present_dyes_unbiased() {
        let (m, f) = panel();
        let qc = crate::spectral::signature_qc(&m, f, D);
        assert!(qc.cosine[0 * f + 1] > 0.95 && qc.cosine[3 * f + 4] > 0.95 && qc.cosine[7 * f + 8] > 0.95, "the panel must contain highly similar pairs");
        let (reference, _) = simulate(5000, 11, false);
        let cut = cutoffs_from_reference(&reference, 5000, D, &m, f, None, 99.5).unwrap();
        let n = 20000;
        let (ev, truth) = simulate(n, 12, true);
        let cfg = TruOlsConfig { always_keep: vec![f - 1], ..Default::default() };
        let tru = unmix_truols(&ev, n, D, &m, f, None, &cut, &cfg).unwrap();
        let (ols, _) = unmix(&ev, n, D, &m, f, Method::Ols, None).unwrap();

        let mut report = String::new();
        let (mut neg_ratio, mut err_ratio, mut biases) = (Vec::new(), Vec::new(), Vec::new());
        for k in 0..f - 1 {
            let absent: Vec<usize> = (0..n).filter(|&i| truth[i * f + k] == 0.0).collect();
            let present: Vec<usize> = (0..n).filter(|&i| truth[i * f + k] > 0.0).collect();
            let sd_neg = |ab: &[f64]| stats::sd(&absent.iter().map(|&i| ab[i * f + k]).collect::<Vec<_>>());
            let errs = |ab: &[f64]| present.iter().map(|&i| ab[i * f + k] - truth[i * f + k]).collect::<Vec<_>>();
            let (e_ols, e_tru) = (errs(&ols), errs(&tru.abundances));
            let (sd_ols, sd_tru) = (stats::sd(&e_ols), stats::sd(&e_tru));
            let (bias_tru, bias_ols) = (stats::mean(&e_tru), stats::mean(&e_ols));
            let se = sd_ols / (present.len() as f64).sqrt();
            report += &format!(
                "dye {k}: true-negative SD OLS {:.0} -> TRU-OLS {:.0}; present-dye error SD {:.0} -> {:.0}; bias {:.1} -> {:.1} (SE {:.1}); dropped {:.1}%\n",
                sd_neg(&ols), sd_neg(&tru.abundances), sd_ols, sd_tru, bias_ols, bias_tru, se, 100.0 * tru.summary.dropped_fraction[k]
            );
            neg_ratio.push(sd_neg(&tru.abundances) / sd_neg(&ols));
            err_ratio.push(sd_tru / sd_ols);
            biases.push((bias_tru, sd_ols));
            // no present cell is lost to the cutoff at these levels
            let lost = present.iter().filter(|&&i| !tru.relevant[i * f + k]).count();
            assert!(lost * 1000 < present.len(), "dye {k}: {lost} present events dropped\n{report}");
        }
        eprintln!("{report}summary: mean relevant {:.2} of {f}, {} distinct sets", tru.summary.mean_relevant, tru.summary.distinct_sets);
        // present dyes stay unbiased to within noise: the mean error is a small fraction of one error SD. It is
        // not exactly zero: an absent dye is dropped only when its full-model amount falls at or below its
        // cutoff, so the dropped cells are a truncated sample whose correlated error shifts the dyes kept (a
        // selection effect of the cutoff rule itself, largest on bright cells, whose noise the unstained
        // cutoff underestimates).
        for (k, &(b, s)) in biases.iter().enumerate() {
            assert!(b.abs() < 0.25 * s, "dye {k} biased by TRU-OLS: {b} (OLS error SD {s})\n{report}");
        }
        // spreading in true-negative cells falls for every dye, and the error of present dyes falls overall
        assert!(neg_ratio.iter().all(|&r| r < 0.8), "negative SD ratios {neg_ratio:?}\n{report}");
        let mean_err_ratio = err_ratio.iter().sum::<f64>() / err_ratio.len() as f64;
        assert!(mean_err_ratio < 0.9 && err_ratio.iter().all(|&r| r < 1.02), "present-dye error SD ratios {err_ratio:?}\n{report}");
        // the similar pairs gain most: their partner is the main source of spreading
        for k in [0, 1, 3, 4, 7, 8] {
            assert!(err_ratio[k] < 0.85, "similar-pair dye {k}: ratio {}\n{report}", err_ratio[k]);
        }
        // autofluorescence is never dropped; masks are consistent with the abundances
        assert_eq!(tru.summary.dropped_count[f - 1], 0);
        assert!((0..n * f).all(|i| tru.relevant[i] || tru.abundances[i] == 0.0));
    }

    #[test]
    fn single_pass_iteration_and_draws_are_deterministic_and_consistent() {
        let (m, f) = panel();
        let (reference, _) = simulate(2000, 21, false);
        let cut = cutoffs_from_reference(&reference, 2000, D, &m, f, None, 99.5).unwrap();
        let (ev, _) = simulate(3000, 22, true);
        let keep_af = vec![f - 1];
        let one = unmix_truols(&ev, 3000, D, &m, f, None, &cut, &TruOlsConfig { always_keep: keep_af.clone(), ..Default::default() }).unwrap();
        let many = unmix_truols(&ev, 3000, D, &m, f, None, &cut, &TruOlsConfig { always_keep: keep_af.clone(), rounds: 10, ..Default::default() }).unwrap();
        // more rounds only ever drop more
        assert!((0..3000 * f).all(|i| one.relevant[i] || !many.relevant[i]));
        assert!(many.summary.mean_relevant <= one.summary.mean_relevant);
        let cfg = TruOlsConfig { always_keep: keep_af, dropped: DroppedValue::UnstainedDraw { seed: 5 }, ..Default::default() };
        let a = unmix_truols(&ev, 3000, D, &m, f, None, &cut, &cfg).unwrap();
        let b = unmix_truols(&ev, 3000, D, &m, f, None, &cut, &cfg).unwrap();
        assert_eq!(a, b, "seeded draws are reproducible");
        assert_eq!(a.relevant, one.relevant, "the display fill does not change which dyes are kept");
        for i in 0..3000 * f {
            if !a.relevant[i] {
                assert!(a.abundances[i] <= cut.cutoff[i % f], "a drawn value lies at or below its cutoff");
            } else {
                assert_eq!(a.abundances[i], one.abundances[i]);
            }
        }
    }

    #[test]
    fn a_cell_with_every_dye_is_plain_ols_and_wls_works_too() {
        let (m, f) = panel();
        let (reference, _) = simulate(2000, 31, false);
        let mut g = Gauss(Rng::new(32));
        let a: Vec<f64> = (0..f).map(|k| if k + 1 == f { 300.0 } else { 20000.0 }).collect();
        let ev = observe(&m, f, &a, &mut g);
        let cut = cutoffs_from_reference(&reference, 2000, D, &m, f, None, 99.5).unwrap();
        let keep_af = TruOlsConfig { always_keep: vec![f - 1], ..Default::default() };
        let r = unmix_truols(&ev, 1, D, &m, f, None, &cut, &keep_af).unwrap();
        let (ols, _) = unmix(&ev, 1, D, &m, f, Method::Ols, None).unwrap();
        assert!(r.relevant.iter().all(|&k| k));
        for k in 0..f {
            assert!((r.abundances[k] - ols[k]).abs() < 1e-9 * ols[k].abs().max(1.0));
        }
        let w = crate::spectral::poisson_weights(&reference, 2000, D, 1.0);
        let cw = cutoffs_from_reference(&reference, 2000, D, &m, f, Some(&w), 99.5).unwrap();
        assert!(unmix_truols(&ev, 1, D, &m, f, Some(&w), &cw, &TruOlsConfig::default()).is_ok());
    }

    #[test]
    fn bad_inputs_are_plain_errors() {
        let (m, f) = panel();
        let (reference, _) = simulate(100, 41, false);
        assert!(cutoffs_from_reference(&reference, 10, D, &m, f, None, 99.5).is_err());
        assert!(cutoffs_from_reference(&reference, 100, D, &m, f, None, 100.0).is_err());
        let cut = cutoffs_from_reference(&reference, 100, D, &m, f, None, 99.5).unwrap();
        let mut ev = reference[..D].to_vec();
        ev[3] = f64::NAN;
        assert!(unmix_truols(&ev, 1, D, &m, f, None, &cut, &TruOlsConfig::default()).unwrap_err().to_string().contains("non-finite"));
        let cfg = TruOlsConfig { always_keep: vec![f], ..Default::default() };
        assert!(unmix_truols(&reference[..D], 1, D, &m, f, None, &cut, &cfg).is_err());
        let r = unmix_truols(&reference[..D], 1, D, &m, f, None, &cut, &TruOlsConfig::default()).unwrap();
        assert!(r.summary.notes.iter().any(|n| n.contains("only 100 reference events")));
    }
}
