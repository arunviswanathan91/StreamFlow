//! Signal-stability cleaning in the manner of PeacoQC (Emmaneel et al., Cytometry A 2022;101(4):325-338), written
//! from the paper's description of the method (no code of the R package is used):
//!
//! 1. The events, in acquisition order, are cut into bins of `events_per_bin` that overlap by half.
//! 2. For every channel, the density of each bin (a Gaussian-smoothed histogram on the channel's common grid) gives
//!    its peaks: local maxima at least `peak_fraction` of that bin's highest density.
//! 3. The channel's reference peaks are the main peaks of the whole channel (as many as bins most often have); each
//!    bin's peak nearest a reference peak continues that peak's trajectory over the run.
//! 4. Isolation tree (when there are at least `it_min_bins` bins): the bins x trajectories matrix (a bin missing a
//!    peak takes that trajectory's median) is split recursively, each time on the trajectory and value that reduce
//!    the spread most; a node is split only while the relative reduction of its standard deviation reaches `it_limit`.
//!    The largest leaf holds the good bins; every other bin is flagged. The paper describes the tree (deterministic,
//!    split on the largest SD reduction, stop below a gain limit, keep the largest leaf) but not the gain's exact
//!    formula: here it is the relative SD reduction on the split trajectory, `1 - (n_l sd_l + n_r sd_r) / (n sd)`.
//!    Checked against the R package (PeacoQC 1.x run as a program on the same matrices, 2026-12-08): the tree's
//!    kept bins matched R's exactly on 6 of 6 files (4 real, 2 with an injected shift).
//! 5. On the bins the tree kept, each trajectory is smoothed (Gaussian over `smooth_bins` bins; the paper uses a
//!    smoothing spline) and a bin whose value lies more than `mad` scaled MADs from the trajectory's median is
//!    flagged (the paper's MAD step). Peak positions are refined between grid points, so a small sustained move is
//!    not lost to the grid. Against R on the same 6 files: kappa 0.955-1.0 on 4; on one Aria file R's MAD step
//!    removes 7.4 % (small scatter drifts) where this removes none.
//! 6. A stretch of fewer than `consecutive_bins` good bins between flagged bins is removed as well.
//!
//! An event is kept when every bin holding it is good. The values given should be on the scale the data are gated
//! on (compensated, fluorescence transformed), since peaks are found on an even grid of that scale.

use crate::signal::{convolve_same, histogram};
use crate::stats;

#[derive(Debug, Clone, PartialEq)]
pub struct Options {
    /// Events per bin; `None` = PeacoQC's rule: about 2 n / `max_bins`, rounded up to a multiple of 500, at least
    /// `min_cells`.
    pub events_per_bin: Option<usize>,
    pub min_cells: usize,
    pub max_bins: usize,
    /// Scaled MADs from the median beyond which a bin is flagged.
    pub mad: f64,
    pub consecutive_bins: usize,
    /// Smallest peak kept, as a fraction of the bin's highest density.
    pub peak_fraction: f64,
    /// SD, in bins, of the Gaussian that smooths each peak trajectory before the MAD test.
    pub smooth_bins: f64,
    /// Run the isolation-tree step (step 4).
    pub isolation_tree: bool,
    /// Smallest relative SD reduction that splits a node.
    pub it_limit: f64,
    /// The tree runs only with at least this many bins (fewer bins make its leaves meaningless).
    pub it_min_bins: usize,
    /// A peak trajectory is used only when its peak is found in at least this fraction of the bins (the R package's
    /// documented `min_nr_bins_peakdetection`, 10 %). A peak seen in a few bins only is filled with its median in all
    /// the others: the tree then splits those few bins off at a gain near 1, and with dozens of dyes such sparse peaks
    /// chipped half of a stable Aurora run away (bins removed: 51 % here, 4 % by R).
    pub min_peak_bins: f64,
}

impl Default for Options {
    fn default() -> Self {
        Self { events_per_bin: None, min_cells: 150, max_bins: 500, mad: 6.0, consecutive_bins: 5, peak_fraction: 1.0 / 3.0, smooth_bins: 4.0, isolation_tree: true, it_limit: 0.6, it_min_bins: 150, min_peak_bins: 0.10 }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Cleaned {
    pub keep: Vec<bool>,
    pub events_per_bin: usize,
    /// Bin `k` starts at event `k * events_per_bin / 2`.
    pub bad_bins: Vec<bool>,
    /// Bins flagged by the MAD step, per channel (in the order given); bins the tree already removed are not counted.
    pub flagged_per_channel: Vec<usize>,
    /// Bins removed only because they were a short good stretch between flagged bins.
    pub consecutive_removed: usize,
    /// Bins outside the isolation tree's largest leaf; `None` when the tree did not run (switched off, too few bins).
    pub it_flagged: Option<usize>,
    /// The tree's splits in the order made: (channel index as given, gain, bins left, bins right).
    pub it_splits: Vec<(usize, f64, usize, usize)>,
}

impl Cleaned {
    pub fn removed_pct(&self) -> f64 {
        100.0 * self.keep.iter().filter(|&&k| !k).count() as f64 / self.keep.len().max(1) as f64
    }
}

/// PeacoQC's events-per-bin rule.
pub fn events_per_bin(n: usize, min_cells: usize, max_bins: usize) -> usize {
    let step = 500;
    let m = (2 * n).div_ceil(max_bins.max(1));
    (m / step * step + step).max(min_cells)
}

const GRID: usize = 512;

/// The density of `v` on the grid `lo..hi`: a histogram smoothed by a Gaussian of `bw_bins` grid steps.
fn density(v: &[f64], lo: f64, hi: f64, kernel: &[f64]) -> Vec<f64> {
    let (h, _) = histogram(v, GRID, Some((lo, hi)));
    convolve_same(&h, kernel)
}

/// Local maxima of `d` (a plateau counts once, at its middle) at least `frac` of the highest, as grid positions.
fn peaks(d: &[f64], frac: f64) -> Vec<f64> {
    let top = d.iter().cloned().fold(0.0, f64::max);
    if top <= 0.0 {
        return vec![];
    }
    let mut out = Vec::new();
    let mut i = 1;
    while i + 1 < d.len() {
        if d[i] > d[i - 1] {
            let mut j = i;
            while j + 1 < d.len() && d[j + 1] == d[i] {
                j += 1;
            }
            if j + 1 < d.len() && d[j + 1] < d[i] && d[i] >= frac * top {
                // a single-point maximum is refined by the parabola through it and its neighbours, so a peak's
                // position is continuous rather than snapped to the grid
                let pos = if i == j {
                    let (a, b, c) = (d[i - 1], d[i], d[i + 1]);
                    let den = a - 2.0 * b + c;
                    if den < 0.0 { i as f64 + (0.5 * (a - c) / den).clamp(-0.5, 0.5) } else { i as f64 }
                } else {
                    0.5 * (i + j) as f64
                };
                out.push(pos);
            }
            i = j + 1;
        } else {
            i += 1;
        }
    }
    out
}

fn gauss_kernel(sd: f64) -> Vec<f64> {
    let r = (4.0 * sd).ceil().max(1.0) as isize;
    let k: Vec<f64> = (-r..=r).map(|i| (-0.5 * (i as f64 / sd).powi(2)).exp()).collect();
    let s: f64 = k.iter().sum();
    k.into_iter().map(|x| x / s).collect()
}

/// Marks every stretch of fewer than `min_run` good bins that has flagged bins on both sides; returns how many.
pub fn fill_short_runs(bad: &mut [bool], min_run: usize) -> usize {
    let (n, mut k, mut filled) = (bad.len(), 0, 0);
    while k < n {
        if bad[k] {
            k += 1;
            continue;
        }
        let start = k;
        while k < n && !bad[k] {
            k += 1;
        }
        if start > 0 && k < n && k - start < min_run {
            bad[start..k].iter_mut().for_each(|b| *b = true);
            filled += k - start;
        }
    }
    filled
}

/// Clean one sample. `channels[c][i]` is channel `c`'s value for event `i`, events in acquisition order.
pub fn clean(channels: &[Vec<f64>], opt: &Options) -> Result<Cleaned, String> {
    let n = channels.first().map_or(0, Vec::len);
    if channels.iter().any(|c| c.len() != n) {
        return Err("channels of different lengths".into());
    }
    let epb = opt.events_per_bin.unwrap_or_else(|| events_per_bin(n, opt.min_cells, opt.max_bins)).max(2);
    let step = epb / 2;
    if n < 2 * epb {
        return Err(format!("{n} events: too few for bins of {epb} (needs at least {})", 2 * epb));
    }
    let n_bins = (n - epb) / step + 1;
    let span = |k: usize| (k * step, if k + 1 == n_bins { n } else { k * step + epb });
    let mut flagged = vec![false; n_bins];
    let mut per_channel = Vec::with_capacity(channels.len());
    let mut trajectories: Vec<(usize, Vec<Option<f64>>)> = Vec::new();
    for (ci, ch) in channels.iter().enumerate() {
        let fin: Vec<f64> = ch.iter().copied().filter(|x| x.is_finite()).collect();
        if fin.len() < epb {
            per_channel.push(0);
            continue;
        }
        let (lo, hi) = (stats::percentile(&fin, 0.5), stats::percentile(&fin, 99.5));
        if !(hi > lo) {
            per_channel.push(0);
            continue;
        }
        let (lo, hi) = (lo - 0.05 * (hi - lo), hi + 0.05 * (hi - lo));
        // bandwidth: Silverman's rule on a bin's worth of events, in grid steps (at least one)
        let sd = stats::sd(&fin);
        let iqr = stats::percentile(&fin, 75.0) - stats::percentile(&fin, 25.0);
        let spread = if iqr > 0.0 { sd.min(iqr / 1.34) } else { sd };
        let bw = (0.9 * spread * (epb as f64).powf(-0.2)) / ((hi - lo) / GRID as f64);
        let kernel = gauss_kernel(bw.max(1.0));
        let bin_peaks: Vec<Vec<f64>> = (0..n_bins)
            .map(|k| {
                let (a, b) = span(k);
                peaks(&density(&ch[a..b], lo, hi, &kernel), opt.peak_fraction)
            })
            .collect();
        // how many peaks a bin most often has, and that many main peaks of the whole channel
        let mut counts = vec![0usize; 8];
        for p in &bin_peaks {
            counts[p.len().min(7)] += 1;
        }
        let k_ref = (1..8).max_by_key(|&k| (counts[k], std::cmp::Reverse(k))).unwrap_or(1);
        let whole = density(&fin, lo, hi, &kernel);
        let mut refs: Vec<f64> = peaks(&whole, 0.0);
        refs.sort_by(|a, b| whole[*b as usize].total_cmp(&whole[*a as usize]));
        refs.truncate(k_ref);
        refs.sort_by(f64::total_cmp);
        if refs.is_empty() {
            per_channel.push(0);
            continue;
        }
        per_channel.push(usize::MAX); // filled after the MAD step
        for (r, &rp) in refs.iter().enumerate() {
            // a bin's peak belongs to this reference when it is nearer to it than to the neighbouring references
            let left = if r > 0 { 0.5 * (refs[r - 1] + rp) } else { f64::NEG_INFINITY };
            let right = if r + 1 < refs.len() { 0.5 * (refs[r + 1] + rp) } else { f64::INFINITY };
            let traj: Vec<Option<f64>> = bin_peaks.iter().map(|p| p.iter().copied().filter(|&x| x > left && x <= right).min_by(|a, b| (a - rp).abs().total_cmp(&(b - rp).abs()))).collect();
            let found = traj.iter().flatten().count();
            if found >= 3 && found as f64 >= opt.min_peak_bins * n_bins as f64 {
                trajectories.push((ci, traj));
            }
        }
    }
    // step 4: the isolation tree on every trajectory (a bin missing a peak takes the trajectory's median)
    let mut it_splits = Vec::new();
    let it_good = if opt.isolation_tree && n_bins >= opt.it_min_bins && !trajectories.is_empty() {
        let filled: Vec<Vec<f64>> = trajectories
            .iter()
            .map(|(_, t)| {
                let fill = stats::median(&t.iter().flatten().copied().collect::<Vec<_>>());
                t.iter().map(|v| v.unwrap_or(fill)).collect()
            })
            .collect();
        let (good, splits) = isolation_tree_good(&filled, n_bins, opt.it_limit);
        it_splits = splits.into_iter().map(|(t, g, l, r)| (trajectories[t].0, g, l, r)).collect();
        Some(good)
    } else {
        None
    };
    let it_flagged = it_good.as_ref().map(|g| g.iter().filter(|&&x| !x).count());
    if let Some(g) = &it_good {
        for (k, &ok) in g.iter().enumerate() {
            if !ok {
                flagged[k] = true;
            }
        }
    }
    // step 5: the MAD test on the bins the tree kept, each trajectory smoothed over neighbouring bins (Gaussian,
    // `smooth_bins` SD; the paper smooths with a spline) so that noise shrinks and a sustained move stays
    let mut mine = vec![vec![false; n_bins]; channels.len()];
    for (ci, traj) in &trajectories {
        let idx: Vec<usize> = (0..n_bins).filter(|&k| traj[k].is_some() && it_good.as_ref().map_or(true, |g| g[k])).collect();
        if idx.len() < 3 {
            continue;
        }
        let vals: Vec<f64> = idx.iter().map(|&k| traj[k].unwrap()).collect();
        let smooth = smooth_series(&vals, opt.smooth_bins);
        let med = stats::median(&smooth);
        let mad = 1.4826 * stats::mad(&smooth);
        // a trajectory that never moves has MAD 0: a hundredth of a grid step is the floor
        let lim = opt.mad * mad.max(0.01);
        for (i, &k) in idx.iter().enumerate() {
            if (smooth[i] - med).abs() > lim {
                mine[*ci][k] = true;
                flagged[k] = true;
            }
        }
    }
    for (ci, m) in mine.iter().enumerate() {
        if per_channel[ci] == usize::MAX {
            per_channel[ci] = m.iter().filter(|&&b| b).count();
        }
    }
    let mut bad = flagged;
    let consecutive_removed = fill_short_runs(&mut bad, opt.consecutive_bins);
    let mut keep = vec![true; n];
    for (k, &b) in bad.iter().enumerate() {
        if b {
            let (a, e) = span(k);
            for x in &mut keep[a..e] {
                *x = false;
            }
        }
    }
    Ok(Cleaned { keep, events_per_bin: epb, bad_bins: bad, flagged_per_channel: per_channel, consecutive_removed, it_flagged, it_splits })
}

/// Gaussian smoothing of a series (edges renormalised); `sd` <= 0 returns it unchanged.
fn smooth_series(v: &[f64], sd: f64) -> Vec<f64> {
    if !(sd > 0.0) || v.len() < 3 {
        return v.to_vec();
    }
    let r = (3.0 * sd).ceil() as isize;
    let w: Vec<f64> = (-r..=r).map(|i| (-0.5 * (i as f64 / sd).powi(2)).exp()).collect();
    (0..v.len() as isize)
        .map(|i| {
            let (mut s, mut ws) = (0.0, 0.0);
            for (j, wj) in (-r..=r).zip(&w) {
                let k = i + j;
                if k >= 0 && (k as usize) < v.len() {
                    s += wj * v[k as usize];
                    ws += wj;
                }
            }
            s / ws
        })
        .collect()
}

/// A node's best split: (gain, trajectory, bins left, bins right).
type Split = (f64, usize, Vec<usize>, Vec<usize>);

/// The bins in the isolation tree's largest leaf (step 4), and the splits made as (trajectory, gain, bins left, bins
/// right). `traj[t][k]`: trajectory `t` in bin `k`.
fn isolation_tree_good(traj: &[Vec<f64>], n_bins: usize, limit: f64) -> (Vec<bool>, Vec<(usize, f64, usize, usize)>) {
    let sdv = |s: f64, q: f64, m: f64| if m < 2.0 { 0.0 } else { ((q - s * s / m).max(0.0) / (m - 1.0)).sqrt() };
    // the best split of one node over every trajectory: (gain, left ids, right ids)
    let best_split = |ids: &[usize]| -> Option<Split> {
        let n = ids.len();
        if n < 4 {
            return None;
        }
        let mut best: Option<Split> = None;
        for (ti, t) in traj.iter().enumerate() {
            let mut order = ids.to_vec();
            order.sort_by(|&a, &b| t[a].total_cmp(&t[b]).then(a.cmp(&b)));
            let (s_all, q_all) = order.iter().fold((0.0, 0.0), |(s, q), &k| (s + t[k], q + t[k] * t[k]));
            let all = sdv(s_all, q_all, n as f64);
            if !(all > 0.0) {
                continue;
            }
            // running sums give each side's SD in O(1)
            let (mut ls, mut lq) = (0.0, 0.0);
            for i in 1..n {
                let x = t[order[i - 1]];
                ls += x;
                lq += x * x;
                if t[order[i]] == x {
                    continue; // split only between different values
                }
                let (ml, mr) = (i as f64, (n - i) as f64);
                let gain = 1.0 - (ml * sdv(ls, lq, ml) + mr * sdv(s_all - ls, q_all - lq, mr)) / (n as f64 * all);
                if best.as_ref().map_or(true, |b| gain > b.0 + 1e-12) {
                    best = Some((gain, ti, order[..i].to_vec(), order[i..].to_vec()));
                }
            }
        }
        best
    };
    let mut leaves: Vec<Vec<usize>> = Vec::new();
    let mut splits = Vec::new();
    let mut stack = vec![(0..n_bins).collect::<Vec<usize>>()];
    while let Some(ids) = stack.pop() {
        match best_split(&ids) {
            Some((gain, t, l, r)) if gain >= limit => {
                splits.push((t, gain, l.len(), r.len()));
                stack.push(r);
                stack.push(l);
            }
            _ => leaves.push(ids),
        }
    }
    // the largest leaf (ties: the one holding the earliest bin) is the good bins
    let big = leaves.iter().max_by(|a, b| a.len().cmp(&b.len()).then(b.iter().min().cmp(&a.iter().min()))).cloned().unwrap_or_default();
    let mut good = vec![false; n_bins];
    for k in big {
        good[k] = true;
    }
    (good, splits)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    fn normal(r: &mut Rng) -> f64 {
        let (u, v) = (r.next_f64().max(1e-300), r.next_f64());
        (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
    }

    /// Three channels over 100,000 events: one bimodal, two unimodal. `shift` moves channel 2 for a range of events.
    fn run(shift: Option<(usize, usize, f64)>, seed: u64) -> Vec<Vec<f64>> {
        let mut r = Rng::new(seed);
        let n = 100_000;
        let mut c = vec![Vec::with_capacity(n); 3];
        for i in 0..n {
            c[0].push(if r.next_f64() < 0.4 { 1.0 } else { 3.5 } + 0.3 * normal(&mut r));
            c[1].push(2.0 + 0.4 * normal(&mut r));
            let s = shift.filter(|&(a, b, _)| (a..b).contains(&i)).map_or(0.0, |t| t.2);
            c[2].push(2.5 + s + 0.35 * normal(&mut r));
        }
        c
    }

    #[test]
    fn the_events_per_bin_rule_is_peacoqcs() {
        assert_eq!(events_per_bin(100_000, 150, 500), 500); // 400 -> 0 * 500 + 500
        assert_eq!(events_per_bin(1_000_000, 150, 500), 4500); // 4000 -> 4000 + 500
        assert_eq!(events_per_bin(10, 150, 500), 500);
    }

    #[test]
    fn a_stable_run_loses_almost_nothing_and_a_shift_is_removed() {
        let clean_run = clean(&run(None, 1), &Options::default()).unwrap();
        assert!(clean_run.removed_pct() < 1.0, "stable run lost {:.2} %", clean_run.removed_pct());
        // channel 2 moves by 1.5 (about 4 SD) for events 40,000-46,000
        let c = clean(&run(Some((40_000, 46_000, 1.5)), 2), &Options::default()).unwrap();
        let removed_in: usize = (40_000..46_000).filter(|&i| !c.keep[i]).count();
        let removed_out: usize = (0..100_000).filter(|&i| !(39_000..47_000).contains(&i) && !c.keep[i]).count();
        assert!(removed_in >= 5_900, "only {removed_in} of the 6,000 shifted events removed");
        assert!(removed_out < 1_000, "{removed_out} events removed away from the shift");
        // the tree took the shift; on its own, the MAD step names the channel that moved
        assert!(c.it_flagged.unwrap() > 10);
        let mad_only = clean(&run(Some((40_000, 46_000, 1.5)), 2), &Options { isolation_tree: false, ..Options::default() }).unwrap();
        let f = &mad_only.flagged_per_channel;
        assert!(f[2] > 10 && f[0] < 3 && f[1] < 3, "{f:?}");
        assert!((40_000..46_000).filter(|&i| !mad_only.keep[i]).count() >= 5_900);
    }

    #[test]
    fn the_isolation_tree_isolates_a_shifted_block_and_leaves_a_stable_run_alone() {
        // 300,000 events -> 1,500 events per bin (rule) -> 399 half-overlapping bins: enough for the tree
        let big = |shift: Option<(usize, usize, f64)>, seed| {
            let mut r = Rng::new(seed);
            let n = 300_000;
            let mut c = vec![Vec::with_capacity(n); 2];
            for i in 0..n {
                c[0].push(2.0 + 0.4 * normal(&mut r));
                let s = shift.filter(|&(a, b, _)| (a..b).contains(&i)).map_or(0.0, |t| t.2);
                c[1].push(2.5 + s + 0.35 * normal(&mut r));
            }
            c
        };
        let stable = clean(&big(None, 5), &Options::default()).unwrap();
        assert_eq!(stable.it_flagged, Some(0), "a stable run has nothing to isolate (removed {:.2} %)", stable.removed_pct());
        let c = clean(&big(Some((120_000, 150_000, 1.5)), 6), &Options::default()).unwrap();
        let it = c.it_flagged.unwrap();
        assert!(it >= 35 && it <= 45, "the tree flagged {it} bins; the shift covers about 40");
        assert!((120_000..150_000).filter(|&i| !c.keep[i]).count() >= 29_900);
        // too few bins: the tree does not run
        let few = Options { events_per_bin: Some(5_000), ..Options::default() };
        assert_eq!(clean(&run(None, 1), &few).unwrap().it_flagged, None);
    }

    #[test]
    fn short_good_stretches_between_bad_bins_go_too() {
        // two shifted stretches 750 events apart: the few good bins between them are removed as well
        let mut c = run(Some((30_000, 33_000, 1.5)), 3);
        let d = run(Some((33_750, 36_750, 1.5)), 3);
        c[2][33_750..36_750].copy_from_slice(&d[2][33_750..36_750]);
        let r = clean(&c, &Options::default()).unwrap();
        assert!(r.consecutive_removed > 0 && (33_000..33_750).all(|i| !r.keep[i]), "the gap between the two shifts is removed: {}", r.bad_bins[110..156].iter().map(|&x| if x { 'B' } else { '.' }).collect::<String>());
        // the rule itself: good runs shorter than 5 between bad bins are filled; runs at either end are not
        let mut b: Vec<bool> = "G B GGG B GGGGG B GG".chars().filter(|c| *c != ' ').map(|c| c == 'B').collect();
        assert_eq!(fill_short_runs(&mut b, 5), 3);
        let s: String = b.iter().map(|&x| if x { 'B' } else { 'G' }).collect();
        assert_eq!(s, "GBBBBBGGGGGBGG");
        assert_eq!(fill_short_runs(&mut b, 1), 0);
    }
}
