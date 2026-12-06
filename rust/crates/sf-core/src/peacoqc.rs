//! Signal-stability cleaning in the manner of PeacoQC (Emmaneel et al., Cytometry A 2022;101(4):325-338), written
//! from the paper's description of the method (no code of the R package is used):
//!
//! 1. The events, in acquisition order, are cut into bins of `events_per_bin` that overlap by half.
//! 2. For every channel, the density of each bin (a Gaussian-smoothed histogram on the channel's common grid) gives
//!    its peaks: local maxima at least `peak_fraction` of that bin's highest density.
//! 3. The channel's reference peaks are the main peaks of the whole channel (as many as bins most often have); each
//!    bin's peak nearest a reference peak continues that peak's trajectory over the run.
//! 4. Each trajectory is lightly smoothed (running median of 3 bins), and a bin whose value lies more than `mad`
//!    scaled MADs from the trajectory's median is flagged (the paper's MAD step; its isolation-tree step is not done
//!    here).
//! 5. A stretch of fewer than `consecutive_bins` good bins between flagged bins is removed as well.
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
}

impl Default for Options {
    fn default() -> Self {
        Self { events_per_bin: None, min_cells: 150, max_bins: 500, mad: 6.0, consecutive_bins: 5, peak_fraction: 1.0 / 3.0 }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Cleaned {
    pub keep: Vec<bool>,
    pub events_per_bin: usize,
    /// Bin `k` starts at event `k * events_per_bin / 2`.
    pub bad_bins: Vec<bool>,
    /// Bins flagged by the MAD step, per channel (in the order given).
    pub flagged_per_channel: Vec<usize>,
    /// Bins removed only because they were a short good stretch between flagged bins.
    pub consecutive_removed: usize,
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

const GRID: usize = 256;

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
                out.push(0.5 * (i + j) as f64);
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
    for ch in channels {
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
        let mut mine = vec![false; n_bins];
        for (r, &rp) in refs.iter().enumerate() {
            // a bin's peak belongs to this reference when it is nearer to it than to the neighbouring references
            let left = if r > 0 { 0.5 * (refs[r - 1] + rp) } else { f64::NEG_INFINITY };
            let right = if r + 1 < refs.len() { 0.5 * (refs[r + 1] + rp) } else { f64::INFINITY };
            let traj: Vec<Option<f64>> = bin_peaks.iter().map(|p| p.iter().copied().filter(|&x| x > left && x <= right).min_by(|a, b| (a - rp).abs().total_cmp(&(b - rp).abs()))).collect();
            let present: Vec<f64> = traj.iter().flatten().copied().collect();
            if present.len() < 3 {
                continue;
            }
            // running median of 3 over the bins that have the peak
            let idx: Vec<usize> = (0..n_bins).filter(|&k| traj[k].is_some()).collect();
            let smooth: Vec<f64> = (0..idx.len())
                .map(|i| {
                    let w: Vec<f64> = idx[i.saturating_sub(1)..(i + 2).min(idx.len())].iter().map(|&k| traj[k].unwrap()).collect();
                    stats::median(&w)
                })
                .collect();
            let med = stats::median(&smooth);
            let mad = 1.4826 * stats::mad(&smooth);
            // a trajectory that never moves has MAD 0: one grid step is the resolution
            let lim = opt.mad * mad.max(0.5);
            for (i, &k) in idx.iter().enumerate() {
                if (smooth[i] - med).abs() > lim {
                    mine[k] = true;
                    flagged[k] = true;
                }
            }
        }
        per_channel.push(mine.iter().filter(|&&b| b).count());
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
    Ok(Cleaned { keep, events_per_bin: epb, bad_bins: bad, flagged_per_channel: per_channel, consecutive_removed })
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
        assert!(c.flagged_per_channel[2] > 10 && c.flagged_per_channel[0] < 3 && c.flagged_per_channel[1] < 3, "{:?}", c.flagged_per_channel);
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
