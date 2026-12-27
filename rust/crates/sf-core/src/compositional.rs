//! Compositional statistics for population frequencies.
//!
//! Why this module exists: the frequencies of a gating tree's populations are a *composition*. They sum to a
//! whole, so an expansion of CD8 T cells lowers the CD4 percentage even when not one CD4 cell changed. A test run
//! on each percentage on its own reads that closure effect as a real change. The tools here work on log-ratios
//! (Aitchison 1986), where only relative information is used, and every test treats the *sample* (or subject) as
//! the replicate, never the cell.
//!
//! Contents, each written from the cited paper's formulas:
//!
//! * Zero handling: multiplicative replacement (Martín-Fernández, Barceló-Vidal & Pawlowsky-Glahn, Math. Geol.
//!   35:253-278, 2003), delta = 0.65 x detection limit by default, or a pseudo-count. Log-ratios need every part
//!   to be positive; a population with no events in one sample is a "below detection" zero, not a true absence.
//! * Closure, CLR and its inverse, ILR in pivot coordinates (an orthonormal Helmert-type basis; Egozcue,
//!   Pawlowsky-Glahn, Mateu-Figueras & Barceló-Vidal, Math. Geol. 35:279-300, 2003) and its inverse, ALR with a
//!   chosen reference part, and the Aitchison distance.
//! * Per-population CLR tests between groups: Welch's t (two groups) or one-way ANOVA (more), via
//!   [`crate::ptest`]. The caller adjusts the p-values (`ptest::p_adjust`).
//! * PERMANOVA (Anderson, Austral Ecology 26:32-46, 2001) on the Aitchison distance, reusing
//!   [`crate::crossentropy::permanova`] and adding restricted permutations within strata (blocks, e.g. the
//!   subjects of a paired design).
//! * PERMDISP (Anderson, Biometrics 62:245-253, 2006): distance of each sample to its group centroid in
//!   principal-coordinate space, then an ANOVA on those distances with a permutation p. PERMANOVA cannot tell a
//!   shift in location from a difference in spread; PERMDISP checks the spread.
//! * The CODAK kernel test (Rudra, Baxter, Hsieh & Ghosh, "Compositional Data Analysis using Kernels in mass
//!   cytometry data", Bioinformatics Advances 2(1), vbac003, 2022): the kernel distance covariance
//!   `tr(K H L H) / n^2`, which is the biased HSIC estimator of Gretton, Fukumizu, Teo, Song, Schölkopf & Smola
//!   ("A Kernel Statistical Test of Independence", NIPS 20, 2008), with a permutation p.
//! * Dirichlet-multinomial: maximum-likelihood alpha (Minka, "Estimating a Dirichlet distribution", 2000/2012,
//!   fixed-point iteration for the Polya distribution, polished with Newton steps on its diagonal-plus-rank-one
//!   Hessian), the log-likelihood, and a likelihood-ratio test of one shared alpha against one alpha per group.
//!
//! Layout: a data set is `&[Vec<f64>]`, one row per sample, one column per part (population). Group labels are
//! `0..g` with no gaps. Distance matrices are `n x n`, row-major, as in [`crate::crossentropy`].

use crate::crossentropy::{self, Permanova};
use crate::distrib::{chi2_sf, f_sf};
use crate::htest::ln_gamma;
use crate::ptest;
use crate::rng::Rng;

// ---- checks -------------------------------------------------------------------------------------------------

fn check_rows(rows: &[Vec<f64>], what: &str) -> Result<usize, String> {
    let first = rows.first().ok_or_else(|| format!("{what} needs at least one sample."))?;
    let k = first.len();
    if k < 2 {
        return Err(format!("{what} needs at least two populations (parts) per sample."));
    }
    for (i, r) in rows.iter().enumerate() {
        if r.len() != k {
            return Err(format!("{what}: sample {i} has {} populations, sample 0 has {k}; every sample needs the same populations.", r.len()));
        }
        if r.iter().any(|v| !v.is_finite()) {
            return Err(format!("{what}: sample {i} has a value that is not a finite number."));
        }
    }
    Ok(k)
}

fn check_positive(x: &[f64], what: &str) -> Result<(), String> {
    if x.len() < 2 {
        return Err(format!("{what} needs a composition with at least two parts."));
    }
    if x.iter().any(|v| !(v.is_finite() && *v > 0.0)) {
        return Err(format!("{what} needs every part to be a positive number; replace zeros first (replace_zeros)."));
    }
    Ok(())
}

/// Number of groups, after checking that labels run `0..g` with no gaps and match the sample count.
fn check_groups(group: &[usize], n: usize) -> Result<usize, String> {
    if group.len() != n {
        return Err(format!("There are {n} samples but {} group labels.", group.len()));
    }
    let g = group.iter().max().map_or(0, |m| m + 1);
    if (0..g).any(|l| !group.contains(&l)) {
        return Err("Group labels must be 0, 1, ... with no gaps.".into());
    }
    if g < 2 {
        return Err("A comparison needs at least two groups.".into());
    }
    Ok(g)
}

fn mean(v: &[f64]) -> f64 {
    v.iter().sum::<f64>() / v.len() as f64
}

// ---- zero handling ------------------------------------------------------------------------------------------

/// How zeros are made positive before log-ratios are taken.
#[derive(Debug, Clone, PartialEq)]
pub enum ZeroHandling {
    /// Multiplicative replacement (Martín-Fernández et al. 2003). Each zero becomes `delta = fraction x detection
    /// limit`, and the non-zero parts of that sample shrink by the same factor `1 - sum(delta)`, so their ratios
    /// to each other are untouched. `detection_limit` is a proportion; `None` means one event out of the
    /// sample's total (the natural limit when the rows are event counts). The paper's recommended fraction is 0.65.
    Multiplicative { fraction: f64, detection_limit: Option<f64> },
    /// Add the same count to every part of every sample, then close. Simple, but it changes every ratio a little.
    PseudoCount(f64),
}

impl Default for ZeroHandling {
    fn default() -> Self {
        ZeroHandling::Multiplicative { fraction: 0.65, detection_limit: None }
    }
}

/// Zero-free compositions, closed to 1, and what was done to get them.
#[derive(Debug, Clone, PartialEq)]
pub struct Replaced {
    pub data: Vec<Vec<f64>>,
    /// Zeros that were replaced, over all samples.
    pub zeros_replaced: usize,
    /// Zeros per part (population), so a population that is mostly zero can be named.
    pub zeros_per_part: Vec<usize>,
    pub method: String,
}

/// Replace the zeros of each sample (counts or proportions; rows are closed first) and close to 1.
pub fn replace_zeros(rows: &[Vec<f64>], how: &ZeroHandling) -> Result<Replaced, String> {
    let k = check_rows(rows, "Zero replacement")?;
    let mut zeros_per_part = vec![0usize; k];
    let mut data = Vec::with_capacity(rows.len());
    for (i, r) in rows.iter().enumerate() {
        if r.iter().any(|v| *v < 0.0) {
            return Err(format!("Sample {i} has a negative count or proportion."));
        }
        let total: f64 = r.iter().sum();
        if !(total > 0.0) {
            return Err(format!("Sample {i} has no events in any population."));
        }
        for (j, v) in r.iter().enumerate() {
            if *v == 0.0 {
                zeros_per_part[j] += 1;
            }
        }
        let row = match how {
            ZeroHandling::Multiplicative { fraction, detection_limit } => {
                if !(*fraction > 0.0 && *fraction < 1.0) {
                    return Err("The multiplicative replacement fraction must be between 0 and 1 (0.65 is usual).".into());
                }
                let dl = match detection_limit {
                    Some(d) if *d > 0.0 && *d < 1.0 => *d,
                    Some(_) => return Err("The detection limit is a proportion and must be between 0 and 1.".into()),
                    // one event: the smallest share the sample could have shown
                    None => 1.0 / total,
                };
                let delta = fraction * dl;
                let n_zero = r.iter().filter(|v| **v == 0.0).count() as f64;
                let shrink = 1.0 - n_zero * delta;
                if !(shrink > 0.0) {
                    return Err(format!("Sample {i} has so many zeros that their replacements would fill the whole sample; use a smaller detection limit or merge populations."));
                }
                r.iter().map(|v| if *v == 0.0 { delta } else { v / total * shrink }).collect::<Vec<f64>>()
            }
            ZeroHandling::PseudoCount(c) => {
                if !(*c > 0.0 && c.is_finite()) {
                    return Err("The pseudo-count must be a positive number.".into());
                }
                let t = total + c * k as f64;
                r.iter().map(|v| (v + c) / t).collect()
            }
        };
        data.push(row);
    }
    let method = match how {
        ZeroHandling::Multiplicative { fraction, detection_limit: Some(d) } => format!("multiplicative replacement, delta = {fraction} x detection limit {d}"),
        ZeroHandling::Multiplicative { fraction, detection_limit: None } => format!("multiplicative replacement, delta = {fraction} x one event"),
        ZeroHandling::PseudoCount(c) => format!("pseudo-count {c} added to every population"),
    };
    Ok(Replaced { zeros_replaced: zeros_per_part.iter().sum(), zeros_per_part, data, method })
}

// ---- transforms ---------------------------------------------------------------------------------------------

/// Divide by the sum, so the parts add to 1.
pub fn closure(x: &[f64]) -> Result<Vec<f64>, String> {
    if x.iter().any(|v| !(v.is_finite() && *v >= 0.0)) {
        return Err("Closure needs non-negative finite parts.".into());
    }
    let s: f64 = x.iter().sum();
    if !(s > 0.0) {
        return Err("Closure needs at least one positive part.".into());
    }
    Ok(x.iter().map(|v| v / s).collect())
}

/// Centred log-ratio: `ln(x_j / g(x))`, `g` the geometric mean. The values sum to 0.
pub fn clr(x: &[f64]) -> Result<Vec<f64>, String> {
    check_positive(x, "The centred log-ratio")?;
    let l: Vec<f64> = x.iter().map(|v| v.ln()).collect();
    let m = mean(&l);
    Ok(l.iter().map(|v| v - m).collect())
}

/// Inverse CLR: `closure(exp(z))`, shifted by the maximum first so large values cannot overflow.
pub fn clr_inv(z: &[f64]) -> Vec<f64> {
    let mx = z.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    let e: Vec<f64> = z.iter().map(|v| (v - mx).exp()).collect();
    let s: f64 = e.iter().sum();
    e.iter().map(|v| v / s).collect()
}

/// The pivot-coordinate ILR basis as a `D x (D-1)` matrix (row-major) of CLR-space vectors: column `i`
/// (0-based) has `sqrt((D-i-1)/(D-i))` at row `i`, `-1/sqrt((D-i-1)(D-i))` at rows `i+1..D`, 0 above. The
/// columns are orthonormal and orthogonal to the ones vector, so `ilr(x) = clr(x) V` and `clr = V ilr`.
pub fn ilr_basis(d: usize) -> Vec<f64> {
    let mut v = vec![0.0; d * (d.saturating_sub(1))];
    for i in 0..d.saturating_sub(1) {
        let r = (d - i - 1) as f64; // parts after the pivot
        v[i * (d - 1) + i] = (r / (r + 1.0)).sqrt();
        for j in (i + 1)..d {
            v[j * (d - 1) + i] = -1.0 / (r * (r + 1.0)).sqrt();
        }
    }
    v
}

/// Isometric log-ratio in pivot coordinates:
/// `z_i = sqrt((D-i-1)/(D-i)) ln( x_i / g(x_{i+1}, ..., x_{D-1}) )` (0-based `i = 0..D-2`).
///
/// The first coordinate holds all the relative information about part 0 against the rest, which is why pivot
/// coordinates are the readable choice: put the population of interest first. This basis is the Helmert-type
/// basis of Egozcue et al. (2003) with the parts in reverse order and the signs flipped.
pub fn ilr(x: &[f64]) -> Result<Vec<f64>, String> {
    check_positive(x, "The isometric log-ratio")?;
    let d = x.len();
    let l: Vec<f64> = x.iter().map(|v| v.ln()).collect();
    let mut tail = vec![0.0; d + 1]; // tail[i] = sum of ln x over i..D
    for i in (0..d).rev() {
        tail[i] = tail[i + 1] + l[i];
    }
    Ok((0..d - 1)
        .map(|i| {
            let r = (d - i - 1) as f64;
            (r / (r + 1.0)).sqrt() * (l[i] - tail[i + 1] / r)
        })
        .collect())
}

/// Inverse of [`ilr`]: back to a composition closed to 1.
pub fn ilr_inv(z: &[f64]) -> Vec<f64> {
    let d = z.len() + 1;
    let v = ilr_basis(d);
    let c: Vec<f64> = (0..d).map(|j| (0..d - 1).map(|i| v[j * (d - 1) + i] * z[i]).sum()).collect();
    clr_inv(&c)
}

/// Additive log-ratio against part `reference`: `ln(x_j / x_ref)` for every `j != reference`, in order.
/// Not isometric (distances in ALR space depend on the reference), so use it for reading, not for distances.
pub fn alr(x: &[f64], reference: usize) -> Result<Vec<f64>, String> {
    check_positive(x, "The additive log-ratio")?;
    if reference >= x.len() {
        return Err(format!("The reference part {reference} is not one of the {} parts.", x.len()));
    }
    let r = x[reference].ln();
    Ok(x.iter().enumerate().filter(|(j, _)| *j != reference).map(|(_, v)| v.ln() - r).collect())
}

/// Inverse of [`alr`]: the composition (closed to 1) with the reference part put back at its position.
pub fn alr_inv(z: &[f64], reference: usize) -> Result<Vec<f64>, String> {
    if reference > z.len() {
        return Err(format!("The reference part {reference} is not one of the {} parts.", z.len() + 1));
    }
    let mut full = z.to_vec();
    full.insert(reference, 0.0);
    Ok(clr_inv(&full))
}

/// Aitchison distance: the Euclidean distance between CLR vectors. Invariant to scaling either sample and to
/// the order of the parts; on a sub-composition it can only shrink (sub-compositional dominance).
pub fn aitchison_distance(x: &[f64], y: &[f64]) -> Result<f64, String> {
    if x.len() != y.len() {
        return Err("The two compositions have different numbers of parts.".into());
    }
    let (a, b) = (clr(x)?, clr(y)?);
    Ok(a.iter().zip(&b).map(|(p, q)| (p - q) * (p - q)).sum::<f64>().sqrt())
}

fn clr_rows(rows: &[Vec<f64>], what: &str) -> Result<Vec<Vec<f64>>, String> {
    check_rows(rows, what)?;
    rows.iter().enumerate().map(|(i, r)| clr(r).map_err(|e| format!("Sample {i}: {e}"))).collect()
}

fn euclid_matrix(c: &[Vec<f64>]) -> Vec<f64> {
    let n = c.len();
    let mut d = vec![0.0; n * n];
    for i in 0..n {
        for j in (i + 1)..n {
            let v = c[i].iter().zip(&c[j]).map(|(p, q)| (p - q) * (p - q)).sum::<f64>().sqrt();
            d[i * n + j] = v;
            d[j * n + i] = v;
        }
    }
    d
}

/// All pairwise Aitchison distances, `n x n` row-major, from zero-free compositions.
pub fn aitchison_matrix(rows: &[Vec<f64>]) -> Result<Vec<f64>, String> {
    Ok(euclid_matrix(&clr_rows(rows, "The Aitchison distance")?))
}

// ---- per-population CLR tests -------------------------------------------------------------------------------

/// One population's CLR comparison.
#[derive(Debug, Clone, PartialEq)]
pub struct PartTest {
    pub part: usize,
    /// Mean CLR value in each group.
    pub group_means: Vec<f64>,
    /// Two groups: mean CLR of group 0 minus group 1 (a log-ratio change relative to the geometric mean of all
    /// populations, so `exp(estimate)` is a fold change of that ratio). `None` with more than two groups.
    pub estimate: Option<f64>,
    pub ci: Option<(f64, f64)>,
    /// t (two groups) or F (more).
    pub statistic: f64,
    pub df: (f64, f64),
    /// Unadjusted; adjust over the populations with `ptest::p_adjust`.
    pub p: f64,
    pub method: &'static str,
}

/// For each population, compare its CLR value between groups, one value per sample: Welch's t with its
/// interval (two groups) or a classic one-way ANOVA (more). The CLR of a population is its log-ratio to the
/// geometric mean of all populations, so it is not moved by closure the way a percentage is. Read it as
/// "relative to the typical population", which is not the same as an absolute count change.
pub fn clr_tests(rows: &[Vec<f64>], group: &[usize], level: f64) -> Result<Vec<PartTest>, String> {
    let c = clr_rows(rows, "The CLR test")?;
    let g = check_groups(group, c.len())?;
    if !(level > 0.0 && level < 1.0) {
        return Err("The confidence level must be between 0 and 1 (for example 0.95).".into());
    }
    let k = c[0].len();
    let mut out = Vec::with_capacity(k);
    for j in 0..k {
        let by: Vec<Vec<f64>> = (0..g).map(|l| (0..c.len()).filter(|&i| group[i] == l).map(|i| c[i][j]).collect()).collect();
        let group_means: Vec<f64> = by.iter().map(|v| mean(v)).collect();
        if g == 2 {
            let t = ptest::welch_t(&by[0], &by[1], level)?;
            out.push(PartTest { part: j, group_means, estimate: Some(t.estimate), ci: Some(t.ci), statistic: t.t, df: (t.df, f64::NAN), p: t.p, method: "Welch's t test on CLR values" });
        } else {
            let refs: Vec<&[f64]> = by.iter().map(|v| v.as_slice()).collect();
            let f = ptest::anova_oneway(&refs)?;
            out.push(PartTest { part: j, group_means, estimate: None, ci: None, statistic: f.f, df: (f.df1, f.df2), p: f.p, method: "one-way ANOVA on CLR values" });
        }
    }
    Ok(out)
}

// ---- permutations -------------------------------------------------------------------------------------------

/// Index lists of the blocks, or `None` for free permutation. Checks that permuting within the blocks can
/// change the grouping at all.
fn blocks(strata: Option<&[usize]>, group: &[usize]) -> Result<Option<Vec<Vec<usize>>>, String> {
    let Some(s) = strata else { return Ok(None) };
    if s.len() != group.len() {
        return Err(format!("There are {} samples but {} strata (block) labels.", group.len(), s.len()));
    }
    let mut by: std::collections::BTreeMap<usize, Vec<usize>> = std::collections::BTreeMap::new();
    for (i, &l) in s.iter().enumerate() {
        by.entry(l).or_default().push(i);
    }
    let b: Vec<Vec<usize>> = by.into_values().collect();
    if !b.iter().any(|ix| ix.iter().any(|&i| group[i] != group[ix[0]])) {
        return Err("Every block holds samples of one group only, so permuting within blocks cannot change anything; check the strata (for a paired design, the subject of each sample).".into());
    }
    Ok(Some(b))
}

/// One seeded Fisher-Yates shuffle of `labels`, over all samples or within each block.
fn shuffle(labels: &mut [usize], blocks: &Option<Vec<Vec<usize>>>, rng: &mut Rng) {
    match blocks {
        None => {
            for i in (1..labels.len()).rev() {
                labels.swap(i, rng.below(i + 1));
            }
        }
        Some(bs) => {
            for ix in bs {
                for a in (1..ix.len()).rev() {
                    let b = rng.below(a + 1);
                    labels.swap(ix[a], ix[b]);
                }
            }
        }
    }
}

// ---- PERMANOVA ----------------------------------------------------------------------------------------------

/// PERMANOVA (Anderson 2001) on any `n x n` distance matrix, with permutations free or restricted to strata.
///
/// Without strata this is [`crossentropy::permanova`] unchanged. With strata the labels are permuted only within
/// each block (as `vegan::adonis2(strata = )`), so in a paired design a subject's samples swap labels with each
/// other and never with another subject's. The pseudo-F itself is the usual one-way statistic; the subject effect
/// stays in the residual, which makes the test conservative rather than wrong.
pub fn permanova(dist: &[f64], n: usize, group: &[usize], strata: Option<&[usize]>, permutations: usize, seed: u64) -> Result<Permanova, String> {
    check_groups(group, n)?;
    let bl = blocks(strata, group)?;
    if bl.is_none() {
        return crossentropy::permanova(dist, n, group, permutations, seed);
    }
    // zero permutations: the observed statistic only
    let obs = crossentropy::permanova(dist, n, group, 0, seed)?;
    let mut rng = Rng::new(seed);
    let mut perm = group.to_vec();
    let mut at_least = 0usize;
    for _ in 0..permutations {
        shuffle(&mut perm, &bl, &mut rng);
        // an error here means no within-group spread under this labelling: an infinite F, which counts
        match crossentropy::permanova(dist, n, &perm, 0, 0) {
            Ok(r) if r.pseudo_f < obs.pseudo_f * (1.0 - 1e-12) => {}
            _ => at_least += 1,
        }
    }
    Ok(Permanova { p: (1 + at_least) as f64 / (1 + permutations) as f64, permutations, ..obs })
}

/// PERMANOVA on the Aitchison distance between zero-free compositions.
pub fn permanova_aitchison(rows: &[Vec<f64>], group: &[usize], strata: Option<&[usize]>, permutations: usize, seed: u64) -> Result<Permanova, String> {
    let d = aitchison_matrix(rows)?;
    permanova(&d, rows.len(), group, strata, permutations, seed)
}

// ---- PERMDISP -----------------------------------------------------------------------------------------------

/// Homogeneity of multivariate dispersions.
#[derive(Debug, Clone, PartialEq)]
pub struct Permdisp {
    /// Each sample's distance to its group centroid in principal-coordinate space.
    pub distances: Vec<f64>,
    pub group_mean_distance: Vec<f64>,
    /// One-way ANOVA F on the distances.
    pub f: f64,
    pub df: (f64, f64),
    /// From the F distribution.
    pub p_parametric: f64,
    /// `(1 + permutations with F >= observed) / (1 + permutations)`.
    pub p_permutation: f64,
    pub permutations: usize,
}

/// Squared distance of each sample to its group centroid in the principal-coordinate space of `dist`, computed
/// without the eigendecomposition: `z_i^2 = (1/n_g) sum_j d_ij^2 - (1/(2 n_g^2)) sum_jk d_jk^2` over the group's
/// members. This is the real-axes part minus the imaginary-axes part (the axes of negative eigenvalues), which is
/// exactly Anderson's (2006) treatment of a non-Euclidean distance; the distance is `sqrt(|z^2|)` as there. For
/// the Aitchison distance every eigenvalue is >= 0 and this is the plain distance to the group's mean CLR.
fn centroid_distances(dist: &[f64], n: usize, group: &[usize], g: usize) -> Vec<f64> {
    let mut size = vec![0usize; g];
    for &l in group {
        size[l] += 1;
    }
    let mut within = vec![0.0; g]; // sum over ordered pairs of d^2
    let mut row = vec![0.0; n]; // sum_j in own group of d_ij^2
    for i in 0..n {
        for j in 0..n {
            if group[i] == group[j] {
                let d2 = dist[i * n + j] * dist[i * n + j];
                row[i] += d2;
                within[group[i]] += d2;
            }
        }
    }
    (0..n)
        .map(|i| {
            let m = size[group[i]] as f64;
            (row[i] / m - within[group[i]] / (2.0 * m * m)).abs().sqrt()
        })
        .collect()
}

fn anova_f(z: &[f64], group: &[usize], g: usize) -> f64 {
    let n = z.len() as f64;
    let (mut s, mut c) = (vec![0.0; g], vec![0.0; g]);
    for (v, &l) in z.iter().zip(group) {
        s[l] += v;
        c[l] += 1.0;
    }
    let grand = z.iter().sum::<f64>() / n;
    let ssb: f64 = (0..g).map(|l| c[l] * (s[l] / c[l] - grand).powi(2)).sum();
    let ssw: f64 = z.iter().zip(group).map(|(v, &l)| (v - s[l] / c[l]).powi(2)).sum();
    (ssb / (g as f64 - 1.0)) / (ssw / (n - g as f64))
}

/// PERMDISP (Anderson 2006) with centroids, on any `n x n` distance matrix: are the groups equally spread?
/// The permutation p permutes the distances among groups (within strata if given), which for a one-way design is
/// the same as permuting the residuals of the null model.
pub fn permdisp(dist: &[f64], n: usize, group: &[usize], strata: Option<&[usize]>, permutations: usize, seed: u64) -> Result<Permdisp, String> {
    if dist.len() != n * n {
        return Err("PERMDISP needs an n x n distance matrix.".into());
    }
    let g = check_groups(group, n)?;
    if n <= g {
        return Err("PERMDISP needs more samples than groups.".into());
    }
    let bl = blocks(strata, group)?;
    let z = centroid_distances(dist, n, group, g);
    let f = anova_f(&z, group, g);
    if !f.is_finite() {
        return Err("PERMDISP could not compute an F: the distances to the centroids do not vary within any group (each group may hold a single sample).".into());
    }
    let (df1, df2) = ((g - 1) as f64, (n - g) as f64);
    let mut rng = Rng::new(seed);
    let mut perm = group.to_vec();
    let mut at_least = 0usize;
    for _ in 0..permutations {
        shuffle(&mut perm, &bl, &mut rng);
        let fp = anova_f(&z, &perm, g);
        if !(fp < f * (1.0 - 1e-12)) {
            at_least += 1;
        }
    }
    let group_mean_distance = (0..g).map(|l| {
        let v: Vec<f64> = (0..n).filter(|&i| group[i] == l).map(|i| z[i]).collect();
        mean(&v)
    }).collect();
    Ok(Permdisp {
        distances: z,
        group_mean_distance,
        f,
        df: (df1, df2),
        p_parametric: f_sf(f, df1, df2),
        p_permutation: (1 + at_least) as f64 / (1 + permutations) as f64,
        permutations,
    })
}

/// PERMDISP on the Aitchison distance between zero-free compositions.
pub fn permdisp_aitchison(rows: &[Vec<f64>], group: &[usize], strata: Option<&[usize]>, permutations: usize, seed: u64) -> Result<Permdisp, String> {
    let d = aitchison_matrix(rows)?;
    permdisp(&d, rows.len(), group, strata, permutations, seed)
}

// ---- kernel test (CODAK) ------------------------------------------------------------------------------------

/// The kernel put on the compositions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompositionKernel {
    /// CODAK's default: the distance-induced kernel `K = -1/2 H D^2 H` of the Aitchison distance (MiRKAT's D2K).
    /// The Aitchison distance is Euclidean in CLR space, so `K` is the Gram matrix of the centred CLR vectors and
    /// needs no positive-semidefinite correction.
    Aitchison,
    /// CODAK's Gaussian option: `K = exp(-d^2 / median(d)^2)`, the median over all pairs of samples.
    Gaussian,
}

/// Result of the kernel test.
#[derive(Debug, Clone, PartialEq)]
pub struct KernelTest {
    /// Kernel distance covariance `tr(K H L H) / n^2` (the biased HSIC estimator).
    pub statistic: f64,
    /// `(1 + permutations with statistic >= observed) / (1 + permutations)`.
    pub p: f64,
    pub permutations: usize,
    /// The Gaussian kernel's median distance; `None` for the Aitchison kernel.
    pub bandwidth: Option<f64>,
    pub method: String,
}

/// CODAK (Rudra et al. 2022): is the composition associated with the group? The group kernel is the one CODAK
/// uses for a categorical predictor, `L = D2K(1 - [g_i = g_j]) = 1/2 H [g_i = g_j] H`. Because the composition
/// kernel is double-centred the statistic reduces to `(1/(2 n^2)) sum over same-group pairs of K~_ij`, `K~ =
/// H K H`, which makes each permutation O(n^2). The p uses `(1 + b) / (1 + B)`; CODAK's own code divides by `B`.
pub fn kernel_test(rows: &[Vec<f64>], group: &[usize], kernel: CompositionKernel, strata: Option<&[usize]>, permutations: usize, seed: u64) -> Result<KernelTest, String> {
    let c = clr_rows(rows, "The kernel test")?;
    let n = c.len();
    check_groups(group, n)?;
    if n < 4 {
        return Err("The kernel test needs at least four samples.".into());
    }
    let bl = blocks(strata, group)?;
    let d = euclid_matrix(&c);
    let (mut k, bandwidth) = match kernel {
        CompositionKernel::Aitchison => (d.iter().map(|v| -0.5 * v * v).collect::<Vec<f64>>(), None),
        CompositionKernel::Gaussian => {
            let mut pairs: Vec<f64> = (0..n).flat_map(|i| ((i + 1)..n).map(move |j| (i, j))).map(|(i, j)| d[i * n + j]).collect();
            pairs.sort_by(|a, b| a.total_cmp(b));
            let m = pairs.len();
            let med = if m % 2 == 1 { pairs[m / 2] } else { 0.5 * (pairs[m / 2 - 1] + pairs[m / 2]) };
            if !(med > 0.0) {
                return Err("The samples' compositions are identical, so the Gaussian kernel has no scale.".into());
            }
            (d.iter().map(|v| (-(v * v) / (med * med)).exp()).collect(), Some(med))
        }
    };
    // double-centre K
    let rm: Vec<f64> = (0..n).map(|i| k[i * n..(i + 1) * n].iter().sum::<f64>() / n as f64).collect();
    let gm = rm.iter().sum::<f64>() / n as f64;
    for i in 0..n {
        for j in 0..n {
            k[i * n + j] += gm - rm[i] - rm[j];
        }
    }
    let stat = |lab: &[usize]| -> f64 {
        let mut s = 0.0;
        for i in 0..n {
            for j in 0..n {
                if lab[i] == lab[j] {
                    s += k[i * n + j];
                }
            }
        }
        s / (2.0 * (n * n) as f64)
    };
    let obs = stat(group);
    let mut rng = Rng::new(seed);
    let mut perm = group.to_vec();
    let mut at_least = 0usize;
    // a tolerance scaled to the kernel, since a permutation that only reorders samples within groups gives
    // the observed statistic up to rounding
    let tol = 1e-12 * (k.iter().map(|v| v.abs()).sum::<f64>() / (n * n) as f64).max(f64::MIN_POSITIVE);
    for _ in 0..permutations {
        shuffle(&mut perm, &bl, &mut rng);
        if stat(&perm) >= obs - tol {
            at_least += 1;
        }
    }
    let method = match kernel {
        CompositionKernel::Aitchison => "CODAK kernel test (Aitchison-distance kernel)".to_string(),
        CompositionKernel::Gaussian => "CODAK kernel test (Gaussian kernel on the Aitchison distance)".to_string(),
    };
    Ok(KernelTest { statistic: obs, p: (1 + at_least) as f64 / (1 + permutations) as f64, permutations, bandwidth, method })
}

// ---- Dirichlet-multinomial ----------------------------------------------------------------------------------

/// `psi(x)` for `x > 0`: recurrence up to 20 (where the truncated series is good to ~1e-16), then the asymptotic series.
fn digamma(mut x: f64) -> f64 {
    let mut r = 0.0;
    while x < 20.0 {
        r -= 1.0 / x;
        x += 1.0;
    }
    let f = 1.0 / (x * x);
    r + x.ln() - 0.5 / x - f * (1.0 / 12.0 - f * (1.0 / 120.0 - f * (1.0 / 252.0 - f * (1.0 / 240.0 - f * (1.0 / 132.0)))))
}

/// `psi'(x)` for `x > 0`: recurrence up to 20 (where the truncated series is good to ~1e-16), then the asymptotic series.
fn trigamma(mut x: f64) -> f64 {
    let mut r = 0.0;
    while x < 20.0 {
        r += 1.0 / (x * x);
        x += 1.0;
    }
    let f = 1.0 / (x * x);
    // 1/x + 1/(2x^2) + 1/(6x^3) - 1/(30x^5) + 1/(42x^7) - 1/(30x^9)
    r + 1.0 / x + f / 2.0 + f / x * (1.0 / 6.0 - f * (1.0 / 30.0 - f * (1.0 / 42.0 - f / 30.0)))
}

/// A fitted Dirichlet-multinomial.
#[derive(Debug, Clone, PartialEq)]
pub struct DmFit {
    pub alpha: Vec<f64>,
    /// Full log-likelihood, including the multinomial coefficients (as `scipy.stats.dirichlet_multinomial`).
    pub log_likelihood: f64,
    /// Mean composition `alpha / sum(alpha)`.
    pub mean: Vec<f64>,
    /// Intra-class correlation `1 / (1 + sum(alpha))`: 0 is plain multinomial sampling, larger is more
    /// sample-to-sample variation.
    pub overdispersion: f64,
    pub iterations: usize,
    pub converged: bool,
}

fn check_counts(counts: &[Vec<u64>], what: &str) -> Result<usize, String> {
    let k = counts.first().map_or(0, |r| r.len());
    if counts.len() < 2 {
        return Err(format!("{what} needs at least two samples."));
    }
    if k < 2 {
        return Err(format!("{what} needs at least two populations."));
    }
    for (i, r) in counts.iter().enumerate() {
        if r.len() != k {
            return Err(format!("{what}: sample {i} has {} populations, sample 0 has {k}.", r.len()));
        }
        if r.iter().all(|v| *v == 0) {
            return Err(format!("{what}: sample {i} has no events."));
        }
    }
    for j in 0..k {
        if counts.iter().all(|r| r[j] == 0) {
            return Err(format!("{what}: population {j} has no events in any sample; the fit needs every population to be seen (drop or merge it)."));
        }
    }
    Ok(k)
}

/// Dirichlet-multinomial log-likelihood of event counts (one row per sample) for a given alpha.
pub fn dm_log_likelihood(counts: &[Vec<u64>], alpha: &[f64]) -> Result<f64, String> {
    if alpha.iter().any(|a| !(a.is_finite() && *a > 0.0)) {
        return Err("Every alpha must be a positive number.".into());
    }
    if counts.iter().any(|r| r.len() != alpha.len()) {
        return Err("Every sample needs one count per alpha.".into());
    }
    Ok(dm_ll(counts, alpha))
}

fn dm_ll(counts: &[Vec<u64>], alpha: &[f64]) -> f64 {
    let a0: f64 = alpha.iter().sum();
    let lg_a0 = ln_gamma(a0);
    let lg_a: Vec<f64> = alpha.iter().map(|a| ln_gamma(*a)).collect();
    counts
        .iter()
        .map(|r| {
            let nt: f64 = r.iter().map(|v| *v as f64).sum();
            let mut s = ln_gamma(nt + 1.0) + lg_a0 - ln_gamma(nt + a0);
            for (j, &v) in r.iter().enumerate() {
                if v > 0 {
                    let v = v as f64;
                    s += ln_gamma(v + alpha[j]) - lg_a[j] - ln_gamma(v + 1.0);
                }
            }
            s
        })
        .sum()
}

const DM_MAX_ITER: usize = 20_000;
/// Past this total the counts are no more variable than multinomial sampling and alpha has no finite maximum.
const DM_ALPHA0_CAP: f64 = 1e9;

/// Maximum-likelihood Dirichlet-multinomial for one group of samples (event counts per population).
///
/// Starts from method-of-moments, takes Minka's fixed-point steps (each one cannot lower the likelihood), and
/// switches to Newton steps once near the maximum: the Hessian is `diag(q) + z 1 1'`, so a step costs O(K). A
/// Newton step is kept only if alpha stays positive and the likelihood rises; otherwise the fixed-point step is
/// used. `converged` is false when the samples vary no more than multinomial sampling would (alpha grows without
/// bound; the counts are then consistent with a plain multinomial) or the iteration limit is reached.
pub fn dm_fit(counts: &[Vec<u64>]) -> Result<DmFit, String> {
    let k = check_counts(counts, "The Dirichlet-multinomial fit")?;
    let n = counts.len();
    let tot: Vec<f64> = counts.iter().map(|r| r.iter().map(|v| *v as f64).sum()).collect();
    // method of moments for the start: mean proportions, and a precision from the variance of part proportions
    let p: Vec<Vec<f64>> = counts.iter().zip(&tot).map(|(r, t)| r.iter().map(|v| *v as f64 / t).collect()).collect();
    let m: Vec<f64> = (0..k).map(|j| p.iter().map(|r| r[j]).sum::<f64>() / n as f64).collect();
    let mut a0_start = {
        // Var(p_j) ~ m_j (1 - m_j) / (a0 + 1) for large totals
        let (mut num, mut den) = (0.0, 0.0);
        for j in 0..k {
            let v = p.iter().map(|r| (r[j] - m[j]).powi(2)).sum::<f64>() / (n as f64 - 1.0).max(1.0);
            num += m[j] * (1.0 - m[j]);
            den += v;
        }
        if den > 0.0 { (num / den - 1.0).max(1.0) } else { 100.0 }
    };
    if !a0_start.is_finite() {
        a0_start = 100.0;
    }
    let mut alpha: Vec<f64> = m.iter().map(|mj| (mj * a0_start).max(1e-3)).collect();
    let mut ll = dm_ll(counts, &alpha);
    let mut converged = false;
    let mut iterations = 0;
    while iterations < DM_MAX_ITER {
        iterations += 1;
        let a0: f64 = alpha.iter().sum();
        let den: f64 = tot.iter().map(|t| digamma(t + a0) - digamma(a0)).sum();
        let num: Vec<f64> = (0..k).map(|j| counts.iter().map(|r| if r[j] > 0 { digamma(r[j] as f64 + alpha[j]) - digamma(alpha[j]) } else { 0.0 }).sum()).collect();
        // gradient g_j = num_j - den; Hessian diag(q) + z 11'
        let grad: Vec<f64> = num.iter().map(|v| v - den).collect();
        let q: Vec<f64> = (0..k).map(|j| counts.iter().map(|r| if r[j] > 0 { trigamma(r[j] as f64 + alpha[j]) - trigamma(alpha[j]) } else { 0.0 }).sum()).collect();
        let z: f64 = tot.iter().map(|t| trigamma(a0) - trigamma(t + a0)).sum();
        let mut next: Option<(Vec<f64>, f64)> = None;
        if q.iter().all(|v| *v < 0.0) && z > 0.0 {
            // Sherman-Morrison: H^-1 g = (g - b) / q, b = sum(g/q) / (1/z + sum(1/q))
            let b = grad.iter().zip(&q).map(|(g, q)| g / q).sum::<f64>() / (1.0 / z + q.iter().map(|q| 1.0 / q).sum::<f64>());
            let cand: Vec<f64> = alpha.iter().zip(grad.iter().zip(&q)).map(|(a, (g, q))| a - (g - b) / q).collect();
            if cand.iter().all(|a| a.is_finite() && *a > 0.0) {
                let l = dm_ll(counts, &cand);
                if l >= ll {
                    next = Some((cand, l));
                }
            }
        }
        let (cand, l) = next.unwrap_or_else(|| {
            let c: Vec<f64> = alpha.iter().zip(&num).map(|(a, v)| (a * v / den).max(1e-300)).collect();
            let l = dm_ll(counts, &c);
            (c, l)
        });
        let change = cand.iter().zip(&alpha).map(|(a, b)| ((a - b) / b).abs()).fold(0.0, f64::max);
        alpha = cand;
        ll = l;
        if change < 1e-11 {
            converged = true;
            break;
        }
        if alpha.iter().sum::<f64>() > DM_ALPHA0_CAP {
            break;
        }
    }
    let a0: f64 = alpha.iter().sum();
    Ok(DmFit { mean: alpha.iter().map(|a| a / a0).collect(), overdispersion: 1.0 / (1.0 + a0), log_likelihood: ll, alpha, iterations, converged })
}

/// Likelihood-ratio test between groups under the Dirichlet-multinomial.
#[derive(Debug, Clone, PartialEq)]
pub struct DmLrt {
    /// `2 (sum of per-group log-likelihoods - shared log-likelihood)`.
    pub statistic: f64,
    pub df: f64,
    /// Chi-square approximation.
    pub p: f64,
    pub shared: DmFit,
    pub per_group: Vec<DmFit>,
    pub notes: Vec<String>,
}

/// H0: every group shares one alpha. H1: each group has its own alpha. H1 has `G K` free parameters and H0 has
/// `K`, so `df = (G - 1) K`. Note what equal alpha means: the same mean composition *and* the same
/// overdispersion; a difference in sample-to-sample spread alone can make the test significant (compare the
/// fitted `overdispersion` of the groups). The chi-square reference is asymptotic and needs many samples per
/// group relative to the number of populations; with few samples prefer PERMANOVA or the kernel test.
pub fn dm_lrt(counts: &[Vec<u64>], group: &[usize]) -> Result<DmLrt, String> {
    let k = check_counts(counts, "The Dirichlet-multinomial test")?;
    let g = check_groups(group, counts.len())?;
    let shared = dm_fit(counts)?;
    let mut per_group = Vec::with_capacity(g);
    for l in 0..g {
        let sub: Vec<Vec<u64>> = counts.iter().zip(group).filter(|&(_, &x)| x == l).map(|(r, _)| r.clone()).collect();
        per_group.push(dm_fit(&sub).map_err(|e| format!("Group {l}: {e}"))?);
    }
    let statistic = (2.0 * (per_group.iter().map(|f| f.log_likelihood).sum::<f64>() - shared.log_likelihood)).max(0.0);
    let df = ((g - 1) * k) as f64;
    let mut notes = Vec::new();
    let min_n = (0..g).map(|l| group.iter().filter(|&&x| x == l).count()).min().unwrap_or(0);
    if min_n < 10 || min_n < k {
        notes.push(format!("The chi-square p is a large-sample approximation and the smallest group has {min_n} samples for {k} populations; treat the p as rough and prefer PERMANOVA or the kernel test."));
    }
    if !shared.converged || per_group.iter().any(|f| !f.converged) {
        notes.push("A fit did not converge: the samples vary no more than multinomial sampling of their events would explain (alpha has no finite maximum), or the iteration limit was reached.".into());
    }
    Ok(DmLrt { statistic, df, p: chi2_sf(statistic, df), shared, per_group, notes })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gauss(rng: &mut Rng) -> f64 {
        let (u1, u2) = (rng.next_f64().max(1e-300), rng.next_f64());
        (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos()
    }

    /// Marsaglia-Tsang gamma(shape, 1).
    fn gamma(rng: &mut Rng, a: f64) -> f64 {
        if a < 1.0 {
            return gamma(rng, a + 1.0) * rng.next_f64().max(1e-300).powf(1.0 / a);
        }
        let d = a - 1.0 / 3.0;
        let c = 1.0 / (9.0 * d).sqrt();
        loop {
            let x = gauss(rng);
            let v = (1.0 + c * x).powi(3);
            if v <= 0.0 {
                continue;
            }
            let u = rng.next_f64();
            if u.ln() < 0.5 * x * x + d - d * v + d * v.ln() {
                return d * v;
            }
        }
    }

    /// Dirichlet-multinomial counts: proportions from Dirichlet(alpha), then `events` categorical draws.
    fn dm_sample(rng: &mut Rng, alpha: &[f64], events: usize) -> Vec<u64> {
        let g: Vec<f64> = alpha.iter().map(|a| gamma(rng, *a)).collect();
        let s: f64 = g.iter().sum();
        let cum: Vec<f64> = g.iter().scan(0.0, |c, v| {
            *c += v / s;
            Some(*c)
        }).collect();
        let mut out = vec![0u64; alpha.len()];
        for _ in 0..events {
            let u = rng.next_f64();
            let j = cum.iter().position(|c| u < *c).unwrap_or(alpha.len() - 1);
            out[j] += 1;
        }
        out
    }

    fn compositions(rng: &mut Rng, alpha: &[f64], n: usize) -> Vec<Vec<f64>> {
        (0..n).map(|_| {
            let g: Vec<f64> = alpha.iter().map(|a| gamma(rng, *a)).collect();
            closure(&g).unwrap()
        }).collect()
    }

    #[test]
    fn multiplicative_replacement_keeps_ratios_and_counts_zeros() {
        let rows = vec![vec![0.0, 30.0, 70.0, 0.0], vec![10.0, 20.0, 30.0, 40.0]];
        let r = replace_zeros(&rows, &ZeroHandling::default()).unwrap();
        assert_eq!((r.zeros_replaced, r.zeros_per_part.clone()), (2, vec![1, 0, 0, 1]));
        let delta = 0.65 / 100.0;
        assert!((r.data[0][0] - delta).abs() < 1e-15 && (r.data[0][3] - delta).abs() < 1e-15);
        assert!((r.data[0][2] / r.data[0][1] - 70.0 / 30.0).abs() < 1e-12, "non-zero ratios untouched");
        for row in &r.data {
            assert!((row.iter().sum::<f64>() - 1.0).abs() < 1e-12);
        }
        assert_eq!(r.data[1], closure(&rows[1]).unwrap(), "a row without zeros is only closed");
        let pc = replace_zeros(&rows, &ZeroHandling::PseudoCount(0.5)).unwrap();
        assert!((pc.data[0][0] - 0.5 / 102.0).abs() < 1e-15);
        assert!(replace_zeros(&[vec![0.0, 0.0]], &ZeroHandling::default()).is_err());
        assert!(replace_zeros(&[vec![1.0, -1.0]], &ZeroHandling::default()).is_err());
        let many = vec![vec![1.0, 0.0, 0.0, 0.0]];
        assert!(replace_zeros(&many, &ZeroHandling::Multiplicative { fraction: 0.65, detection_limit: Some(0.6) }).is_err());
    }

    #[test]
    fn ilr_and_alr_invert_and_the_basis_is_orthonormal() {
        let x = closure(&[0.05, 0.3, 0.12, 0.4, 0.13]).unwrap();
        let back = ilr_inv(&ilr(&x).unwrap());
        assert!(x.iter().zip(&back).all(|(a, b)| (a - b).abs() < 1e-14), "{x:?} {back:?}");
        let z = [0.3, -1.2, 2.0, 0.0];
        let again = ilr(&ilr_inv(&z)).unwrap();
        assert!(z.iter().zip(&again).all(|(a, b)| (a - b).abs() < 1e-12));
        for reference in 0..5 {
            let b = alr_inv(&alr(&x, reference).unwrap(), reference).unwrap();
            assert!(x.iter().zip(&b).all(|(p, q)| (p - q).abs() < 1e-14));
        }
        let d = 6;
        let v = ilr_basis(d);
        for a in 0..d - 1 {
            assert!((0..d).map(|j| v[j * (d - 1) + a]).sum::<f64>().abs() < 1e-14, "orthogonal to ones");
            for b in 0..d - 1 {
                let dot: f64 = (0..d).map(|j| v[j * (d - 1) + a] * v[j * (d - 1) + b]).sum();
                assert!((dot - f64::from(u8::from(a == b))).abs() < 1e-14);
            }
        }
        // ILR is an isometry: Euclidean distance of ILR coordinates = Aitchison distance
        let y = closure(&[0.2, 0.1, 0.3, 0.25, 0.15]).unwrap();
        let (a, b) = (ilr(&x).unwrap(), ilr(&y).unwrap());
        let e = a.iter().zip(&b).map(|(p, q)| (p - q).powi(2)).sum::<f64>().sqrt();
        assert!((e - aitchison_distance(&x, &y).unwrap()).abs() < 1e-13);
        assert!(clr(&x).unwrap().iter().sum::<f64>().abs() < 1e-14);
        assert!(clr(&[1.0, 0.0]).is_err() && alr(&x, 5).is_err());
    }

    #[test]
    fn aitchison_distance_is_scale_and_order_invariant_and_subcompositionally_dominant() {
        let mut rng = Rng::new(3);
        let rows = compositions(&mut rng, &[2.0, 5.0, 1.0, 3.0, 8.0, 0.7], 30);
        for w in rows.windows(2) {
            let d = aitchison_distance(&w[0], &w[1]).unwrap();
            let scaled: Vec<f64> = w[0].iter().map(|v| v * 1234.5).collect();
            assert!((aitchison_distance(&scaled, &w[1]).unwrap() - d).abs() < 1e-12);
            let (mut a, mut b) = (w[0].clone(), w[1].clone());
            a.reverse();
            b.reverse();
            assert!((aitchison_distance(&a, &b).unwrap() - d).abs() < 1e-12);
            // every sub-composition of 2..5 parts is no farther apart
            for mask in 1u32..63 {
                let idx: Vec<usize> = (0..6).filter(|j| mask >> j & 1 == 1).collect();
                if idx.len() < 2 {
                    continue;
                }
                let sa: Vec<f64> = idx.iter().map(|&j| w[0][j]).collect();
                let sb: Vec<f64> = idx.iter().map(|&j| w[1][j]).collect();
                assert!(aitchison_distance(&sa, &sb).unwrap() <= d + 1e-12);
            }
        }
    }

    #[test]
    fn clr_tests_find_the_shifted_population() {
        let mut rng = Rng::new(11);
        let mut rows = compositions(&mut rng, &[40.0, 30.0, 20.0, 60.0, 15.0], 8);
        rows.extend(compositions(&mut rng, &[40.0, 30.0, 80.0, 60.0, 15.0], 8));
        let group: Vec<usize> = (0..16).map(|i| i / 8).collect();
        let t = clr_tests(&rows, &group, 0.95).unwrap();
        assert!(t[2].p < 1e-4 && t[2].estimate.unwrap() < 0.0, "{:?}", t[2]);
        let (lo, hi) = t[2].ci.unwrap();
        assert!(lo < t[2].estimate.unwrap() && t[2].estimate.unwrap() < hi);
        let g3: Vec<usize> = (0..16).map(|i| if i < 8 { 0 } else { 1 + i % 2 }).collect();
        let a = clr_tests(&rows, &g3, 0.95).unwrap();
        assert!(a[2].estimate.is_none() && a[2].p < 1e-3 && a[2].method.contains("ANOVA"));
    }

    #[test]
    fn permanova_strata_and_permdisp_behave() {
        let mut rng = Rng::new(5);
        let mut rows = compositions(&mut rng, &[40.0, 30.0, 20.0, 60.0, 15.0, 25.0], 8);
        rows.extend(compositions(&mut rng, &[40.0, 30.0, 70.0, 60.0, 15.0, 25.0], 8));
        let group: Vec<usize> = (0..16).map(|i| i / 8).collect();
        let r = permanova_aitchison(&rows, &group, None, 999, 1).unwrap();
        assert!(r.p < 0.01 && r.r2 > 0.2, "{r:?}");
        // paired: subject s has sample s (group 0) and s + 8 (group 1)
        let subj: Vec<usize> = (0..16).map(|i| i % 8).collect();
        let s = permanova_aitchison(&rows, &group, Some(&subj), 999, 1).unwrap();
        assert!(s.p < 0.02 && (s.pseudo_f - r.pseudo_f).abs() < 1e-12, "{s:?}");
        assert_eq!(permanova_aitchison(&rows, &group, Some(&subj), 999, 1).unwrap(), s, "seeded");
        assert!(permanova_aitchison(&rows, &group, Some(&group), 99, 1).is_err(), "strata = groups cannot permute");
        // null: same distribution, p roughly uniform over seeds of data
        let mut small = 0;
        for seed in 0..40 {
            let mut rng = Rng::new(100 + seed);
            let rows = compositions(&mut rng, &[20.0, 10.0, 30.0, 5.0], 12);
            let g: Vec<usize> = (0..12).map(|i| i / 6).collect();
            if permanova_aitchison(&rows, &g, None, 199, seed).unwrap().p < 0.1 {
                small += 1;
            }
        }
        assert!(small <= 10, "{small} of 40 null p-values below 0.1");
        // dispersion: same centre, group 1 far more spread
        let mut rng = Rng::new(8);
        let mut rows = compositions(&mut rng, &[200.0, 300.0, 100.0, 150.0], 10);
        rows.extend(compositions(&mut rng, &[4.0, 6.0, 2.0, 3.0], 10));
        let group: Vec<usize> = (0..20).map(|i| i / 10).collect();
        let d = permdisp_aitchison(&rows, &group, None, 999, 2).unwrap();
        assert!(d.p_permutation < 0.01 && d.group_mean_distance[1] > d.group_mean_distance[0], "{d:?}");
        // for a Euclidean distance the centroid distance is the distance to the group's mean CLR
        let c: Vec<Vec<f64>> = rows.iter().map(|r| clr(r).unwrap()).collect();
        let m0: Vec<f64> = (0..4).map(|j| c[..10].iter().map(|r| r[j]).sum::<f64>() / 10.0).collect();
        let direct = c[3].iter().zip(&m0).map(|(a, b)| (a - b).powi(2)).sum::<f64>().sqrt();
        assert!((direct - d.distances[3]).abs() < 1e-12);
    }

    #[test]
    fn kernel_test_separates_and_its_aitchison_form_matches_the_trace() {
        let mut rng = Rng::new(9);
        let mut rows = compositions(&mut rng, &[40.0, 30.0, 20.0, 60.0, 15.0], 7);
        rows.extend(compositions(&mut rng, &[40.0, 30.0, 60.0, 60.0, 15.0], 7));
        let group: Vec<usize> = (0..14).map(|i| i / 7).collect();
        for kern in [CompositionKernel::Aitchison, CompositionKernel::Gaussian] {
            let r = kernel_test(&rows, &group, kern, None, 999, 4).unwrap();
            assert!(r.p < 0.01, "{r:?}");
        }
        // statistic = tr(K H L H) / n^2 with K = -1/2 H D^2 H and L = -1/2 H (1 - delta) H, written out directly
        let n = rows.len();
        let d = aitchison_matrix(&rows).unwrap();
        let h = |i: usize, j: usize| f64::from(u8::from(i == j)) - 1.0 / n as f64;
        let center = |m: &dyn Fn(usize, usize) -> f64| -> Vec<f64> {
            let mut a = vec![0.0; n * n];
            for i in 0..n {
                for j in 0..n {
                    a[i * n + j] = (0..n).map(|p| h(i, p) * (0..n).map(|q| m(p, q) * h(q, j)).sum::<f64>()).sum();
                }
            }
            a
        };
        let kk = center(&|p, q| -0.5 * d[p * n + q].powi(2));
        let ll = center(&|p, q| -0.5 * f64::from(u8::from(group[p] != group[q])));
        let direct = kk.iter().zip(&ll).map(|(a, b)| a * b).sum::<f64>() / (n * n) as f64;
        let r = kernel_test(&rows, &group, CompositionKernel::Aitchison, None, 0, 0).unwrap();
        assert!((r.statistic - direct).abs() < 1e-12 * direct.abs(), "{} vs {direct}", r.statistic);
    }

    #[test]
    fn dm_fit_recovers_alpha_and_the_lrt_sees_a_shift() {
        let alpha = [20.0, 8.0, 4.0, 12.0, 2.0];
        let mut rng = Rng::new(21);
        let counts: Vec<Vec<u64>> = (0..200).map(|_| dm_sample(&mut rng, &alpha, 2000)).collect();
        let f = dm_fit(&counts).unwrap();
        assert!(f.converged, "{f:?}");
        for (a, b) in f.alpha.iter().zip(&alpha) {
            assert!((a / b - 1.0).abs() < 0.25, "{:?}", f.alpha);
        }
        // the maximum: nudging any alpha lowers the likelihood
        for j in 0..5 {
            for s in [0.999, 1.001] {
                let mut a = f.alpha.clone();
                a[j] *= s;
                assert!(dm_log_likelihood(&counts, &a).unwrap() < f.log_likelihood);
            }
        }
        let shifted = [20.0, 8.0, 12.0, 12.0, 2.0];
        let mut c2: Vec<Vec<u64>> = (0..15).map(|_| dm_sample(&mut rng, &alpha, 3000)).collect();
        c2.extend((0..15).map(|_| dm_sample(&mut rng, &shifted, 3000)));
        let group: Vec<usize> = (0..30).map(|i| i / 15).collect();
        let t = dm_lrt(&c2, &group).unwrap();
        assert!(t.p < 1e-3 && t.df == 5.0, "{t:?}");
        let same: Vec<Vec<u64>> = (0..30).map(|_| dm_sample(&mut rng, &alpha, 3000)).collect();
        assert!(dm_lrt(&same, &group).unwrap().p > 1e-3);
        assert!(dm_fit(&[vec![1, 0], vec![3, 0]]).is_err());
    }

    #[test]
    fn digamma_and_trigamma_hit_known_values() {
        // psi(1) = -gamma, psi'(1) = pi^2/6, psi'(1/2) = pi^2/2
        assert!((digamma(1.0) + 0.577_215_664_901_532_9).abs() < 1e-14, "{} {} {}", digamma(1.0), trigamma(1.0), trigamma(0.5));
        assert!((trigamma(1.0) - std::f64::consts::PI.powi(2) / 6.0).abs() < 1e-13);
        assert!((trigamma(0.5) - std::f64::consts::PI.powi(2) / 2.0).abs() < 1e-13);
        assert!((trigamma(1000.0) - 0.001_000_500_166_666_67).abs() < 1e-15);
    }
}
