//! Batch correction inside each cell type, written from the methods of C. B. Pedersen et al., "cyCombine allows for
//! robust integration of single-cell cytometry datasets within and across technologies", Nature Communications
//! 13:1698, 2022 (no cyCombine code was read).
//!
//! What it does, in plain words: a batch effect often differs between cell types (a dim marker on T cells shifts
//! differently from the same marker on monocytes), so one correction for all cells is wrong for most of them. The
//! cells are therefore first grouped by type, and the batches are corrected inside each group:
//! 1. Every marker is brought to a common scale within each batch (z-score, or ranks scaled to 0-1 for less similar
//!    batches), only so that cells of the same type from different batches land together.
//! 2. A self-organising map ([`crate::cluster::Som`], default 8 x 8 nodes, as in the paper) is trained on those
//!    normalised values; each node is a group. No metaclustering (the paper corrects per node).
//! 3. Inside each group, [`crate::combat::combat`] (parametric empirical Bayes) is run on the ORIGINAL values, with
//!    the biological condition, when given, as a protected covariate.
//! 4. Corrected values are capped per marker to the range of the input (the paper's last step).
//!
//! Groups that cannot be corrected are left unchanged and reported with the reason: only one batch present, a batch
//! with fewer than `min_cells` cells in the group (those cells stay unchanged, the others are corrected if two or more
//! batches remain), or ComBat refusing the group (for example condition confounded with batch inside the group). A marker
//! that does not vary inside a group (after batch and condition) cannot be standardised: it alone is left unchanged there
//! ([`GroupReport::skipped_markers`]) and the others are corrected, with the priors estimated from the others.
//!
//! What to warn a user about, all in the result:
//! * [`ClusterCombat::composition`]: the scaling of step 1 assumes that every batch holds about the same mix of cell
//!   types. With an 80/20 mix in one batch and 20/80 in another, the same cell type gets different scaled values, cells
//!   fall into groups with the other type, and the correction pulls the two types together. The mix cannot be seen before
//!   grouping, but it shows as groups that the batches fill unequally. (A strong type-specific batch effect that the
//!   scaling did not line up shows the same way; both make the result doubtful.)
//! * [`ClusterCombat::condition_declared`]: without a condition nothing is protected, so a real difference between
//!   conditions that are spread unevenly over the batches is partly removed as if it were a batch effect.
//! * [`ClusterCombat::left_unchanged`]: how many cells kept their values, and why.
//!
//! Within a group where the condition takes one value only, there is nothing to protect
//! and ComBat runs without it; that is the same model, not a different method. Choices this module makes where the
//! paper is silent: SOM training length (10 passes), `min_cells` (5), and ranks divided by the batch size.

use crate::cluster::Som;
use crate::combat::{fit, one_hot, ComBatError, ComBatOptions};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Normalisation {
    /// Per batch and marker: subtract the mean, divide by the (population) SD.
    ZScore,
    /// Per batch and marker: average ranks of tied values, divided by the batch's number of cells.
    Rank,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ClusterCombatOptions {
    pub normalisation: Normalisation,
    pub xdim: usize,
    pub ydim: usize,
    /// Passes over the data when training the SOM.
    pub rlen: usize,
    pub seed: u64,
    /// A batch needs at least this many cells in a group to be corrected there (at least 2).
    pub min_cells: usize,
    /// Cap corrected values to each marker's input range.
    pub cap: bool,
    /// How many times to group and correct. Round 1 groups the input and corrects it; each later round trains a new
    /// SOM on the previous round's corrected values and then corrects the ORIGINAL data inside those (hopefully
    /// better) groups. More than 1 is ours, an attempt at the case where the per-batch scaling does not line the
    /// batches up: see the module notes and the tests for the measured effect.
    pub rounds: usize,
    pub combat: ComBatOptions,
}

impl Default for ClusterCombatOptions {
    fn default() -> Self {
        ClusterCombatOptions { normalisation: Normalisation::ZScore, xdim: 8, ydim: 8, rlen: 10, seed: 1, min_cells: 5, cap: true, rounds: 1, combat: ComBatOptions::default() }
    }
}

/// What happened in one group.
#[derive(Debug, Clone, PartialEq)]
pub struct GroupReport {
    pub group: usize,
    pub cells: usize,
    /// Distinct batches with cells in the group.
    pub batches: usize,
    /// Cells whose values were corrected.
    pub corrected_cells: usize,
    /// Markers (indices) left unchanged in this group because they do not vary in it, while the others were corrected.
    pub skipped_markers: Vec<usize>,
    /// Why some or all cells, or some markers, of the group were left unchanged (`None` when all were corrected).
    pub note: Option<String>,
}

/// Why cells kept their values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum UnchangedReason {
    /// The group holds cells of one batch only.
    OneBatch,
    /// The cell's batch has fewer than `min_cells` cells in the group, or fewer than two batches have enough.
    TooFewCells,
    /// ComBat refused the group (the reason is in the group's note).
    Refused,
}

/// Cells that kept their values for one reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftUnchanged {
    pub reason: UnchangedReason,
    /// Groups with such cells.
    pub groups: usize,
    pub cells: usize,
}

/// How the cells of every batch spread over the groups.
#[derive(Debug, Clone, PartialEq)]
pub struct Composition {
    /// Batch labels, ascending: the rows of `shares`.
    pub batches: Vec<usize>,
    /// Group ids, ascending (non-empty groups): the columns of `shares`.
    pub groups: Vec<usize>,
    /// Share of the batch's cells in the group, `batches x groups`, every row summing to 1.
    pub shares: Vec<f64>,
    /// The largest difference between two batches in the share of one group.
    pub largest_difference: f64,
    /// Where: `(group, batch with the larger share, batch with the smaller share)`.
    pub largest_at: (usize, usize, usize),
    /// The largest total variation distance between two batches (half the summed absolute differences, 0 to 1): the
    /// share of one batch's cells that would have to be in another group to match the other batch. This is the number
    /// to warn on: one cell type is usually spread over many SOM nodes, so each single difference is small.
    pub overall_difference: f64,
    /// About what `overall_difference` would be from random sampling alone, for the same two batches (both drawn from
    /// their common shares; normal approximation). Small batches over many groups differ by chance.
    pub overall_by_chance: f64,
}

/// The composition of every batch over the groups. `batch` and `groups` hold one label per cell.
pub fn composition(batch: &[usize], groups: &[usize]) -> Result<Composition, String> {
    if batch.is_empty() || batch.len() != groups.len() {
        return Err(format!("the composition needs one batch and one group per cell, got {} and {}", batch.len(), groups.len()));
    }
    let ids = |v: &[usize]| {
        let mut u = v.to_vec();
        u.sort_unstable();
        u.dedup();
        u
    };
    let (bs, gs) = (ids(batch), ids(groups));
    let (nb, ng) = (bs.len(), gs.len());
    let mut shares = vec![0.0; nb * ng];
    let mut cells = vec![0.0; nb];
    for (b, g) in batch.iter().zip(groups) {
        let (i, j) = (bs.partition_point(|x| x < b), gs.partition_point(|x| x < g));
        shares[i * ng + j] += 1.0;
        cells[i] += 1.0;
    }
    for i in 0..nb {
        shares[i * ng..(i + 1) * ng].iter_mut().for_each(|s| *s /= cells[i]);
    }
    let mut out = Composition { largest_difference: 0.0, largest_at: (gs[0], bs[0], bs[0]), overall_difference: 0.0, overall_by_chance: 0.0, batches: bs, groups: gs, shares };
    for a in 0..nb {
        for b in a + 1..nb {
            let (mut total, mut chance) = (0.0, 0.0);
            for j in 0..ng {
                let (p, q) = (out.shares[a * ng + j], out.shares[b * ng + j]);
                total += 0.5 * (p - q).abs();
                // the mean absolute value of a normal difference is sqrt(2 / pi) times its SD
                let both = (p * cells[a] + q * cells[b]) / (cells[a] + cells[b]);
                chance += 0.5 * (std::f64::consts::FRAC_2_PI * both * (1.0 - both) * (1.0 / cells[a] + 1.0 / cells[b])).sqrt();
                if (p - q).abs() > out.largest_difference {
                    out.largest_difference = (p - q).abs();
                    let (hi, lo) = if p > q { (a, b) } else { (b, a) };
                    out.largest_at = (out.groups[j], out.batches[hi], out.batches[lo]);
                }
            }
            if total > out.overall_difference {
                out.overall_difference = total;
                out.overall_by_chance = chance;
            }
        }
    }
    Ok(out)
}

#[derive(Debug, Clone, PartialEq)]
pub struct ClusterCombat {
    /// Corrected data, `n x d`, same layout as the input.
    pub corrected: Vec<f64>,
    /// The group (SOM node) of every cell.
    pub groups: Vec<usize>,
    /// One report per non-empty group, in group order.
    pub reports: Vec<GroupReport>,
    /// Cells left unchanged, in total.
    pub unchanged_cells: usize,
    /// Groups in which no cell was corrected.
    pub unchanged_groups: usize,
    /// The unchanged cells by reason (reasons that occurred); the cells add up to `unchanged_cells`.
    pub left_unchanged: Vec<LeftUnchanged>,
    /// How every batch spreads over the groups (of the last round): warn when the batches differ much.
    pub composition: Composition,
    /// False when no condition was given, or it has one value only: then no biological difference was protected.
    pub condition_declared: bool,
    /// Values moved back inside the input range by the cap.
    pub capped_values: usize,
}

/// Step 1: each marker brought to a common scale within each batch.
pub fn normalise_per_batch(data: &[f64], n: usize, d: usize, batch: &[usize], how: Normalisation) -> Result<Vec<f64>, String> {
    check(data, n, d, batch)?;
    let mut out = vec![0.0; n * d];
    let mut ids: Vec<usize> = batch.to_vec();
    ids.sort_unstable();
    ids.dedup();
    for &b in &ids {
        let rows: Vec<usize> = (0..n).filter(|&r| batch[r] == b).collect();
        for j in 0..d {
            let v: Vec<f64> = rows.iter().map(|&r| data[r * d + j]).collect();
            match how {
                Normalisation::ZScore => {
                    let (m, s) = (crate::stats::mean(&v), crate::stats::sd(&v));
                    let s = if s > 0.0 { s } else { 1.0 };
                    for (k, &r) in rows.iter().enumerate() {
                        out[r * d + j] = (v[k] - m) / s;
                    }
                }
                Normalisation::Rank => {
                    let mut order: Vec<usize> = (0..v.len()).collect();
                    order.sort_by(|&a, &c| v[a].total_cmp(&v[c]));
                    let mut i = 0;
                    while i < order.len() {
                        let mut e = i;
                        while e + 1 < order.len() && v[order[e + 1]] == v[order[i]] {
                            e += 1;
                        }
                        let rank = (i + e) as f64 / 2.0 + 1.0;
                        for &o in &order[i..=e] {
                            out[rows[o] * d + j] = rank / v.len() as f64;
                        }
                        i = e + 1;
                    }
                }
            }
        }
    }
    Ok(out)
}

fn check(data: &[f64], n: usize, d: usize, batch: &[usize]) -> Result<(), String> {
    if n == 0 || d == 0 {
        return Err("batch correction needs at least one cell and one marker".into());
    }
    if data.len() != n * d {
        return Err(format!("the data should hold {n} cells x {d} markers = {} values, it holds {}", n * d, data.len()));
    }
    if batch.len() != n {
        return Err(format!("there are {n} cells but {} batch labels", batch.len()));
    }
    if let Some(i) = data.iter().position(|v| !v.is_finite()) {
        return Err(format!("cell {} marker {} is not a finite number", i / d + 1, i % d + 1));
    }
    Ok(())
}

/// Steps 3-4 for a given grouping: ComBat inside each group, then the cap. Public so the per-group correction can be
/// checked on its own (and used with groups from another clustering).
pub fn combat_within_groups(data: &[f64], n: usize, d: usize, batch: &[usize], condition: Option<&[usize]>, groups: &[usize], opt: &ClusterCombatOptions) -> Result<ClusterCombat, String> {
    check(data, n, d, batch)?;
    if groups.len() != n {
        return Err(format!("there are {n} cells but {} group labels", groups.len()));
    }
    if let Some(c) = condition {
        if c.len() != n {
            return Err(format!("there are {n} cells but {} condition labels", c.len()));
        }
    }
    if opt.min_cells < 2 {
        return Err("a batch needs at least 2 cells in a group to estimate its spread; min_cells must be at least 2".into());
    }
    let mut corrected = data.to_vec();
    let ngroups = groups.iter().max().map_or(0, |m| m.saturating_add(1));
    if ngroups > n {
        return Err(format!("group labels must be numbered from 0 without large gaps (the highest is {} for {n} cells)", ngroups - 1));
    }
    let mut members: Vec<Vec<usize>> = vec![Vec::new(); ngroups];
    for (r, &g) in groups.iter().enumerate() {
        members[g].push(r);
    }
    let mut reports = Vec::new();
    let mut left: std::collections::BTreeMap<UnchangedReason, (usize, usize)> = std::collections::BTreeMap::new();
    let mut leave = |reason: UnchangedReason, cells: usize| {
        if cells > 0 {
            let e = left.entry(reason).or_insert((0, 0));
            *e = (e.0 + 1, e.1 + cells);
        }
    };
    for (g, rows) in members.iter().enumerate() {
        if rows.is_empty() {
            continue;
        }
        let mut per_batch: std::collections::BTreeMap<usize, Vec<usize>> = std::collections::BTreeMap::new();
        for &r in rows {
            per_batch.entry(batch[r]).or_default().push(r);
        }
        let batches = per_batch.len();
        let small: Vec<usize> = per_batch.iter().filter(|(_, v)| v.len() < opt.min_cells).map(|(b, _)| *b).collect();
        let keep: Vec<usize> = per_batch.iter().filter(|(_, v)| v.len() >= opt.min_cells).flat_map(|(_, v)| v.clone()).collect();
        let mut notes = Vec::new();
        if !small.is_empty() {
            notes.push(format!("batch(es) {small:?} have fewer than {} cells here and were left unchanged", opt.min_cells));
        }
        let kept_batches = batches - small.len();
        let mut done = 0;
        let mut skipped_markers = Vec::new();
        if batches == 1 {
            leave(UnchangedReason::OneBatch, rows.len());
            notes = vec!["only one batch in this group; left unchanged".into()];
        } else if kept_batches < 2 {
            leave(UnchangedReason::TooFewCells, rows.len());
            notes.push("fewer than two batches with enough cells remain; the group was left unchanged".into());
        } else {
            let m = keep.len();
            leave(UnchangedReason::TooFewCells, rows.len() - m);
            let sb: Vec<usize> = keep.iter().map(|&r| batch[r]).collect();
            let cov = condition.map(|c| one_hot(&keep.iter().map(|&r| c[r]).collect::<Vec<_>>()));
            let covariates = match &cov {
                Some((mat, p)) if *p > 0 => Some((mat.as_slice(), *p)),
                _ => None,
            };
            let correct = |markers: &[usize]| {
                let sub: Vec<f64> = keep.iter().flat_map(|&r| markers.iter().map(move |&j| data[r * d + j])).collect();
                fit(&sub, m, markers.len(), &sb, covariates, &opt.combat)
            };
            let mut markers: Vec<usize> = (0..d).collect();
            let mut res = correct(&markers);
            if let Err(ComBatError::NoVariation(flat)) = &res {
                // the markers that do not vary stay as they are; the model for the others does not involve them
                if d - flat.len() >= 2 {
                    skipped_markers = flat.clone();
                    markers.retain(|j| !flat.contains(j));
                    res = correct(&markers);
                }
            }
            match res {
                Ok(res) => {
                    let g = markers.len();
                    for (k, &r) in keep.iter().enumerate() {
                        for (c, &j) in markers.iter().enumerate() {
                            corrected[r * d + j] = res.adjusted[k * g + c];
                        }
                    }
                    done = m;
                    if !skipped_markers.is_empty() {
                        let names: Vec<String> = skipped_markers.iter().map(|j| (j + 1).to_string()).collect();
                        notes.push(format!("marker(s) {} do not vary in this group and were left unchanged; the others were corrected", names.join(", ")));
                    }
                }
                Err(e) => {
                    skipped_markers.clear();
                    leave(UnchangedReason::Refused, m);
                    notes.push(format!("ComBat refused this group, left unchanged: {}", String::from(e)));
                }
            }
        }
        reports.push(GroupReport { group: g, cells: rows.len(), batches, corrected_cells: done, skipped_markers, note: (!notes.is_empty()).then(|| notes.join("; ")) });
    }
    let mut capped_values = 0;
    if opt.cap {
        for j in 0..d {
            let (lo, hi) = (0..n).fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), r| (a.min(data[r * d + j]), b.max(data[r * d + j])));
            for r in 0..n {
                let v = &mut corrected[r * d + j];
                if *v < lo || *v > hi {
                    *v = v.clamp(lo, hi);
                    capped_values += 1;
                }
            }
        }
    }
    let unchanged_cells = n - reports.iter().map(|r| r.corrected_cells).sum::<usize>();
    Ok(ClusterCombat {
        corrected,
        groups: groups.to_vec(),
        unchanged_cells,
        unchanged_groups: reports.iter().filter(|r| r.corrected_cells == 0).count(),
        left_unchanged: left.into_iter().map(|(reason, (groups, cells))| LeftUnchanged { reason, groups, cells }).collect(),
        composition: composition(batch, groups)?,
        condition_declared: condition.is_some_and(|c| c.iter().any(|v| *v != c[0])),
        reports,
        capped_values,
    })
}

/// The whole method: normalise per batch, group with a SOM, ComBat per group, cap.
pub fn cluster_combat(data: &[f64], n: usize, d: usize, batch: &[usize], condition: Option<&[usize]>, opt: &ClusterCombatOptions) -> Result<ClusterCombat, String> {
    check(data, n, d, batch)?;
    if opt.rounds == 0 {
        return Err("rounds must be at least 1".into());
    }
    let mut ids = batch.to_vec();
    ids.sort_unstable();
    ids.dedup();
    if ids.len() < 2 {
        return Err("all cells are in one batch; there is no batch effect to correct".into());
    }
    // Round 1 groups the input. Every later round trains a new SOM on the previous round's corrected values and then
    // corrects the ORIGINAL data inside those groups (the suggestion in the report for type-specific shifts).
    let mut current = data.to_vec();
    let mut result: Option<ClusterCombat> = None;
    for round in 0..opt.rounds {
        let norm = normalise_per_batch(&current, n, d, batch, opt.normalisation)?;
        let som = Som::train(&norm, n, d, opt.xdim, opt.ydim, opt.rlen, opt.seed.wrapping_add(round as u64 * 0x9E37_79B9_7F4A_7C15))?;
        let groups = som.assign(&norm, n);
        let res = combat_within_groups(data, n, d, batch, condition, &groups, opt)?;
        current = res.corrected.clone();
        result = Some(res);
    }
    result.ok_or_else(|| "no round ran".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::batchnorm::wasserstein_1d;
    use crate::rng::Rng;

    fn normal(r: &mut Rng) -> f64 {
        let u = r.next_f64().max(1e-300);
        (-2.0 * u.ln()).sqrt() * (std::f64::consts::TAU * r.next_f64()).cos()
    }

    /// Three cell types x two batches x two conditions, 4 markers. Batch 1 shifts every marker and stretches it by
    /// 1.3. Condition 1 raises marker 3 by 1.5 in cell type 0 only (the biology). With `type_specific`, the shift of
    /// a marker differs between cell types (up to 2.25 noise SDs, with opposite signs); otherwise all cell types share
    /// the first row of shifts.
    fn data_with(n: usize, seed: u64, type_specific: bool) -> (Vec<f64>, Vec<usize>, Vec<usize>, Vec<usize>) {
        let mut r = Rng::new(seed);
        let centres = [[1.0, 1.0, 5.0, 2.0], [5.0, 1.0, 1.0, 2.0], [3.0, 5.0, 3.0, 2.0]];
        let all = [[0.8, 0.5, -0.6, 0.7], [-0.5, 0.9, 0.4, 0.6], [0.6, -0.7, 0.8, 0.5]];
        let shifts = if type_specific { all } else { [all[0]; 3] };
        let (mut x, mut b, mut c, mut t) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for i in 0..n {
            let ty = i % 3;
            let bt = (i / 3) % 2;
            let cond = (i / 6) % 2;
            for j in 0..4 {
                let bio = if ty == 0 && j == 3 && cond == 1 { 1.5 } else { 0.0 };
                let stretch = if bt == 1 { 1.3 } else { 1.0 };
                let shift = if bt == 1 { shifts[ty][j] } else { 0.0 };
                x.push(centres[ty][j] + bio + shift + stretch * 0.4 * normal(&mut r));
            }
            b.push(bt);
            c.push(cond);
            t.push(ty);
        }
        (x, b, c, t)
    }

    fn data(n: usize, seed: u64) -> (Vec<f64>, Vec<usize>, Vec<usize>, Vec<usize>) {
        data_with(n, seed, true)
    }

    fn marker(x: &[f64], d: usize, j: usize, rows: impl Iterator<Item = usize>) -> Vec<f64> {
        rows.map(|r| x[r * d + j]).collect()
    }

    /// Summed Wasserstein-1 distance between the two batches over cell types and markers (the marker carrying the
    /// condition effect left out), and the condition gap in that marker within each batch.
    fn measure(v: &[f64], n: usize, b: &[usize], c: &[usize], t: &[usize]) -> (f64, [f64; 2]) {
        let mut w = 0.0;
        for ty in 0..3 {
            for j in 0..4 {
                if ty == 0 && j == 3 {
                    continue;
                }
                let col = |bt: usize| marker(v, 4, j, (0..n).filter(|&q| t[q] == ty && b[q] == bt));
                w += wasserstein_1d(&col(0), &col(1)).unwrap();
            }
        }
        let mean = |x: &[f64]| x.iter().sum::<f64>() / x.len() as f64;
        let gap = |bt: usize| {
            let grp = |cd: usize| marker(v, 4, 3, (0..n).filter(|&q| t[q] == 0 && b[q] == bt && c[q] == cd));
            mean(&grp(1)) - mean(&grp(0))
        };
        (w, [gap(0), gap(1)])
    }

    #[test]
    fn a_batch_shift_is_removed_and_a_real_condition_difference_survives() {
        // the full method, on a batch effect shared by the cell types (what the per-batch normalisation can line up)
        let n = 6000;
        let (x, b, c, t) = data_with(n, 4, false);
        let opt = ClusterCombatOptions { xdim: 4, ydim: 4, ..Default::default() };
        let res = cluster_combat(&x, n, 4, &b, Some(&c), &opt).unwrap();
        let ((before, _), (after, gaps)) = (measure(&x, n, &b, &c, &t), measure(&res.corrected, n, &b, &c, &t));
        eprintln!("shared batch effect, SOM groups: summed batch W1 {before:.3} -> {after:.3}; condition gaps {gaps:.3?}");
        assert!(after < 0.2 * before, "summed batch W1 {before:.3} -> {after:.3}");
        for g in gaps {
            assert!((g - 1.5).abs() < 0.3, "condition gap {g} (true 1.5)");
        }
        assert!(res.unchanged_cells < n / 50, "{:?}", res.reports.iter().filter(|r| r.note.is_some()).collect::<Vec<_>>());
    }

    #[test]
    fn type_specific_shifts_are_removed_within_cell_types_and_the_som_limit_is_measured() {
        // a shift that differs by cell type: ComBat inside the true cell types removes it ...
        let n = 6000;
        let (x, b, c, t) = data(n, 4);
        let opt = ClusterCombatOptions { xdim: 4, ydim: 4, ..Default::default() };
        let by_type = combat_within_groups(&x, n, 4, &b, Some(&c), &t, &opt).unwrap();
        let ((before, _), (after, gaps)) = (measure(&x, n, &b, &c, &t), measure(&by_type.corrected, n, &b, &c, &t));
        assert!(after < 0.1 * before, "true groups: summed batch W1 {before:.3} -> {after:.3}");
        for g in gaps {
            assert!((g - 1.5).abs() < 0.3, "condition gap {g} (true 1.5)");
        }
        // ... but the per-batch z-score cannot line up such shifts, so the SOM groups mix batches unevenly and the
        // full method removes less (measured 72% here; documented in the report as a limitation). Guard against a
        // regression of that number, not a claim of quality:
        let som = cluster_combat(&x, n, 4, &b, Some(&c), &opt).unwrap();
        let (after_som, _) = measure(&som.corrected, n, &b, &c, &t);
        eprintln!("type-specific batch effect: summed W1 {before:.3} -> true groups {after:.3}, SOM groups {after_som:.3}");
        assert!(after_som < 0.3 * before, "SOM groups: {before:.3} -> {after_som:.3}");
    }

    #[test]
    fn a_second_round_helps_type_specific_shifts_and_keeps_the_condition() {
        // the second round groups the corrected data and corrects the original inside the new groups: it removes
        // 77% (vs 72% for one round, 97% for the true cell types) and the condition difference still survives
        let n = 6000;
        let (x, b, c, t) = data(n, 4);
        let opt = ClusterCombatOptions { xdim: 4, ydim: 4, ..Default::default() };
        let (before, _) = measure(&x, n, &b, &c, &t);
        let one = cluster_combat(&x, n, 4, &b, Some(&c), &opt).unwrap();
        let two = cluster_combat(&x, n, 4, &b, Some(&c), &ClusterCombatOptions { rounds: 2, ..opt.clone() }).unwrap();
        let (after1, _) = measure(&one.corrected, n, &b, &c, &t);
        let (after2, gaps) = measure(&two.corrected, n, &b, &c, &t);
        eprintln!("type-specific: {before:.3} -> round 1 {after1:.3}, round 2 {after2:.3}; condition gaps round 2 {gaps:.3?}");
        assert!(after2 < after1, "a second round should help: {after1:.3} -> {after2:.3}");
        for g in gaps {
            assert!((g - 1.5).abs() < 0.3, "condition gap {g} (true 1.5)");
        }
    }

    #[test]
    fn groups_that_cannot_be_corrected_are_left_unchanged_and_reported() {
        let n = 600;
        let (x, mut b, _, _) = data(n, 6);
        // group 0: only batch 0; group 1: batch 1 has 3 cells (< min_cells); group 2: fine
        let groups: Vec<usize> = (0..n).map(|r| r % 3).collect();
        for r in 0..n {
            if groups[r] == 0 {
                b[r] = 0;
            }
        }
        let mut seen = 0;
        for r in 0..n {
            if groups[r] == 1 && b[r] == 1 {
                seen += 1;
                if seen > 3 {
                    b[r] = 0;
                }
            }
        }
        let res = combat_within_groups(&x, n, 4, &b, None, &groups, &ClusterCombatOptions { cap: false, ..Default::default() }).unwrap();
        assert!(res.reports[0].note.as_deref().unwrap().contains("only one batch"));
        assert!(res.reports[1].note.as_deref().unwrap().contains("fewer than 5 cells"));
        assert_eq!(res.reports[1].corrected_cells, 0);
        assert!(res.reports[2].note.is_none() && res.reports[2].corrected_cells == 200);
        for r in 0..n {
            if groups[r] != 2 {
                assert_eq!(&res.corrected[r * 4..(r + 1) * 4], &x[r * 4..(r + 1) * 4], "cell {r} should be unchanged");
            }
        }
        assert_eq!(res.unchanged_cells, 400);
        assert_eq!(res.unchanged_groups, 2);
        assert_eq!(
            res.left_unchanged,
            vec![LeftUnchanged { reason: UnchangedReason::OneBatch, groups: 1, cells: 200 }, LeftUnchanged { reason: UnchangedReason::TooFewCells, groups: 1, cells: 200 }]
        );
        assert!(!res.condition_declared);
    }

    #[test]
    fn a_marker_constant_in_a_group_does_not_cost_the_others_their_correction() {
        // marker 2 is off (exactly 0) in group 1, as a compensated and clipped channel can be
        let n = 1200;
        let (mut x, b, c, t) = data(n, 9);
        for r in 0..n {
            if t[r] == 1 {
                x[r * 4 + 2] = 0.0;
            }
        }
        let opt = ClusterCombatOptions { cap: false, ..Default::default() };
        let res = combat_within_groups(&x, n, 4, &b, Some(&c), &t, &opt).unwrap();
        assert_eq!(res.unchanged_cells, 0, "{:?}", res.reports);
        assert_eq!(res.reports[1].skipped_markers, vec![2]);
        assert!(res.reports[1].note.as_deref().unwrap().contains("marker(s) 3 "));
        assert!(res.reports[0].skipped_markers.is_empty() && res.reports[0].note.is_none());
        // the others are exactly what ComBat gives for that group without the marker
        let rows: Vec<usize> = (0..n).filter(|&r| t[r] == 1).collect();
        let sub: Vec<f64> = rows.iter().flat_map(|&r| [x[r * 4], x[r * 4 + 1], x[r * 4 + 3]]).collect();
        let (cov, p) = one_hot(&rows.iter().map(|&r| c[r]).collect::<Vec<_>>());
        let want = crate::combat::combat(&sub, rows.len(), 3, &rows.iter().map(|&r| b[r]).collect::<Vec<_>>(), Some((&cov, p)), &opt.combat).unwrap();
        for (k, &r) in rows.iter().enumerate() {
            for (q, j) in [0, 1, 3].into_iter().enumerate() {
                let (got, want) = (res.corrected[r * 4 + j], want.adjusted[k * 3 + q]);
                assert!((got - want).abs() < 1e-12 && got != x[r * 4 + j], "cell {r} marker {j}: {got} vs {want}"); // the row order differs, so rounding does
            }
            assert_eq!(res.corrected[r * 4 + 2], 0.0);
        }
        // with fewer than two varying markers ComBat has nothing to share between, and the group is refused
        for r in 0..n {
            if t[r] == 1 {
                x[r * 4] = 0.0;
                x[r * 4 + 1] = 0.0;
            }
        }
        let res = combat_within_groups(&x, n, 4, &b, Some(&c), &t, &opt).unwrap();
        assert_eq!(res.left_unchanged, vec![LeftUnchanged { reason: UnchangedReason::Refused, groups: 1, cells: 400 }]);
        assert!(res.reports[1].skipped_markers.is_empty() && res.condition_declared);
    }

    #[test]
    fn a_different_mix_of_cell_types_shows_in_the_composition() {
        // the same three cell types, equal shares in both batches or 80/10/10 against 10/80/10; no other difference
        let run = |mix: [[f64; 3]; 2], n: usize| {
            let mut r = Rng::new(31);
            let centres = [[1.0, 1.0, 5.0, 2.0], [5.0, 1.0, 1.0, 2.0], [3.0, 5.0, 3.0, 2.0]];
            let (mut x, mut b, mut t) = (Vec::new(), Vec::new(), Vec::new());
            for i in 0..n {
                let bt = i % 2;
                let u = r.next_f64();
                let ty = if u < mix[bt][0] { 0 } else if u < mix[bt][0] + mix[bt][1] { 1 } else { 2 };
                x.extend(centres[ty].iter().map(|m| m + 0.4 * normal(&mut r)));
                b.push(bt);
                t.push(ty);
            }
            let res = cluster_combat(&x, n, 4, &b, None, &ClusterCombatOptions::default()).unwrap();
            // how far the correction moved the centre of cell type 0 in marker 0
            let mean = |v: &[f64]| marker(v, 4, 0, (0..n).filter(|&q| t[q] == 0)).iter().sum::<f64>() / t.iter().filter(|&&q| q == 0).count() as f64;
            let moved = (mean(&res.corrected) - mean(&x)).abs();
            (res, moved)
        };
        let third = [1.0 / 3.0; 3];
        let (same, moved_same) = run([third, third], 6000);
        let (mixed, moved_mixed) = run([[0.8, 0.1, 0.1], [0.1, 0.8, 0.1]], 6000);
        for (what, r, m) in [("equal", &same, moved_same), ("80/20", &mixed, moved_mixed)] {
            let c = &r.composition;
            eprintln!("{what} mix: overall {:.3} (by chance {:.3}), largest in one group {:.3} at {:?}; type 0 moved {m:.3}", c.overall_difference, c.overall_by_chance, c.largest_difference, c.largest_at);
            for i in 0..2 {
                assert!((c.shares[i * c.groups.len()..(i + 1) * c.groups.len()].iter().sum::<f64>() - 1.0).abs() < 1e-12);
            }
        }
        assert!(same.composition.overall_difference < 2.0 * same.composition.overall_by_chance);
        assert!(mixed.composition.overall_difference > 0.4 && mixed.composition.overall_difference > 5.0 * mixed.composition.overall_by_chance);
        // by hand, on given groups
        let c = composition(&[7, 7, 7, 7, 7, 9, 9, 9, 9, 9], &[4, 4, 4, 4, 2, 4, 2, 2, 2, 2]).unwrap();
        assert_eq!((c.batches.clone(), c.groups.clone(), c.shares.clone()), (vec![7, 9], vec![2, 4], vec![0.2, 0.8, 0.8, 0.2]));
        assert!((c.largest_difference - 0.6).abs() < 1e-12 && (c.overall_difference - 0.6).abs() < 1e-12);
        assert_eq!(c.largest_at, (2, 9, 7));
    }

    #[test]
    fn a_condition_confounded_with_batch_inside_a_group_is_reported_not_forced() {
        let n = 600;
        let (x, b, _, _) = data(n, 7);
        let groups = vec![0; n];
        let cond: Vec<usize> = b.clone();
        let res = combat_within_groups(&x, n, 4, &b, Some(&cond), &groups, &ClusterCombatOptions::default()).unwrap();
        assert!(res.reports[0].note.as_deref().unwrap().contains("confounded"));
        assert_eq!(res.left_unchanged, vec![LeftUnchanged { reason: UnchangedReason::Refused, groups: 1, cells: n }]);
        assert_eq!(res.corrected, x);
    }

    #[test]
    fn normalisation_and_cap() {
        let x = vec![1.0, 10.0, 2.0, 20.0, 3.0, 30.0, 5.0, 1.0, 5.0, 2.0];
        let z = normalise_per_batch(&x, 5, 2, &[0, 0, 0, 1, 1], Normalisation::ZScore).unwrap();
        assert!((z[0] + 1.224744871391589).abs() < 1e-12 && (z[6] - 0.0).abs() < 1e-12 && (z[7] + 1.0).abs() < 1e-12);
        let rk = normalise_per_batch(&x, 5, 2, &[0, 0, 0, 1, 1], Normalisation::Rank).unwrap();
        assert_eq!(rk, vec![1.0 / 3.0, 1.0 / 3.0, 2.0 / 3.0, 2.0 / 3.0, 1.0, 1.0, 0.75, 0.5, 0.75, 1.0]);
        // reproducible
        let n = 900;
        let (x, b, c, _) = data(n, 8);
        let opt = ClusterCombatOptions { xdim: 3, ydim: 3, ..Default::default() };
        let a = cluster_combat(&x, n, 4, &b, Some(&c), &opt).unwrap();
        assert_eq!(a, cluster_combat(&x, n, 4, &b, Some(&c), &opt).unwrap());
        for j in 0..4 {
            let col = |v: &[f64]| (0..n).map(|r| v[r * 4 + j]).collect::<Vec<_>>();
            let (lo, hi) = (crate::stats::min(&col(&x)), crate::stats::max(&col(&x)));
            assert!(col(&a.corrected).iter().all(|v| *v >= lo && *v <= hi));
        }
    }

    #[test]
    fn bad_input_is_an_error_not_a_panic() {
        let o = ClusterCombatOptions::default();
        assert!(cluster_combat(&[], 0, 2, &[], None, &o).is_err());
        assert!(cluster_combat(&[1.0; 6], 3, 2, &[0, 1], None, &o).unwrap_err().contains("batch labels"));
        assert!(cluster_combat(&[1.0, f64::NAN, 0.0, 1.0], 2, 2, &[0, 1], None, &o).unwrap_err().contains("cell 1 marker 2"));
        assert!(cluster_combat(&[1.0; 4], 2, 2, &[0, 0], None, &o).unwrap_err().contains("one batch"));
        assert!(combat_within_groups(&[1.0; 4], 2, 2, &[0, 1], None, &[0], &o).unwrap_err().contains("group labels"));
        assert!(combat_within_groups(&[1.0; 4], 2, 2, &[0, 1], Some(&[0]), &[0, 0], &o).unwrap_err().contains("condition"));
        assert!(combat_within_groups(&[1.0; 4], 2, 2, &[0, 1], None, &[0, 0], &ClusterCombatOptions { min_cells: 1, ..o }).is_err());
    }
}
