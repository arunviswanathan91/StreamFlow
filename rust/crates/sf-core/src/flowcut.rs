//! Acquisition QC in the manner of flowCut (Meskas et al., "flowCut: An R package for automated removal of outlier
//! events and flagging of files based on time versus fluorescence analysis", Cytometry A 103:71-81, 2023),
//! written from the paper and the package's documented arguments.
//!
//! Events in acquisition order are cut into segments of `segment` events (the last takes the remainder).
//! - File tests, per channel on the segment means, with `range = P98 - P2` of the channel's events:
//!   `(max - min of the segment means) / range` (its largest over channels against `max_of_means`, its mean
//!   against `mean_of_means`) and the largest jump between neighbouring segment means `/ range` against
//!   `max_contin`. A file that fails none of them is not cleaned (unless `always_clean`).
//! - Cleaning: (a) low density in time: a density of the Time values, and events where it is below
//!   `low_density` of its peak, are removed. (b) Each segment gets eight measures per channel (5th, 20th, 50th,
//!   80th, 95th percentile, mean, variance, skewness); each measure becomes `|z|` across the segments, and all of
//!   them over all channels are summed into one score per segment. (c) On the density of the scores, the first
//!   valley to the right of the main peak that is followed by a peak of at least 0.1 % of it and is no higher
//!   than `max_valley` of it is the cut; segments above it go, unless that is more than `max_perc_cut` of them,
//!   when the next valley to the right is tried; no valley, no cut. (d) A run of removed segments is extended
//!   while its neighbour's score is more than one SD above the mean score of the segments kept. (e) Whatever the
//!   tests said, a segment whose score is more than `remove_multi_sd` SDs above the mean of all is removed.
//! - After cleaning the tests are run again on the kept segments, with a check that Time never decreases; failing
//!   any flags the file.
//!
//! The paper and documentation leave open the density bandwidth (Silverman's rule here), how the next valley is
//! chosen under `max_perc_cut` (the next to the right here), the statistic of the run extension and of
//! `remove_multi_sd` (the summed score here) and the SD form (sample SD here). The uniform-time check
//! (`unif_time_check`): when the mean of Time lies more than that share of its range from the range's midpoint the
//! file is not cleaned.
//!
//! Checked against R flowCut 1.x run as a program on the same events (2026-12-08; 4 real files, 6 with one channel
//! shifted by 1.5 arcsinh units over a tenth of the run, 3 with a clog): the file tests agree to the third decimal,
//! the masks agree on 8 of 13 files (kappa 0.95-1.0) and differ where the valley chosen differs (the documentation
//! does not fix it). Neither version removes most of a one-channel shift over a tenth of the run: such a stretch
//! raises a measure's |z| to about 3 at most, and summed over 8 measures and every channel that is within the spread
//! of ordinary segments of real files. flowCut finds short, sharp disturbances, not long ones (flowAI's signal check
//! and PeacoQC do).

use crate::stats;

#[derive(Debug, Clone, Copy)]
pub struct Options {
    pub segment: usize,
    pub max_contin: f64,
    pub mean_of_means: f64,
    pub max_of_means: f64,
    pub max_valley: f64,
    pub max_perc_cut: f64,
    pub low_density: f64,
    pub remove_multi_sd: f64,
    pub unif_time_check: f64,
    pub always_clean: bool,
    /// StreamFLOW variant (not the paper's rule): each measure's z across the segments uses the median and
    /// 1.4826 MAD instead of the mean and SD. When a fault spans many segments it inflates the SD it is measured
    /// against, so its own |z| stays near 3 and the summed score never stands out; the robust scale is set by the
    /// segments that did not move. `false` gives the paper's z.
    pub robust: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            segment: 500,
            max_contin: 0.1,
            mean_of_means: 0.13,
            max_of_means: 0.15,
            max_valley: 0.1,
            max_perc_cut: 0.3,
            low_density: 0.1,
            remove_multi_sd: 7.0,
            unif_time_check: 0.22,
            always_clean: false,
            robust: true,
        }
    }
}

/// The three file tests on one set of segments.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tests {
    pub max_of_means: f64,
    pub mean_of_means: f64,
    pub max_contin: f64,
}

impl Tests {
    pub fn failed(&self, o: &Options) -> bool {
        self.max_of_means > o.max_of_means || self.mean_of_means > o.mean_of_means || self.max_contin > o.max_contin
    }
}

#[derive(Debug, Clone)]
pub struct Cleaned {
    pub keep: Vec<bool>,
    pub before: Tests,
    pub after: Tests,
    /// Cleaning ran (a test failed or `always_clean`).
    pub cleaned: bool,
    /// The file is flagged after cleaning: a test still fails or Time decreases.
    pub flagged: bool,
    pub time_decreases: bool,
    /// The uniform-time check failed, so the file was not cleaned.
    pub time_not_uniform: bool,
    pub removed_low_density: usize,
    pub removed_segments: usize,
    pub segments: usize,
    /// The score cut, when one was found.
    pub cut: Option<f64>,
    /// Per segment: the summed |z| score.
    pub scores: Vec<f64>,
}

impl Cleaned {
    pub fn removed_pct(&self) -> f64 {
        100.0 * self.keep.iter().filter(|k| !**k).count() as f64 / self.keep.len().max(1) as f64
    }
}

/// Segment `k` of `n_seg` over `n` events: `k * size .. (k + 1) * size`, the last to `n`.
fn seg_span(k: usize, n_seg: usize, size: usize, n: usize) -> (usize, usize) {
    (k * size, if k + 1 == n_seg { n } else { (k + 1) * size })
}

fn tests_on(channels: &[Vec<f64>], segs: &[(usize, usize)], keep: &[bool]) -> Tests {
    let mut t = Tests { max_of_means: 0.0, mean_of_means: 0.0, max_contin: 0.0 };
    let mut ranges = Vec::new();
    for ch in channels {
        let all: Vec<f64> = ch.iter().zip(keep).filter(|(_, k)| **k).map(|(v, _)| *v).collect();
        if all.len() < 2 {
            continue;
        }
        let range = stats::percentile(&all, 98.0) - stats::percentile(&all, 2.0);
        if !(range > 0.0) {
            continue;
        }
        let means: Vec<f64> = segs
            .iter()
            .filter_map(|&(a, b)| {
                let v: Vec<f64> = (a..b).filter(|&i| keep[i]).map(|i| ch[i]).collect();
                (!v.is_empty()).then(|| stats::mean(&v))
            })
            .collect();
        if means.len() < 2 {
            continue;
        }
        let (lo, hi) = means.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |a, &m| (a.0.min(m), a.1.max(m)));
        let pr = (hi - lo) / range;
        ranges.push(pr);
        t.max_of_means = t.max_of_means.max(pr);
        t.max_contin = t.max_contin.max(means.windows(2).map(|w| (w[1] - w[0]).abs() / range).fold(0.0, f64::max));
    }
    if !ranges.is_empty() {
        t.mean_of_means = stats::mean(&ranges);
    }
    t
}

/// A Gaussian kernel density on `grid` points over the values' range (padded by 3 bandwidths), Silverman's rule.
fn kde(v: &[f64], grid: usize) -> (Vec<f64>, Vec<f64>) {
    let sd = stats::sd(v);
    let iqr = stats::percentile(v, 75.0) - stats::percentile(v, 25.0);
    let spread = if iqr > 0.0 { sd.min(iqr / 1.34) } else { sd };
    let h = (0.9 * spread * (v.len() as f64).powf(-0.2)).max(1e-9);
    let (lo, hi) = v.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |a, &x| (a.0.min(x), a.1.max(x)));
    let (lo, hi) = (lo - 3.0 * h, hi + 3.0 * h);
    let xs: Vec<f64> = (0..grid).map(|i| lo + (hi - lo) * i as f64 / (grid - 1) as f64).collect();
    // the values binned onto the grid first (linear binning), then each grid point sums the kernel over the bins
    let step = (hi - lo) / (grid - 1) as f64;
    let mut w = vec![0.0; grid];
    for &y in v {
        let p = ((y - lo) / step).clamp(0.0, (grid - 1) as f64);
        let i = (p.floor() as usize).min(grid - 2);
        let f = p - i as f64;
        w[i] += 1.0 - f;
        w[i + 1] += f;
    }
    let reach = ((4.0 * h / step).ceil() as usize).min(grid);
    let ds = (0..grid)
        .map(|g| {
            let (a, b) = (g.saturating_sub(reach), (g + reach + 1).min(grid));
            (a..b).map(|j| w[j] * (-0.5 * ((xs[g] - xs[j]) / h).powi(2)).exp()).sum::<f64>()
        })
        .collect();
    (xs, ds)
}

/// The score cut: the first qualifying valley right of the main peak whose removal stays within `max_perc_cut`.
fn score_cut(scores: &[f64], o: &Options) -> Option<f64> {
    if scores.len() < 4 || !(stats::sd(scores) > 0.0) {
        return None;
    }
    let (xs, d) = kde(scores, 512);
    let top = d.iter().cloned().fold(0.0, f64::max);
    let main = d.iter().position(|&x| x == top)?;
    let mut i = main + 1;
    while i + 1 < d.len() {
        if d[i] <= d[i - 1] && d[i] < d[i + 1] {
            // a valley: it counts when low enough and a real peak follows
            let next_peak = d[i..].iter().cloned().fold(0.0, f64::max);
            if d[i] <= o.max_valley * top && next_peak >= 0.001 * top {
                let above = scores.iter().filter(|&&s| s > xs[i]).count() as f64 / scores.len() as f64;
                if above <= o.max_perc_cut {
                    return Some(xs[i]);
                }
            }
        }
        i += 1;
    }
    None
}

fn skew(v: &[f64]) -> f64 {
    let m = stats::mean(v);
    let n = v.len() as f64;
    let m2 = v.iter().map(|x| (x - m).powi(2)).sum::<f64>() / n;
    let m3 = v.iter().map(|x| (x - m).powi(3)).sum::<f64>() / n;
    if m2 > 0.0 { m3 / m2.powf(1.5) } else { 0.0 }
}

/// flowCut on `channels` (fluorescence, already transformed, acquisition order) with `time` (same order).
pub fn clean(channels: &[Vec<f64>], time: &[f64], o: &Options) -> Result<Cleaned, String> {
    let n = time.len();
    if channels.is_empty() || channels.iter().any(|c| c.len() != n) {
        return Err("give at least one channel, each as long as Time".into());
    }
    if o.segment < 3 {
        return Err("a segment needs at least 3 events".into());
    }
    if channels.iter().flatten().chain(time).any(|v| !v.is_finite()) {
        return Err("a value is not a finite number".into());
    }
    let n_seg = n / o.segment;
    if n_seg < 3 {
        return Err(format!("{n} events make fewer than 3 segments of {}", o.segment));
    }
    let segs: Vec<(usize, usize)> = (0..n_seg).map(|k| seg_span(k, n_seg, o.segment, n)).collect();
    let all = vec![true; n];
    let before = tests_on(channels, &segs, &all);
    let time_decreases = time.windows(2).any(|w| w[1] < w[0]);
    let (tlo, thi) = time.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |a, &t| (a.0.min(t), a.1.max(t)));
    let time_not_uniform = thi > tlo && (stats::mean(time) - 0.5 * (tlo + thi)).abs() / (thi - tlo) > o.unif_time_check;
    let mut keep = all.clone();
    let mut res = Cleaned { keep: vec![], before, after: before, cleaned: false, flagged: false, time_decreases, time_not_uniform, removed_low_density: 0, removed_segments: 0, segments: n_seg, cut: None, scores: vec![] };

    // per-segment score: sum over channels and measures of |z| across segments
    let mut score = vec![0.0; n_seg];
    for ch in channels {
        let meas: Vec<[f64; 8]> = segs
            .iter()
            .map(|&(a, b)| {
                let v = &ch[a..b];
                let p = |q| stats::percentile(v, q);
                let m = stats::mean(v);
                let var = v.iter().map(|x| (x - m).powi(2)).sum::<f64>() / (v.len() as f64 - 1.0);
                [p(5.0), p(20.0), p(50.0), p(80.0), p(95.0), m, var, skew(v)]
            })
            .collect();
        for j in 0..8 {
            let col: Vec<f64> = meas.iter().map(|m| m[j]).collect();
            let (mu, sd) = if o.robust { (stats::median(&col), 1.4826 * stats::mad(&col)) } else { (stats::mean(&col), stats::sd(&col)) };
            if sd > 0.0 {
                for (s, x) in score.iter_mut().zip(&col) {
                    *s += (x - mu).abs() / sd;
                }
            }
        }
    }
    let mut seg_out = vec![false; n_seg];
    let (smu, ssd) = (stats::mean(&score), stats::sd(&score));
    if !time_not_uniform && (before.failed(o) || o.always_clean) {
        res.cleaned = true;
        // (a) low density in time
        if thi > tlo {
            let (xs, d) = kde(time, 512);
            let top = d.iter().cloned().fold(0.0, f64::max);
            let step = xs[1] - xs[0];
            for (i, t) in time.iter().enumerate() {
                let g = (((t - xs[0]) / step).round() as usize).min(d.len() - 1);
                if d[g] < o.low_density * top {
                    keep[i] = false;
                    res.removed_low_density += 1;
                }
            }
        }
        // (c) the score cut
        res.cut = score_cut(&score, o);
        if let Some(c) = res.cut {
            for (k, s) in score.iter().enumerate() {
                if *s > c {
                    seg_out[k] = true;
                }
            }
        }
        // (d) runs of removed segments grow while their neighbour is more than 1 SD above the kept segments' mean
        let kept: Vec<f64> = score.iter().zip(&seg_out).filter(|(_, o)| !**o).map(|(s, _)| *s).collect();
        if kept.len() >= 2 {
            let lim = stats::mean(&kept) + stats::sd(&kept);
            let mut changed = true;
            while changed {
                changed = false;
                for k in 0..n_seg {
                    let run_end = seg_out[k] && seg_out.get(k.wrapping_sub(1)).copied().unwrap_or(false) || seg_out[k] && seg_out.get(k + 1).copied().unwrap_or(false);
                    if !run_end {
                        continue;
                    }
                    for nb in [k.wrapping_sub(1), k + 1] {
                        if nb < n_seg && !seg_out[nb] && score[nb] > lim {
                            seg_out[nb] = true;
                            changed = true;
                        }
                    }
                }
            }
        }
    }
    // (e) extreme segments always
    if ssd > 0.0 {
        for (k, s) in score.iter().enumerate() {
            if *s > smu + o.remove_multi_sd * ssd {
                seg_out[k] = true;
            }
        }
    }
    for (k, &(a, b)) in segs.iter().enumerate() {
        if seg_out[k] {
            keep[a..b].iter_mut().for_each(|x| *x = false);
        }
    }
    res.removed_segments = seg_out.iter().filter(|x| **x).count();
    res.after = tests_on(channels, &segs, &keep);
    res.flagged = res.after.failed(o) || time_decreases;
    res.keep = keep;
    res.scores = score;
    Ok(res)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    fn normal(r: &mut Rng) -> f64 {
        let (u, v) = (r.next_f64().max(1e-300), r.next_f64());
        (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
    }

    fn run(shift: Option<(usize, usize, f64)>, seed: u64) -> (Vec<Vec<f64>>, Vec<f64>) {
        let mut r = Rng::new(seed);
        let n = 100_000;
        let ch = (0..3)
            .map(|c| (0..n).map(|i| 2.0 + c as f64 + shift.filter(|s| c == 1 && (s.0..s.1).contains(&i)).map_or(0.0, |s| s.2) + 0.4 * normal(&mut r)).collect())
            .collect();
        (ch, (0..n).map(|i| i as f64 / 1000.0).collect())
    }

    #[test]
    fn a_stable_file_passes_untouched() {
        let (ch, t) = run(None, 1);
        let c = clean(&ch, &t, &Options::default()).unwrap();
        assert!(!c.cleaned && !c.flagged, "{:?}", c.before);
        assert_eq!(c.removed_pct(), 0.0);
    }

    #[test]
    fn a_shifted_stretch_is_cut_and_the_file_passes_after() {
        let (ch, t) = run(Some((40_000, 46_000, 1.5)), 2);
        let c = clean(&ch, &t, &Options::default()).unwrap();
        assert!(c.cleaned && c.before.failed(&Options::default()), "{:?}", c.before);
        let caught = (40_000..46_000).filter(|&i| !c.keep[i]).count();
        let wrong = (0..100_000).filter(|&i| !(39_500..46_500).contains(&i) && !c.keep[i]).count();
        assert!(caught >= 5_900, "{caught} of 6,000 shifted events removed");
        assert!(wrong <= 2_000, "{wrong} events removed elsewhere");
        assert!(!c.flagged, "{:?}", c.after);
    }

    #[test]
    fn bad_input_is_refused() {
        assert!(clean(&[vec![1.0; 10]], &[0.0; 9], &Options::default()).is_err());
        assert!(clean(&[vec![1.0; 100]], &[0.0; 100], &Options::default()).is_err(), "fewer than 3 segments");
    }

    #[test]
    fn robust_scores_find_a_long_one_channel_shift_and_leave_a_stable_run() {
        // channel 1 up 1.0 over 10 % of the run; the median and MAD across segments are set by the segments that did
        // not move (on the six-channel graded benchmark the paper's mean and SD missed most such shifts)
        let (ch, t) = run(Some((45_000, 55_000, 1.0)), 9);
        let robust = clean(&ch, &t, &Options::default()).unwrap();
        let caught = |c: &Cleaned| (45_000..55_000).filter(|&i| !c.keep[i]).count() as f64 / 10_000.0;
        let lost = |c: &Cleaned| (0..100_000).filter(|i| !(45_000..55_000).contains(i) && !c.keep[*i]).count() as f64 / 90_000.0;
        assert!(caught(&robust) > 0.9 && lost(&robust) < 0.05, "robust: caught {:.2}, lost {:.3}", caught(&robust), lost(&robust));
        let (ch, t) = run(None, 9);
        assert!(clean(&ch, &t, &Options::default()).unwrap().keep.iter().all(|k| *k), "a stable run stays whole");
    }
}
