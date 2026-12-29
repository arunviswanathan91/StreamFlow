//! StreamFLOW QC: acquisition quality over time, judged on what the run's populations do and on the physics of what
//! goes wrong in a cytometer, not only on channel levels.
//!
//! Written for StreamFLOW from the 2026-12-08 research and maths check (`Documents\streamflow sub\
//! qc-synthetic-2026-12-08\RESEARCH.md`), reworked on 2026-12-09 (v3; experiment log in `qc-injected-2026-12-08\
//! NIGHT-2026-12-09.md`) and again the same day from a survey of cytometer physics and changepoint maths (v4;
//! `qc-injected-2026-12-08\RESEARCH-v4-physics-maths.md`, log `V4-LOG-2026-12-09.md`); it is StreamFLOW's own
//! method, not a port of a published one.
//!
//! **What goes wrong, and what each fault does to the data.** The fluidics (a clog, a bubble, a burst of debris, two
//! cells read as one at a high rate) change the event rate and what reaches the laser: the rate, the population
//! shares and how steadily each event sits on its population. A detector's gain or a laser's power multiplies every
//! signal in a channel by one factor: on the arcsinh scale it moves bright populations by the log of the factor and
//! barely moves the negative ones, but on the linear scale it stretches every population's spread by exactly that
//! factor. A fault is short (a clog) or lasting (a voltage changed for the rest of the run, a start that had not
//! settled); a slow drift (a laser fading, cells settling) is the run's own and is reported, never removed.
//!
//! 1. **Bins of equal event count** (`n / 200`, 150 to 2,000 events), so every bin has the same sampling noise and the
//!    event rate is read from how long a bin took: a clog makes a bin long, a burst makes it short.
//! 2. **Features per bin, each with its sampling error known:**
//!    - the event rate (log, error 1/√count);
//!    - each channel's level as the shift within populations (seeded k-means, re-centred in every bin by two Lloyd
//!      steps, each drawing the bin's centre towards the run's by 50 events' worth), weighted by precision over the populations stained in it, so that a bin holding more large cells does
//!      not read as a brighter channel (the bulk 5 % trimmed mean where that cannot be measured);
//!    - each population's share (arcsine square root, error 1/(2√n));
//!    - each fluorescence channel's negative spread: the log robust SD of its unstained populations' values together;
//!    - stream stability: each event's common deviation from its population, f = Σ a_c r_c with loadings
//!      tanh(median) (a factor e^λ moves a channel by λ tanh(y) on the arcsinh scale) and weights a ∝ L/s² with a'L
//!      = 1, standardised within its population, clipped at 5 SD; per bin 0.5 ln(mean u²), error √(0.5/m). An
//!      unsteady stream (warming up, a partial clog) widens it in every channel at once;
//!    - each fluorescence channel's gain: the log robust SD of its values on the linear scale within strata fixed in
//!      scatter (tertiles of the first two scatter channels; a fluorescence gain moves no event in scatter), each
//!      stratum centred on its own median over the run, pooled by events. Used only to judge lasting states (7.);
//!    - each laser's power (v4): below saturation a laser multiplies every signal it excites by one factor, so a dip
//!      is the same log shift in all of its channels at once, each often under what it shows alone. The
//!      likelihood-ratio test for a change along a known direction is the precision-weighted projection onto it, about
//!      √k more power over k channels: per bin λ̂ = Σ w (m − ref) / tanh(ref) / Σ w over the laser's fluorescence
//!      channels and their stained populations, w = n tanh² / s². The laser of each channel comes from its dye or
//!      detector name (`Channel::laser`; dyes excited by two lasers are left out). Scatter is not pooled: a scatter
//!      level moves for many reasons besides laser power (the core's position, cell size), and pooling it removed the
//!      tails of real runs. Removed at a change of 10 % (laser noise is about 0.5 % rms); only for short faults.
//!
//!    No per-population levels: no instrument fault moves one population alone, and their single-bin jumps (cluster
//!    boundaries, small populations) were the largest source of decisions that flipped between a run and the same
//!    run with a fault added.
//! 3. **A drifting baseline per feature:** a robust local-linear smoother (LOWESS) over 40 % of the run's time, each
//!    bin weighted by how long it lasted, outlying bins down-weighted, estimated again without the stretches removed.
//! 4. **Standardised residuals:** (value − baseline) / error, scaled down by the robust noise of their first
//!    differences and again for tails heavier than a Gaussian's (not the event rate: its excursions are the faults);
//!    a stretch's sum uses the long-run variance of AR(1) noise with a robust lag-1 correlation
//!    ρ = 1 − (difference SD / MAD SD)², so a slow wander does not add up to a fault.
//! 5. **Short faults: stretches that differ from the baseline**, found exactly by optimal partitioning. A stretch's
//!    evidence is the larger of a sparse sum (each feature's χ² over 2 ln p) and a dense sum (over the
//!    Laurent–Massart bound), against an allowance for every stretch that could be tried (2 ln nb + 3); it is removed
//!    only when the features that may remove events justify it on their own and its cause is large enough to matter:
//!    rate ≥ 25 %, a level or a spread ≥ 0.15, a share ≥ 30 % and ≥ 1 point, the event spread widening ≥ 0.10.
//!    Rate-only stretches lasting over a tenth of the run's time with a change under ln 2 are reported, not removed.
//! 6. **Edges in time (v4):** a clog or a burst is a stretch of time, and a bin holds the events either side of it.
//!    Where a removed stretch's rate is unlike the baseline's, the events that fit one constant rate best against it
//!    (Poisson profile likelihood; Hinkley 1970) are the fault, and each side outside them is given back when its own
//!    count agrees with the baseline rate (2.5 Poisson SDs).
//! 7. **Lasting states:** jumps found one at a time (allowance ln nb + 3) by fitting y = a + b t + c t² + δ [after]
//!    to the bins either side (a quarter of the run, bounded by the jumps found), weighted by 1/(error · noise
//!    scale)², so that a drift, even a bending one, is not read as a jump (after jump-preserving regression, Gijbels,
//!    Lambert & Qiu 2007). The state holding the most events is kept; walking outwards, a state of ≥ 5 % of the
//!    events is removed when a feature that may remove (not the rate or the shares) differs from the last kept one at
//!    their facing ends, significantly (χ² over 2 ln p + 2 · allowance) and by enough to matter, or when one
//!    detector's features (its level, negative spread and gain, which a gain change moves together and the same way)
//!    do so together (v4; χ² of their sum over the Laurent–Massart bound, allowance + ln channels); across a removed
//!    state, only in the channels that removed it (a lasting fault keeps its channels). Only states joined to an end
//!    of the run are removed: a state with kept states on both sides came back, and is a short fault's to judge. The
//!    first state of the run, if it holds at most a tenth of the events, is removed when its stream stability differs
//!    significantly whatever the size, or any other feature by enough to matter (the sample line flushing, carryover,
//!    an unsteady start). A state goes only if it came suddenly: DeCAFS (Romano et al. 2022; `crate::decafs`), which
//!    lets a level wander from bin to bin and looks for the jumps on top of that, must find a change of the same
//!    detector at the same place too. Without one the channel swung or drifted there: the state is kept, reported as
//!    a gradual change, and is what the next state is compared with. Short faults
//!    are then searched again from the fluidic stretches and these states only, so the baseline no longer bends
//!    towards a step. Laser dips are set aside before this stage with the fluidic stretches: left inside a state,
//!    a dip reads as a step of the channels it dims.
//!
//! What it reports besides the removed stretches: each removed stretch's cause; drift (baseline range over the run)
//! per channel and of the rate; a population whose share changes slowly (cells settling); and the harm of the
//! cleaning (the largest change, in percentage points, of any population's share between all events and the kept
//! ones). `kinetic` is for runs where fluorescence is meant to change over time: then only the rate, scatter and the
//! stream's stability in scatter can remove events.
//!
//! **How it was tuned (2026-12-09).** Development sets only: the synthetic development set, 24 Aurora calibration runs
//! (`calib.txt`) and 20 Aria III / LSRFortessa runs (`calib2.txt`) for how much a clean run loses, and an injected
//! development set built on 13 of those runs (`hosts-dev.txt`, 250 variants). On it the method went from 169 files
//! handled (v2) to 229; the Aurora runs lose 1.7 % on average (v2 6.2 %), the Aria/Fortessa runs 3.1 % (v2 6.9 %).
//! The held-out sets (the original injected set of 240, a new injected set of 320 on 16 stained Aria/Fortessa runs,
//! the synthetic test set) were scored at milestones only and nothing was changed for their scores; see RESULTS.md.
//!
//! v4 (2026-12-09, same development sets): injected development set 231 of 250 (v3 229); the Aurora runs lose 1.9 %,
//! the Aria/Fortessa runs 3.1 %. Tried and rejected, with their scores in the log: scatter in the laser groups, a
//! multiscale stretch allowance (SMUCE / Walther–Perry), 12 populations, size rules for the first state, a model-free
//! size check for steps, an all-lasers stream-position factor, quasi-likelihood scaling of the step fit.
//!
//! **v5 (2026-12-09, `qc-injected-2026-12-08\V5-LOG-2026-12-09.md`).** Judged first on real runs, not only on the
//! generator's faults: each of 40 real runs split into its odd and even events, whose removals should agree (a real
//! fault is in both halves, noise in one). v4 removed 2.1 % of run time in one half only; v5 1.5 %. The changes, each
//! with a physical or statistical reason:
//! - values pinned at a channel's extreme (saturation, a clamped floor) are bounds, not measurements, and take no
//!   part in levels or spreads (they made 30-50 % false removals on clean Aria runs);
//! - each bin's population centres are shrunk towards the run's (above);
//! - at the start of a run only the stream's stability is removed whatever its size;
//! - a lasting state is removed for one fluorescence detector only through its gain: level, negative spread and gain
//!   feature tested together by projection on the gain direction, the size read from the gain feature.
//! Development sets: synthetic 102 of 118 (v4 101), injected 225 of 250 (v4 231: five generator warm-ups and three
//! ×1.25 steps on unmixed Aurora channels lost), Aria/LSR II injected 246 of 320 (v4 225), clean Aurora runs lose
//! 1.5 % (1.9 %), Aria/Fortessa 2.8 % (3.1 %). Held out, scored once: original injected 225 of 240 (v4 220), new
//! injected 262 of 320 (v4 266, all in warm-up 12 -> 3 files), synthetic test 99 (v4 100).
//!
//! Known limits: a laser dip in a laser whose dyes stain nothing in the tube changes no signal and cannot be seen;
//! carryover from a tube of the same sample with one stain fewer (an FMO) is the same cells and is not caught; a gain
//! step whose state is a few percent of the run before the run's own end-of-run fault is too short to judge; warming
//! up is seen through the stream's stability and the small dimming it brings (84 %).

use crate::rng::Rng;
use crate::stats;

/// Fewest events of a population in a bin to measure its level there.
const MIN_POP_EVENTS: usize = 20;
/// In the cause of a state that differs from the rest of the run but came without a jump: reported, never removed.
pub const GRADUAL: &str = "gradual change";

#[derive(Debug, Clone)]
pub struct Options {
    /// Aim for this many bins (the bin size is then clamped to `min_per_bin..=max_per_bin`).
    pub bins: usize,
    pub min_per_bin: usize,
    pub max_per_bin: usize,
    /// Populations found by k-means.
    pub populations: usize,
    /// The baseline's smoothing span (LOWESS), as a share of the run's time.
    pub baseline_span: f64,
    /// Smallest change removed: rate (log), level (arcsinh units), share (log ratio).
    pub rate_effect: f64,
    pub level_effect: f64,
    pub share_effect: f64,
    /// A share change must also be this large in absolute terms (fraction of events).
    pub share_min_abs: f64,
    /// Fluorescence is meant to change over the run: only the rate and scatter remove events.
    pub kinetic: bool,
    /// Lasting steps: the run split at jumps, the state holding the most events kept, the others removed.
    pub steps: bool,
    /// A lasting step is removed only where DeCAFS finds a sudden change of the same detector too.
    pub sudden: bool,
    /// Stream stability: the spread of each event's common deviation from its population, as a feature.
    pub stability: bool,
    /// Channel levels as the shift within populations (composition-adjusted), not the bulk mean.
    pub pooled_levels: bool,
    /// Smallest widening of the event spread removed (log SD ratio).
    pub stability_effect: f64,
    /// Smallest change of a laser's power removed (log factor shared by every channel it excites).
    pub laser_effect: f64,
    pub seed: u64,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            bins: 200,
            min_per_bin: 150,
            max_per_bin: 2000,
            populations: 8,
            baseline_span: 0.4,
            rate_effect: 1.25f64.ln(),
            level_effect: 0.15,
            share_effect: 1.3f64.ln(),
            share_min_abs: 0.01,
            kinetic: false,
            steps: true,
            sudden: true,
            stability: true,
            pooled_levels: true,
            stability_effect: 0.10,
            laser_effect: 0.10,
            seed: 1,
        }
    }
}

/// One channel, already on the arcsinh(x / 150) scale.
pub struct Channel<'a> {
    pub name: &'a str,
    pub values: &'a [f64],
    pub scatter: bool,
    /// The laser line (nm) that excites the channel's dye (or gives its scatter), when it is one laser and known.
    pub laser: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Rate,
    Level { scatter: bool },
    Share(usize),
    /// Log SD of the events' common deviation from their population (stream stability).
    Stability,
    /// Log robust SD of a fluorescence channel's dimmest population: near zero the arcsinh scale is linear, so a gain
    /// change hardly moves that population's centre but stretches its spread by the gain itself.
    NegSpread,
    /// Log robust SD of a channel's values back on the linear scale, all events: a detector's gain (or its laser's
    /// power) multiplies every signal in the channel by one factor, and so this spread by exactly that factor,
    /// whatever the channel holds; a change of composition moves it too, but only as far as the mixture changes.
    Gain { scatter: bool },
    /// A laser's power: the log factor shared by every channel the laser excites, pooled over the channels and their
    /// stained populations (a factor e^λ moves an arcsinh value y by λ tanh y).
    Laser,
}

struct Feature {
    name: String,
    /// A level measured within the populations (pooled over the stained ones), which a change of composition
    /// hardly moves; false for every other feature, and for a level that fell back to the bulk median
    within: bool,
    kind: Kind,
    x: Vec<f64>,
    se: Vec<f64>,
    /// The channel the feature measures (its level, negative spread or gain), for the per-detector test.
    chan: Option<usize>,
}

/// A stretch of the run that differs from its baseline.
#[derive(Debug, Clone)]
pub struct Stretch {
    pub first_bin: usize,
    pub end_bin: usize,
    pub events: usize,
    /// Removed (a change large enough to matter) or only reported.
    pub removed: bool,
    /// The feature with the strongest evidence among those large enough (or overall, when none is).
    pub cause: String,
    /// Its change from the baseline, in its own units (log rate, arcsinh units, log share ratio).
    pub change: f64,
    /// The stretch's evidence (excess over its threshold).
    pub evidence: f64,
}

/// A slow change over the run: the baseline's start, end and range.
#[derive(Debug, Clone)]
pub struct Trend {
    pub what: String,
    pub start: f64,
    pub end: f64,
    pub range: f64,
}

#[derive(Debug, Clone)]
pub struct QcResult {
    pub keep: Vec<bool>,
    pub events_per_bin: usize,
    pub n_bins: usize,
    pub rate_checked: bool,
    pub features: usize,
    pub stretches: Vec<Stretch>,
    /// Channels (arcsinh units) and the rate (log) whose baseline moves by more than 0.1 over the run.
    pub drift: Vec<Trend>,
    /// Populations whose share moves slowly by ≥ 30 % and ≥ 1 point over the run (as fractions).
    pub sample_change: Vec<Trend>,
    /// Population shares (all events, kept events), and the largest absolute difference.
    pub shares: Vec<(f64, f64)>,
    pub harm: f64,
}

fn trimmed_mean(v: &mut [f64], trim: f64) -> f64 {
    v.sort_unstable_by(|a, b| a.total_cmp(b));
    let k = ((v.len() as f64) * trim) as usize;
    let s = &v[k..v.len() - k];
    s.iter().sum::<f64>() / s.len().max(1) as f64
}

fn nearest(row: &[f64], centres: &[f64], d: usize, k: usize) -> usize {
    let mut best = (f64::INFINITY, 0);
    for j in 0..k {
        let c = &centres[j * d..(j + 1) * d];
        let s: f64 = row.iter().zip(c).map(|(a, b)| (a - b) * (a - b)).sum();
        if s < best.0 {
            best = (s, j);
        }
    }
    best.1
}

/// The baseline: a robust local-linear smoother (LOWESS) over the bins whose centres lie within `span` (a share of
/// the run's time) around each bin, the window shifted, not shrunk, at the ends. Weights: tricube in time, times each
/// bin's duration (a burst at 4x the rate would otherwise outvote the run around it), times Tukey's bisquare of the
/// bin's residual in two re-weighting passes, so a step or a burst is an outlier the line ignores. A line, not a
/// median: a drift is followed to the ends of the run, where a median of the first 40 % sits at the drift's
/// middle and turned every drifting run's start into a step. NaN values are skipped.
fn baseline(x: &[f64], centre: &[f64], weight: &[f64], span: f64) -> Vec<f64> {
    let n = x.len();
    let (t0, t1) = (centre[0], centre[n - 1]);
    let half = 0.5 * span * (t1 - t0);
    let windows: Vec<(usize, usize)> = (0..n)
        .map(|k| {
            let (lo, hi) = ((centre[k] - half).max(t0).min(t1 - 2.0 * half), (centre[k] + half).min(t1).max(t0 + 2.0 * half));
            (centre.partition_point(|c| *c < lo), centre.partition_point(|c| *c <= hi))
        })
        .collect();
    let mut robust = vec![1.0; n];
    let mut fit = vec![f64::NAN; n];
    for pass in 0..3 {
        for k in 0..n {
            let (a, b) = windows[k];
            let far = (a..b).map(|j| (centre[j] - centre[k]).abs()).fold(0.0, f64::max).max(1e-12) * 1.0001;
            let (mut sw, mut sx, mut sy, mut sxx, mut sxy) = (0.0, 0.0, 0.0, 0.0, 0.0);
            for j in a..b {
                if !x[j].is_finite() {
                    continue;
                }
                let u = (centre[j] - centre[k]) / far;
                let w = (1.0 - u.abs().powi(3)).powi(3) * weight[j] * robust[j];
                let dx = centre[j] - centre[k];
                sw += w;
                sx += w * dx;
                sy += w * x[j];
                sxx += w * dx * dx;
                sxy += w * dx * x[j];
            }
            fit[k] = if sw <= 0.0 {
                f64::NAN
            } else {
                let det = sw * sxx - sx * sx;
                // the line's value at the bin itself; a flat window (or a single point) falls back to the weighted mean
                if det > 1e-12 * sw * sw.max(1.0) * (half * half).max(1e-12) { (sxx * sy - sx * sxy) / det } else { sy / sw }
            };
        }
        if pass == 2 {
            break;
        }
        let res: Vec<f64> = (0..n).filter(|&j| x[j].is_finite() && fit[j].is_finite()).map(|j| (x[j] - fit[j]).abs()).collect();
        if res.is_empty() {
            break;
        }
        let s = 6.0 * stats::median(&res).max(1e-12);
        for j in 0..n {
            robust[j] = if x[j].is_finite() && fit[j].is_finite() {
                let u = (x[j] - fit[j]) / s;
                if u.abs() < 1.0 { (1.0 - u * u).powi(2) } else { 0.0 }
            } else {
                1.0
            };
        }
    }
    fit
}

pub fn clean(time: Option<&[f64]>, channels: &[Channel], opt: &Options) -> Result<QcResult, String> {
    let n = channels.first().map_or(0, |c| c.values.len());
    if channels.is_empty() || channels.iter().any(|c| c.values.len() != n) {
        return Err("StreamFLOW QC needs channels of equal length".into());
    }
    let per = (n / opt.bins.max(1)).clamp(opt.min_per_bin, opt.max_per_bin);
    let nb = n / per;
    if nb < 20 {
        return Err(format!("{n} events make only {nb} bins of {per}; StreamFLOW QC needs at least 20"));
    }
    let start: Vec<usize> = (0..=nb).map(|k| k * n / nb).collect();
    let d = channels.len();
    let mut feats: Vec<Feature> = Vec::new();
    // censored values: a detector's ceiling (saturation: 262143 on an 18-bit ADC) or a floor the data were clamped to
    // is a bound, not a measurement. Many events pinned at one value form their own population whose spread is zero,
    // so its weight n / s^2 swamps every other population of the channel and one bin in which a few unpinned events
    // join it reads as a huge level shift. Values pinned at a channel's extreme (at least a thousandth of the events,
    // at least 10, on the very same value) take no part in a channel's levels or spreads
    let cens: Vec<(f64, f64)> = channels
        .iter()
        .map(|c| {
            let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
            for &v in c.values.iter().filter(|v| v.is_finite()) {
                lo = lo.min(v);
                hi = hi.max(v);
            }
            let need = (n / 1000).max(10);
            let nlo = c.values.iter().filter(|&&v| v == lo).count();
            let nhi = c.values.iter().filter(|&&v| v == hi).count();
            (if nlo >= need { lo } else { f64::NEG_INFINITY }, if nhi >= need && hi > lo { hi } else { f64::INFINITY })
        })
        .collect();
    let ok = |c: usize, v: f64| v.is_finite() && v > cens[c].0 && v < cens[c].1;
    // (a population or a channel whose values are almost all one number has no spread to scale by; a floor of 0.01
    // arcsinh units keeps its weight finite)
    let s_floor = 0.01;

    // 1. the event rate, from how long each bin took
    let time = time.filter(|t| t.len() == n && t.windows(2).all(|w| w[1] >= w[0]) && t[n - 1] > t[0]);
    if let Some(t) = time {
        let tick = t.windows(2).map(|w| w[1] - w[0]).filter(|g| *g > 0.0).fold(f64::INFINITY, f64::min);
        let mut x = Vec::with_capacity(nb);
        let mut se = Vec::with_capacity(nb);
        for k in 0..nb {
            let (s, e) = (start[k], start[k + 1]);
            let (dt, cnt) = if k + 1 < nb { (t[e] - t[s], e - s) } else { (t[n - 1] - t[s], e - s - 1) };
            x.push((cnt.max(1) as f64 / dt.max(tick)).ln());
            se.push(1.0 / (cnt.max(1) as f64).sqrt());
        }
        feats.push(Feature { within: false, name: "event rate".into(), kind: Kind::Rate, x, se, chan: None });
    }

    // each bin's duration and centre in time (for the baseline); bin positions when the rate cannot be read
    let (weight, centre): (Vec<f64>, Vec<f64>) = match time {
        Some(t) => {
            let w: Vec<f64> = (0..nb).map(|k| (if k + 1 < nb { t[start[k + 1]] } else { t[n - 1] } - t[start[k]]).max(0.0)).collect();
            let c = (0..nb).map(|k| 0.5 * (t[start[k]] + if k + 1 < nb { t[start[k + 1]] } else { t[n - 1] })).collect();
            let floor = w.iter().copied().filter(|v| *v > 0.0).fold(f64::INFINITY, f64::min);
            (w.iter().map(|v| v.max(if floor.is_finite() { floor } else { 1.0 })).collect(), c)
        }
        None => (vec![1.0; nb], (0..nb).map(|k| k as f64).collect()),
    };

    // 2. bulk channel levels (5 % trimmed mean); error from the typical within-bin spread. Used for a channel where
    // no population is stained enough to measure the shift within populations (step 3)
    let bulk: Vec<(Vec<f64>, Vec<f64>)> = channels
        .iter()
        .enumerate()
        .map(|(ci, c)| {
            let mut x = Vec::with_capacity(nb);
            let mut sd = Vec::with_capacity(nb);
            for k in 0..nb {
                let mut v: Vec<f64> = c.values[start[k]..start[k + 1]].iter().copied().filter(|&v| ok(ci, v)).collect();
                if v.len() < 3 {
                    x.push(f64::NAN);
                    continue;
                }
                sd.push(1.4826 * stats::mad(&v));
                x.push(trimmed_mean(&mut v, 0.05));
            }
            let s = stats::median(&sd).max(s_floor);
            (x, (0..nb).map(|k| s / ((start[k + 1] - start[k]) as f64).sqrt()).collect())
        })
        .collect();

    // 3. populations: k-means on a seeded subsample of the robustly standardised channels
    let loc: Vec<f64> = channels.iter().map(|c| stats::median(c.values)).collect();
    let scl: Vec<f64> = channels.iter().map(|c| (1.4826 * stats::mad(c.values)).max(s_floor)).collect();
    let row = |i: usize, out: &mut [f64]| {
        for (j, c) in channels.iter().enumerate() {
            let z = (c.values[i] - loc[j]) / scl[j];
            out[j] = if z.is_finite() { z } else { 0.0 }; // a missing value counts as typical
        }
    };
    let mut rng = Rng::new(opt.seed);
    let sub = rng.choose_sorted(n, 20_000);
    let mut sx = vec![0.0; sub.len() * d];
    for (r, &i) in sub.iter().enumerate() {
        row(i, &mut sx[r * d..(r + 1) * d]);
    }
    let k = opt.populations.min(sub.len()).max(1);
    let km = crate::kmeans::kmeans(&sx, sub.len(), d, k, 3, 50, opt.seed)?;
    let centres = km.centers.clone();
    let mut p_glob = vec![0.0; k];
    let mut s_kc = vec![0.0; k * d]; // within-population SD per channel, data units
    let mut m_kc = vec![0.0; k * d]; // population median per channel
    {
        let mut by: Vec<Vec<usize>> = vec![Vec::new(); k];
        for (r, &l) in km.labels.iter().enumerate() {
            by[l].push(sub[r]);
        }
        for j in 0..k {
            p_glob[j] = by[j].len() as f64 / sub.len() as f64;
            for (c, ch) in channels.iter().enumerate() {
                let v: Vec<f64> = by[j].iter().map(|&i| ch.values[i]).filter(|&v| ok(c, v)).collect();
                // a population mostly pinned at a bound has no level to follow in that channel
                let measurable = !v.is_empty() && 2 * v.len() >= by[j].len();
                s_kc[j * d + c] = if v.len() >= 3 && measurable { (1.4826 * stats::mad(&v)).max(s_floor) } else { 1.0 };
                m_kc[j * d + c] = if measurable { stats::median(&v) } else { f64::NAN };
            }
        }
    }
    // a population is stained in a channel when it lies at least 2 SDs of the channel's dimmest population above it;
    // its level elsewhere is the negative spread unmixing leaves, where a shift moves no gate
    let stained = |j: usize, c: usize| -> bool {
        if !m_kc[j * d + c].is_finite() {
            return false;
        }
        if channels[c].scatter {
            return true;
        }
        let dim = (0..k).filter(|&q| p_glob[q] >= 0.02 && m_kc[q * d + c].is_finite()).min_by(|&a, &b| m_kc[a * d + c].total_cmp(&m_kc[b * d + c]));
        dim.is_some_and(|q| q != j && m_kc[j * d + c] - m_kc[q * d + c] >= 2.0 * s_kc[q * d + c])
    };
    // stream stability. A cell that crosses the beam off-centre (a core stream that widens or wavers) gets less light,
    // so all its signals scale by one factor; on the arcsinh scale a factor e^λ moves channel c by λ tanh(y_c) (the
    // derivative of asinh(u) in ln u), so the loading of population j is L_jc = tanh(median_jc). Each event's factor
    // is the weighted least-squares estimate f = Σ L r / s² / Σ L² / s² over the channels where the population is
    // bright enough to carry it (|L| >= 0.3), r the event's residual from its population in the bin and s the
    // population's spread. (The full covariance in place of s², to discount the directions cells vary in anyway,
    // scored worse on the development sets: 204 against 210 of 250 injected faults handled, 2026-12-09.) Pulse widths
    // never: a width does not scale with the light a cell receives. Weights normalised so that a' L = 1
    let width = |c: usize| channels[c].name.to_ascii_uppercase().ends_with("-W");
    let stab_ch: Vec<Vec<(usize, f64)>> = (0..k)
        .map(|j| {
            let chs: Vec<(usize, f64)> = (0..d)
                // in a kinetic run fluorescence (and how unevenly cells respond) is meant to change: scatter only
                .filter(|&c| !width(c) && (!opt.kinetic || channels[c].scatter) && m_kc[j * d + c].is_finite() && m_kc[j * d + c].tanh().abs() >= 0.3)
                .map(|c| (c, m_kc[j * d + c].tanh()))
                .collect();
            let norm: f64 = chs.iter().map(|&(c, l)| l * l / s_kc[j * d + c].powi(2)).sum();
            if norm > 0.0 { chs.iter().map(|&(c, l)| (c, l / s_kc[j * d + c].powi(2) / norm)).collect() } else { Vec::new() }
        })
        .collect();
    // each fluorescence channel's unstained populations, whose spread a gain change scales
    let unst: Vec<bool> = (0..k * d).map(|q| !channels[q % d].scatter && !width(q % d) && p_glob[q / d] >= 0.02 && m_kc[q].is_finite() && !stained(q / d, q % d)).collect();
    let mut negsd = vec![vec![f64::NAN; nb]; d];
    let mut negn = vec![vec![0usize; nb]; d];
    let mut negbuf: Vec<Vec<f64>> = vec![Vec::new(); d];
    let mut fhat = vec![f64::NAN; if opt.stability { n } else { 0 }];
    let mut flab = vec![usize::MAX; if opt.stability { n } else { 0 }];
    // per bin: assign with the run's centres, re-centre (two Lloyd steps), count and average
    let mut label = vec![0usize; n];
    let mut cnt = vec![vec![0usize; nb]; k];
    let mut mean = vec![vec![f64::NAN; nb]; k * d];
    let mut buf = vec![0.0; d];
    for b in 0..nb {
        let (s, e) = (start[b], start[b + 1]);
        let mut rows = vec![0.0; (e - s) * d];
        for i in s..e {
            row(i, &mut rows[(i - s) * d..(i - s + 1) * d]);
        }
        let mut cen = centres.clone();
        let mut lab = vec![0usize; e - s];
        // two Lloyd steps, each bin's centre drawn towards the run's by KAPPA events' worth (an empirical-Bayes
        // compromise between the bin's few events and the run): a small population's centre cannot wander onto a
        // neighbour in a bin where it has few events, which made single-bin level and share spikes that a second
        // half of the same run did not repeat (v5, 2026-12-09: half the unreliable level removals gone)
        const KAPPA: f64 = 50.0;
        let (steps, min_m) = (3, 10);
        for step in 0..steps {
            for r in 0..e - s {
                lab[r] = nearest(&rows[r * d..(r + 1) * d], &cen, d, k);
            }
            if step == steps - 1 {
                break;
            }
            let mut sum = vec![0.0; k * d];
            let mut m = vec![0usize; k];
            for r in 0..e - s {
                m[lab[r]] += 1;
                for c in 0..d {
                    sum[lab[r] * d + c] += rows[r * d + c];
                }
            }
            for j in 0..k {
                if m[j] >= min_m {
                    for c in 0..d {
                        cen[j * d + c] = (sum[j * d + c] + KAPPA * centres[j * d + c]) / (m[j] as f64 + KAPPA);
                    }
                }
            }
        }
        let mut members: Vec<Vec<usize>> = vec![Vec::new(); k];
        for r in 0..e - s {
            members[lab[r]].push(s + r);
        }
        let mut v = Vec::new();
        for j in 0..k {
            cnt[j][b] = members[j].len();
            if cnt[j][b] >= MIN_POP_EVENTS {
                // a 10 % trimmed mean: a few events of a neighbour that fall to this population in one bin would
                // otherwise move its mean in a 30-dye panel by more than any real shift
                for c in 0..d {
                    v.clear();
                    v.extend(members[j].iter().map(|&i| channels[c].values[i]).filter(|&x| ok(c, x)));
                    if v.len() < MIN_POP_EVENTS / 2 {
                        mean[j * d + c][b] = f64::NAN;
                        continue;
                    }
                    v.sort_unstable_by(f64::total_cmp);
                    let cut = v.len() / 10;
                    let kept = &v[cut..v.len() - cut];
                    mean[j * d + c][b] = kept.iter().sum::<f64>() / kept.len() as f64;
                }
                for c in 0..d {
                    if unst[j * d + c] {
                        negbuf[c].extend(members[j].iter().map(|&i| channels[c].values[i]).filter(|&x| ok(c, x)));
                    }
                }
                if opt.stability && !stab_ch[j].is_empty() {
                    for &i in &members[j] {
                        // a pinned value (or a channel with no level in this bin) adds nothing to the event's factor
                        fhat[i] = stab_ch[j]
                            .iter()
                            .map(|&(c, a)| {
                                let (x, m) = (channels[c].values[i], mean[j * d + c][b]);
                                if !(ok(c, x) && m.is_finite()) { 0.0 } else { (x - m) * a }
                            })
                            .sum::<f64>();
                        flab[i] = j;
                    }
                }
            }
        }
        for c in 0..d {
            // the unstained populations together, as measured (k-means splits a negative cloud along the channel's
            // own noise, so centring each part on itself would hide most of what a gain change does to the spread):
            // the log of their robust SD in this bin
            if negbuf[c].len() >= 2 * MIN_POP_EVENTS {
                negsd[c][b] = (1.4826 * stats::mad(&negbuf[c])).max(1e-9).ln();
                negn[c][b] = negbuf[c].len();
            }
            negbuf[c].clear();
        }
        for i in s..e {
            row(i, &mut buf);
            label[i] = nearest(&buf, &centres, d, k);
        }
    }
    // channel levels: the shift within the stained populations (each population's level against its typical level,
    // weighted by count / spread^2), so a bin holding more large cells is not read as a brighter channel; the bulk
    // level where too few bins have a stained population to measure
    for (c, ch) in channels.iter().enumerate() {
        let mut pooled = None;
        if opt.pooled_levels {
            let refs: Vec<f64> = (0..k)
                .map(|j| {
                    let v: Vec<f64> = mean[j * d + c].iter().copied().filter(|v| v.is_finite()).collect();
                    if v.is_empty() { f64::NAN } else { stats::median(&v) }
                })
                .collect();
            let (mut x, mut se, mut have) = (vec![f64::NAN; nb], vec![f64::NAN; nb], 0usize);
            for b in 0..nb {
                let (mut num, mut den) = (0.0, 0.0);
                for j in 0..k {
                    let m = mean[j * d + c][b];
                    if p_glob[j] < 0.02 || cnt[j][b] < MIN_POP_EVENTS || !m.is_finite() || !refs[j].is_finite() || !stained(j, c) {
                        continue;
                    }
                    let wt = cnt[j][b] as f64 / s_kc[j * d + c].powi(2);
                    num += wt * (m - refs[j]);
                    den += wt;
                }
                if den > 0.0 {
                    x[b] = num / den;
                    se[b] = 1.0 / den.sqrt();
                    have += 1;
                }
            }
            if have as f64 >= 0.9 * nb as f64 {
                pooled = Some((x, se));
            }
        }
        let within = pooled.is_some();
        let (x, se) = pooled.unwrap_or_else(|| bulk[c].clone());
        feats.push(Feature { name: ch.name.to_string(), within, kind: Kind::Level { scatter: ch.scatter }, x, se, chan: Some(c) });
    }
    // laser power. Below saturation a laser's power multiplies every signal it excites, its scatter included, by one
    // factor f (Shapiro, Practical Flow Cytometry); a detector's gain moves one channel. So a dip shows as the same
    // log shift ln f in all of the laser's channels at once, each of them often below what it shows alone. The
    // likelihood-ratio test for a change along a known direction is the precision-weighted projection onto it, which
    // gains about the square root of the number of channels over testing each alone. Per bin: λ̂ = Σ w (m − ref) / L
    // / Σ w over the laser's channels and their stained populations, L = tanh(ref) (a factor e^λ moves an arcsinh
    // value y by λ tanh y), w = count · L² / s², only where L >= 0.3
    let mut lasers: Vec<u32> = channels.iter().filter(|c| !c.scatter).filter_map(|c| c.laser).collect();
    lasers.sort_unstable();
    lasers.dedup();
    for &l in &lasers {
        let group: Vec<usize> = (0..d).filter(|&c| channels[c].laser == Some(l) && !width(c) && !channels[c].scatter).collect();
        if group.len() < 2 {
            continue;
        }
        let refs: Vec<f64> = group
            .iter()
            .flat_map(|&c| {
                (0..k).map(move |j| (j, c))
            })
            .map(|(j, c)| {
                let v: Vec<f64> = mean[j * d + c].iter().copied().filter(|v| v.is_finite()).collect();
                if v.is_empty() { f64::NAN } else { stats::median(&v) }
            })
            .collect();
        let (mut x, mut se, mut have) = (vec![f64::NAN; nb], vec![f64::NAN; nb], 0usize);
        for b in 0..nb {
            let (mut num, mut den) = (0.0, 0.0);
            for (gi, &c) in group.iter().enumerate() {
                for j in 0..k {
                    let (m, r) = (mean[j * d + c][b], refs[gi * k + j]);
                    if p_glob[j] < 0.02 || cnt[j][b] < MIN_POP_EVENTS || !m.is_finite() || !r.is_finite() || !stained(j, c) {
                        continue;
                    }
                    let lo = r.tanh();
                    if lo < 0.3 {
                        continue;
                    }
                    let wt = cnt[j][b] as f64 * lo * lo / s_kc[j * d + c].powi(2);
                    num += wt * (m - r) / lo;
                    den += wt;
                }
            }
            if den > 0.0 {
                x[b] = num / den;
                se[b] = 1.0 / den.sqrt();
                have += 1;
            }
        }
        if have as f64 >= 0.9 * nb as f64 {
            feats.push(Feature { within: false, name: format!("{l} nm laser"), kind: Kind::Laser, x, se, chan: None });
        }
    }
    for j in 0..k {
        let p = p_glob[j];
        if p >= 0.005 {
            // arcsine square root (Anscombe): a count out of a total, with constant error 1/(2 sqrt n) and no blow-up
            // at a count of 0 (a log share of a rare population jumps between -6 and -4.5 on noise alone)
            let x = (0..nb).map(|b| ((cnt[j][b] as f64 + 0.375) / ((start[b + 1] - start[b]) as f64 + 0.75)).sqrt().asin()).collect();
            let se = (0..nb).map(|b| 0.5 / ((start[b + 1] - start[b]) as f64).sqrt()).collect();
            feats.push(Feature { within: false, name: format!("P{} share", j + 1), kind: Kind::Share(j), x, se, chan: None });
        }
    }

    {
        // strata fixed in scatter (tertiles of the first two scatter channels over the run): a fluorescence gain
        // moves no event in scatter, and within one stratum the mix of cell types hardly changes, so each stratum's
        // spread is compared with its own over the run and the strata pooled by their events
        let sc: Vec<usize> = (0..d).filter(|&c| channels[c].scatter && !width(c)).take(2).collect();
        let cuts: Vec<[f64; 2]> = sc
            .iter()
            .map(|&c| {
                let mut v: Vec<f64> = channels[c].values.iter().copied().filter(|v| v.is_finite()).collect();
                v.sort_unstable_by(f64::total_cmp);
                if v.is_empty() { [f64::NAN; 2] } else { [v[v.len() / 3], v[2 * v.len() / 3]] }
            })
            .collect();
        let ns = 3usize.pow(sc.len() as u32);
        let stratum: Vec<usize> = (0..n)
            .map(|i| {
                sc.iter().zip(&cuts).fold(0, |acc, (&c, q)| {
                    let v = channels[c].values[i];
                    if acc == usize::MAX || !v.is_finite() {
                        return usize::MAX; // no scatter value: in no stratum
                    }
                    acc * 3 + if v < q[0] { 0 } else if v < q[1] { 1 } else { 2 }
                })
            })
            .collect();
        let mut buf: Vec<Vec<f64>> = vec![Vec::new(); ns];
        for (c, ch) in channels.iter().enumerate() {
            if width(c) || ch.scatter {
                continue;
            }
            // per stratum and bin: log robust SD on the linear scale, and its events
            let mut l = vec![vec![f64::NAN; nb]; ns];
            let mut m = vec![vec![0usize; nb]; ns];
            for b in 0..nb {
                buf.iter_mut().for_each(|v| v.clear());
                for i in start[b]..start[b + 1] {
                    let v = ch.values[i];
                    if stratum[i] != usize::MAX && v.is_finite() && (ok(c, v)) {
                        buf[stratum[i]].push(v.sinh());
                    }
                }
                for q in 0..ns {
                    if buf[q].len() >= MIN_POP_EVENTS {
                        l[q][b] = (1.4826 * stats::mad(&buf[q])).max(1e-9).ln();
                        m[q][b] = buf[q].len();
                    }
                }
            }
            let med: Vec<f64> = l
                .iter()
                .map(|v| {
                    let mut f: Vec<f64> = v.iter().copied().filter(|x| x.is_finite()).collect();
                    if f.is_empty() {
                        return f64::NAN;
                    }
                    f.sort_unstable_by(f64::total_cmp);
                    f[f.len() / 2]
                })
                .collect();
            let mut x = vec![f64::NAN; nb];
            let mut se = vec![f64::NAN; nb];
            for b in 0..nb {
                let (mut sw, mut sx) = (0.0, 0.0);
                for q in 0..ns {
                    if l[q][b].is_finite() && med[q].is_finite() {
                        sw += m[q][b] as f64;
                        sx += m[q][b] as f64 * (l[q][b] - med[q]);
                    }
                }
                if sw >= 2.0 * MIN_POP_EVENTS as f64 {
                    x[b] = sx / sw;
                    se[b] = 1.17 / sw.sqrt();
                }
            }
            if x.iter().filter(|v| v.is_finite()).count() as f64 >= 0.9 * nb as f64 {
                feats.push(Feature { within: false, name: format!("{} gain", ch.name), kind: Kind::Gain { scatter: ch.scatter }, x, se, chan: Some(c) });
            }
        }
    }
    for c in 0..d {
        if negsd[c].iter().filter(|v| v.is_finite()).count() as f64 >= 0.9 * nb as f64 {
            // the log of a MAD-based SD from m events has an error of about 1.17 / sqrt(m)
            let se = (0..nb).map(|b| if negn[c][b] > 0 { 1.17 / (negn[c][b] as f64).sqrt() } else { f64::NAN }).collect();
            feats.push(Feature { within: false, name: format!("{} negative spread", channels[c].name), kind: Kind::NegSpread, x: negsd[c].clone(), se, chan: Some(c) });
        }
    }
    if opt.stability {
        let mut sdj = vec![f64::NAN; k];
        for (j, s) in sdj.iter_mut().enumerate() {
            let v: Vec<f64> = (0..n).filter(|&i| flab[i] == j && fhat[i].is_finite()).map(|i| fhat[i]).collect();
            if v.len() >= 50 {
                *s = (1.4826 * stats::mad(&v)).max(1e-9);
            }
        }
        let (mut x, mut se) = (vec![f64::NAN; nb], vec![f64::NAN; nb]);
        for b in 0..nb {
            let (mut s2, mut m) = (0.0, 0usize);
            for i in start[b]..start[b + 1] {
                if flab[i] < k && fhat[i].is_finite() && sdj[flab[i]].is_finite() {
                    // standardised within its population (a composition change moves nothing), clipped at 5 SD
                    let u = (fhat[i] / sdj[flab[i]]).clamp(-5.0, 5.0);
                    s2 += u * u;
                    m += 1;
                }
            }
            if m >= 50 {
                x[b] = 0.5 * (s2 / m as f64).ln();
                se[b] = (0.5 / m as f64).sqrt();
            }
        }
        feats.push(Feature { within: false, name: "event spread (stream stability)".into(), kind: Kind::Stability, x, se, chan: None });
    }

    // 4-6. baseline, stretches, removal; the baseline is estimated again without the stretches removed, until the
    // removed bins no longer change (at most 3 passes): a large fault otherwise drags the baseline next to it
    let ctx = Ctx { feats: &feats, start: &start, cnt: &cnt, opt, weight: &weight, centre: &centre };
    let mut excluded = vec![false; nb];
    let mut pass = ctx.detect(&excluded);
    for _ in 1..3 {
        if pass.removed_bins == excluded {
            break;
        }
        excluded = pass.removed_bins.clone();
        pass = ctx.detect(&excluded);
    }
    if opt.steps {
        // only fluidic stretches are set aside: a stretch removed for a level may be the first part of a step that
        // the baseline's line then followed, and the jump has to be seen whole
        let (rejected, step_stretches) = ctx.steps(&pass.fluidic, &pass.phi);
        if rejected.iter().any(|r| *r) {
            // the baselines again without the states removed, so the line no longer runs through a step; started
            // afresh from the fluidic stretches and the states (a stretch found next to a step may be only where the
            // line bent towards it), then iterated as before
            excluded = pass.fluidic.iter().zip(&rejected).map(|(a, b)| *a || *b).collect();
            pass = ctx.detect(&excluded);
            for _ in 0..2 {
                let ex: Vec<bool> = pass.removed_bins.iter().zip(&rejected).map(|(a, b)| *a || *b).collect();
                if ex == excluded {
                    break;
                }
                excluded = ex;
                pass = ctx.detect(&excluded);
            }
            pass.removed_bins.iter_mut().zip(&rejected).for_each(|(a, b)| *a |= *b);
            pass.stretches.retain(|s| !(s.first_bin..s.end_bin).all(|b| rejected[b]));
        }
        pass.stretches.extend(step_stretches);
        pass.stretches.sort_by_key(|s| s.first_bin);
    }
    let mut keep = vec![true; n];
    for b in 0..nb {
        if pass.removed_bins[b] {
            keep[start[b]..start[b + 1]].iter_mut().for_each(|k| *k = false);
        }
    }
    // edges in time: a clog, a burst or a bubble is a stretch of time, and a bin holds the events either side of it.
    // Where a removed run of bins has an event rate unlike the baseline's (r0), the fault's interval is placed by its
    // likelihood: arrivals are Poisson, so the events i..j that fit one constant rate best against r0 outside them
    // (profile log-likelihood ratio m ln(m / r0 T) - (m - r0 T)) place a change to within a few events (Hinkley
    // 1970; about 1 / (r - 1 - ln r) expected events for a rate that changes by r). Each side outside it is given
    // back only when its own count agrees with r0 (2.5 Poisson SDs): a bubble's stall and burst average to about r0,
    // and the side holding the other part then disagrees and stays removed. Candidate cuts on a grid of at most about
    // 400 positions. (Slices of at least 40 expected events, given back from the outside in, lost more good events
    // around debris bursts; 2026-12-09)
    if let (Some(t), Some(rate)) = (time, feats.first().filter(|f| matches!(f.kind, Kind::Rate))) {
        let mut b = 0;
        while b < nb {
            if !pass.removed_bins[b] {
                b += 1;
                continue;
            }
            let a = b;
            while b < nb && pass.removed_bins[b] {
                b += 1;
            }
            let (mut dev, mut r0, mut m) = (0.0, 0.0, 0usize);
            for q in a..b {
                if rate.x[q].is_finite() && pass.base[0][q].is_finite() {
                    dev += rate.x[q] - pass.base[0][q];
                    r0 += pass.base[0][q].exp();
                    m += 1;
                }
            }
            let r0 = r0 / m as f64;
            if m == 0 || (dev / m as f64).abs() < opt.rate_effect || !(r0 > 0.0) {
                continue;
            }
            let (lo, hi) = (start[a], start[b]);
            let step = ((hi - lo) / 400).max(1);
            let cand: Vec<usize> = (lo..=hi).step_by(step).chain(std::iter::once(hi)).collect();
            let tt = |i: usize| if i >= n { t[n - 1] } else { t[i] };
            let llr = |i: usize, j: usize| {
                let m = (j - i) as f64;
                let e = r0 * (tt(j) - tt(i)).max(0.0);
                if m <= 0.0 { e } else if e <= 0.0 { 0.0 } else { m * (m / e).ln() - (m - e) }
            };
            let mut best = (0.0, lo, hi);
            for (x, &i) in cand.iter().enumerate() {
                for &j in &cand[x + 1..] {
                    let v = llr(i, j);
                    if v > best.0 {
                        best = (v, i, j);
                    }
                }
            }
            let (_, i, j) = best;
            let consistent = |s: usize, e: usize| {
                let ex = r0 * (tt(e) - tt(s)).max(0.0);
                (e - s) as f64 >= 1.0 && ((e - s) as f64 - ex).abs() <= 2.5 * ex.max(1.0).sqrt()
            };
            if i > lo && consistent(lo, i) {
                keep[lo..i].iter_mut().for_each(|k| *k = true);
            }
            if j < hi && consistent(j, hi) {
                keep[j..hi].iter_mut().for_each(|k| *k = true);
            }
        }
    }

    pass.stretches.sort_by_key(|s| s.first_bin);

    // reports: drift, slow change of the sample, harm
    let mut drift = Vec::new();
    let mut sample_change = Vec::new();
    for (f, ft) in feats.iter().enumerate() {
        let m: Vec<f64> = pass.base[f].iter().copied().filter(|v| v.is_finite()).collect();
        if m.len() < 2 {
            continue;
        }
        let (lo, hi) = m.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), v| (l.min(*v), h.max(*v)));
        match ft.kind {
            Kind::Rate | Kind::Level { .. } | Kind::Laser if hi - lo >= 0.1 => drift.push(Trend { what: ft.name.clone(), start: m[0], end: m[m.len() - 1], range: hi - lo }),
            Kind::Share(_) => {
                let (pl, ph) = (lo.sin().powi(2), hi.sin().powi(2));
                if ph - pl >= opt.share_min_abs && ph >= pl * opt.share_effect.exp() {
                    sample_change.push(Trend { what: ft.name.clone(), start: m[0].sin().powi(2), end: m[m.len() - 1].sin().powi(2), range: ph - pl });
                }
            }
            _ => {}
        }
    }
    let kept = keep.iter().filter(|k| **k).count().max(1) as f64;
    let mut shares = vec![(0.0, 0.0); k];
    for i in 0..n {
        shares[label[i]].0 += 1.0 / n as f64;
        if keep[i] {
            shares[label[i]].1 += 1.0 / kept;
        }
    }
    let harm = shares.iter().map(|(a, b)| (a - b).abs()).fold(0.0, f64::max);
    Ok(QcResult {
        keep,
        events_per_bin: per,
        n_bins: nb,
        rate_checked: time.is_some(),
        features: feats.len(),
        stretches: pass.stretches,
        drift,
        sample_change,
        shares,
        harm,
    })
}

/// The last unknown of the symmetric system `a` (rows of coefficients with the right-hand side appended) and the last
/// diagonal element of the inverse of its coefficients (the estimate's variance when they are least-squares normal
/// equations with weights 1 / variance); None when the system is singular.
fn solve_last(mut a: Vec<Vec<f64>>) -> Option<(f64, f64)> {
    let m = a.len();
    // a second right-hand side, the last unit vector, gives the last column of the inverse
    for (i, row) in a.iter_mut().enumerate() {
        row.push(if i + 1 == m { 1.0 } else { 0.0 });
    }
    let scale = (0..m).map(|i| a[i][i].abs()).fold(0.0, f64::max).max(1e-300);
    for c in 0..m {
        let piv = (c..m).max_by(|&x, &y| a[x][c].abs().total_cmp(&a[y][c].abs()))?;
        if a[piv][c].abs() < 1e-12 * scale {
            return None;
        }
        a.swap(c, piv);
        for r in c + 1..m {
            let f = a[r][c] / a[c][c];
            for k in c..m + 2 {
                a[r][k] -= f * a[c][k];
            }
        }
    }
    let (mut x, mut y) = (vec![0.0; m], vec![0.0; m]);
    for r in (0..m).rev() {
        let (mut sx, mut sy) = (a[r][m], a[r][m + 1]);
        for k in r + 1..m {
            sx -= a[r][k] * x[k];
            sy -= a[r][k] * y[k];
        }
        x[r] = sx / a[r][r];
        y[r] = sy / a[r][r];
    }
    (y[m - 1] > 0.0).then_some((x[m - 1], y[m - 1]))
}

struct Ctx<'a> {
    feats: &'a [Feature],
    start: &'a [usize],
    cnt: &'a [Vec<usize>],
    opt: &'a Options,
    /// Each bin's duration and centre in time (equal weights and bin positions without a usable Time channel).
    weight: &'a [f64],
    centre: &'a [f64],
}

struct Pass {
    /// Bins removed for the event rate, a share or the event spread: fluidic events (clogs, bursts, bubbles).
    fluidic: Vec<bool>,
    base: Vec<Vec<f64>>,
    /// Each feature's noise scale (the factor its sampling errors were multiplied by).
    phi: Vec<f64>,
    stretches: Vec<Stretch>,
    removed_bins: Vec<bool>,
}

impl Ctx<'_> {
    fn removable(&self, kind: Kind) -> bool {
        match kind {
            Kind::Rate => true,
            Kind::Level { scatter } => scatter || !self.opt.kinetic,
            Kind::Share(_) => !self.opt.kinetic,
            Kind::Stability => true,
            Kind::NegSpread => !self.opt.kinetic,
            Kind::Gain { scatter } => scatter || !self.opt.kinetic,
            Kind::Laser => !self.opt.kinetic,
        }
    }

    /// A difference between two states of a feature (`from` the kept one, `to` the other, in the feature's units)
    /// large enough to matter; the event spread only when it widens.
    fn large(&self, kind: Kind, from: f64, to: f64) -> bool {
        let opt = self.opt;
        let dv = to - from;
        match kind {
            Kind::Rate => dv.abs() >= opt.rate_effect,
            Kind::Level { .. } => dv.abs() >= opt.level_effect,
            Kind::Share(_) => {
                let sh = |v: f64| v.clamp(0.0, std::f64::consts::FRAC_PI_2).sin().powi(2);
                let (lo, hi) = (sh(from).min(sh(to)), sh(from).max(sh(to)));
                hi - lo >= opt.share_min_abs && hi >= lo * opt.share_effect.exp()
            }
            Kind::Stability => dv >= opt.stability_effect,
            Kind::NegSpread | Kind::Gain { .. } => dv.abs() >= opt.level_effect,
            Kind::Laser => dv.abs() >= opt.laser_effect,
        }
    }

    /// One pass: baselines from the bins not `excluded`, stretches over all bins, and which of them are removed.
    fn detect(&self, excluded: &[bool]) -> Pass {
        let (feats, start, opt) = (self.feats, self.start, self.opt);
        let nb = start.len() - 1;
        let p = feats.len();
        let mut base = Vec::with_capacity(p);
        let mut z = Vec::with_capacity(p);
        let mut phis = Vec::with_capacity(p);
        let mut rhos = Vec::with_capacity(p);
        for f in feats {
            let masked: Vec<f64> = f.x.iter().zip(excluded).map(|(v, e)| if *e { f64::NAN } else { *v }).collect();
            let m = baseline(&masked, self.centre, self.weight, opt.baseline_span);
            let mut zz: Vec<f64> = (0..nb).map(|b| if f.x[b].is_finite() && f.se[b].is_finite() && m[b].is_finite() { (f.x[b] - m[b]) / f.se[b] } else { f64::NAN }).collect();
            let fin: Vec<f64> = zz.iter().zip(excluded).filter(|(v, e)| v.is_finite() && !**e).map(|(v, _)| *v).collect();
            let mut phi = if fin.len() >= 5 { crate::changepoint::diff_sigma(&fin).max(1.0) } else { 1.0 };
            // tails: a feature whose single bins stray further than a Gaussian's would (95th percentile over 1.96;
            // the 99th of 200 bins is the second-largest step, which a one-bin clog supplies itself) needs that much
            // more evidence; measured without the stretches already removed
            // (not the event rate: its excursions are the clogs and bursts themselves, and scaling them away lost
            // the clogs of a small run whose rate is ragged)
            if fin.len() >= 100 && !matches!(f.kind, Kind::Rate) {
                // on the differences between neighbouring bins: a sustained fault adds two large ones (its edges), a
                // feature that spikes on its own adds many
                let mut a: Vec<f64> = fin.windows(2).map(|w| ((w[1] - w[0]) / (phi * std::f64::consts::SQRT_2)).abs()).collect();
                a.sort_unstable_by(f64::total_cmp);
                let q95 = a[((0.95 * a.len() as f64) as usize).min(a.len() - 1)];
                phi *= (q95 / 1.960).max(1.0);
            }
            zz.iter_mut().for_each(|v| *v /= phi);
            // lag-1 autocorrelation of the noise, robustly: first differences have variance 2 sigma^2 (1 - rho), so
            // rho = 1 - (difference-based SD / MAD-based SD)^2 over the bins kept, which a fault in a minority of bins
            // hardly moves (a plain correlation of residuals is raised by the very stretch to be found). Clamped to
            // [0, 0.8]. The noise scale above comes from differences, so a long stretch's sum needs the long-run
            // variance (below) or a slow wander reads as a fault
            let rho = if fin.len() >= 20 {
                let sm = 1.4826 * stats::mad(&fin);
                let sd = crate::changepoint::diff_sigma(&fin);
                if sm > 0.0 { (1.0 - (sd / sm).powi(2)).clamp(0.0, 0.8) } else { 0.0 }
            } else {
                0.0
            };
            // a channel's whole spread moves with its mix of populations from bin to bin; it serves the step stage,
            // where a lasting change is judged against the trend on both sides, not the search for short stretches
            if matches!(f.kind, Kind::Gain { .. }) {
                zz.iter_mut().for_each(|v| *v = f64::NAN);
            }
            rhos.push(rho);
            phis.push(phi);
            base.push(m);
            z.push(zz);
        }

        // stretches unlike the baseline: optimal partitioning on prefix sums
        let prefix = |zz: &Vec<f64>, count: bool| -> Vec<f64> {
            std::iter::once(0.0)
                .chain(zz.iter().scan(0.0, move |a, v| {
                    *a += match (v.is_finite(), count) {
                        (true, true) => 1.0,
                        (true, false) => *v,
                        _ => 0.0,
                    };
                    Some(*a)
                }))
                .collect()
        };
        let pz: Vec<Vec<f64>> = z.iter().map(|zz| prefix(zz, false)).collect();
        let pc: Vec<Vec<f64>> = z.iter().map(|zz| prefix(zz, true)).collect();
        let pf = p as f64;
        // log of the stretches tried, with room for a 5 % chance over the run. (A multiscale allowance, ln(e nb / L)
        // + ln nb + 2 for a stretch of L bins after SMUCE and Walther & Perry 2022, scored worse on the development
        // sets on 2026-12-09: 228 against 231 of 250 injected faults, more good events lost around debris)
        let nbf = nb as f64;
        let tries_of = |_len: usize| 2.0 * nbf.ln() + 3.0;
        let tau = 2.0 * pf.max(2.0).ln();
        let sparse_bar = |len: usize| 2.0 * tries_of(len);
        let dense_bar = |len: usize| { let tr = tries_of(len); pf + 2.0 * (pf * tr).sqrt() + 2.0 * tr };
        // the variance of a sum of c standardised residuals under AR(1) noise with lag-1 correlation rho, in units of
        // the difference-based noise: [c + 2 sum_{k<c} (c - k) rho^k] / (1 - rho)
        let lrv = |rho: f64, c: f64| {
            if rho <= 0.0 {
                return c;
            }
            let extra = 2.0 * rho * ((c - 1.0) - c * rho + rho.powf(c)) / (1.0 - rho).powi(2);
            (c + extra) / (1.0 - rho)
        };
        let chi = |f: usize, a: usize, b: usize| {
            let c = pc[f][b] - pc[f][a];
            if c > 0.0 { (pz[f][b] - pz[f][a]).powi(2) / lrv(rhos[f], c) } else { 0.0 }
        };
        let gain = |a: usize, b: usize| {
            let (mut sp, mut de) = (0.0, 0.0);
            for f in 0..p {
                let s = chi(f, a, b);
                sp += (s - tau).max(0.0);
                de += s;
            }
            (sp - sparse_bar(b - a)).max(de - dense_bar(b - a))
        };
        // the same evidence from the features that may remove events only (the dense bound for their number): a
        // stretch found for a feature that may not remove (fluorescence in a kinetic run) is removed only when these
        // justify it on their own
        let removable: Vec<bool> = feats.iter().map(|f| self.removable(f.kind)).collect();
        let pr = removable.iter().filter(|r| **r).count() as f64;
        let dense_bar_r = |len: usize| { let tr = tries_of(len); pr + 2.0 * (pr * tr).sqrt() + 2.0 * tr };
        let gain_removable = |a: usize, b: usize| {
            let (mut sp, mut de) = (0.0, 0.0);
            for f in (0..p).filter(|&f| removable[f]) {
                let s = chi(f, a, b);
                sp += (s - tau).max(0.0);
                de += s;
            }
            (sp - sparse_bar(b - a)).max(de - dense_bar_r(b - a))
        };
        let lmax = (nb / 2).max(1);
        let mut best = vec![0.0f64; nb + 1];
        let mut from: Vec<Option<usize>> = vec![None; nb + 1];
        for b in 1..=nb {
            best[b] = best[b - 1];
            for a in b.saturating_sub(lmax)..b {
                let g = gain(a, b);
                if g > 0.0 && best[a] + g > best[b] {
                    best[b] = best[a] + g;
                    from[b] = Some(a);
                }
            }
        }
        let mut segs = Vec::new();
        let mut b = nb;
        while b > 0 {
            // from[b] is set only when a stretch ending at b beat leaving bin b - 1 typical
            match from[b] {
                Some(a) => {
                    segs.push((a, b));
                    b = a;
                }
                None => b -= 1,
            }
        }
        segs.reverse();

        // removed only when large enough to matter
        let mut removed_bins = vec![false; nb];
        let mut fluidic = vec![false; nb];
        let mut stretches: Vec<Stretch> = Vec::new();
        for &(a, b) in &segs {
            let mut big: Option<(f64, usize, f64)> = None;
            let mut any: Option<(f64, usize, f64)> = None;
            for (f, ft) in feats.iter().enumerate() {
                let s = chi(f, a, b);
                let (mut sr, mut c) = (0.0, 0);
                for t in a..b {
                    if ft.x[t].is_finite() && base[f][t].is_finite() {
                        sr += ft.x[t] - base[f][t];
                        c += 1;
                    }
                }
                if c == 0 {
                    continue;
                }
                let (ch, large) = match ft.kind {
                    Kind::Rate => (sr / c as f64, (sr / c as f64).abs() >= opt.rate_effect),
                    Kind::Level { .. } => (sr / c as f64, (sr / c as f64).abs() >= opt.level_effect),
                    Kind::Stability => (sr / c as f64, sr / c as f64 >= opt.stability_effect),
                    Kind::NegSpread | Kind::Gain { .. } => (sr / c as f64, (sr / c as f64).abs() >= opt.level_effect),
                    Kind::Laser => (sr / c as f64, (sr / c as f64).abs() >= opt.laser_effect),
                    Kind::Share(j) => {
                        // the share in the stretch against the baseline's, back on the share scale
                        let ev: usize = (a..b).map(|t| start[t + 1] - start[t]).sum();
                        let ps = (a..b).map(|t| self.cnt[j][t]).sum::<usize>() as f64 / ev.max(1) as f64;
                        let pb = (a..b).filter(|t| base[f][*t].is_finite()).map(|t| base[f][t].sin().powi(2)).sum::<f64>() / c as f64;
                        let (lo, hi) = (ps.min(pb), ps.max(pb));
                        ((ps.max(1e-6) / pb.max(1e-6)).ln(), hi - lo >= opt.share_min_abs && hi >= lo * opt.share_effect.exp())
                    }
                };
                if any.is_none_or(|x| s > x.0) {
                    any = Some((s, f, ch));
                }
                if large && s > tau && self.removable(ft.kind) && big.is_none_or(|x| s > x.0) {
                    big = Some((s, f, ch));
                }
            }
            let big = big.filter(|_| gain_removable(a, b) > 0.0);
            let (removed, (_, f, ch)) = match (big, any) {
                (Some(x), _) => (true, x),
                (None, Some(x)) => (false, x),
                (None, None) => continue,
            };
            if removed {
                removed_bins[a..b].iter_mut().for_each(|r| *r = true);
                // set aside before the step stage: fluidic faults and laser dips are short by nature (laser features
                // take no part in judging lasting states, so a dip left in would sit inside a state and read as a step
                // of the channels it dims)
                // A share stretch is set aside too, unless one detector's gain moved over the same bins: v5's centres
                // follow a bin only part of the way, so a gain step moves cells across the populations' borders and
                // the shares step with it. That stretch is a detector's lasting state, judged whole at the step stage
                // (set aside, its edge was the share's, which the drift-following baseline had put 14 bins early on a
                // x1.6 gain step at 85 % of the run; 2026-12-10). A gain moves the same channel's level within its
                // populations and its gain feature together; a change of composition alone moves the gain feature
                // (spread over a new mix) but not the levels, and stays set aside as before
                let dev = |g: usize| {
                    let (mut sr, mut c) = (0.0, 0);
                    for t in a..b {
                        if feats[g].x[t].is_finite() && base[g][t].is_finite() {
                            sr += feats[g].x[t] - base[g][t];
                            c += 1;
                        }
                    }
                    if c > 0 { sr / c as f64 } else { 0.0 }
                };
                // the gain by enough to matter, and the level measured within the populations the same way by half that
                // (the level reads a gain low on the arcsinh scale, and the baseline next to a step bends towards it). A
                // level that fell back to the bulk median moves with the mix and is no witness (a subset halving
                // moved APC-A's bulk level and gain together, 2026-12-10)
                let gain_moved = || {
                    feats.iter().enumerate().any(|(g, fg)| {
                        let dg = dev(g);
                        matches!(fg.kind, Kind::Gain { scatter: false })
                            && dg.abs() >= opt.level_effect
                            && feats.iter().enumerate().any(|(l, fl)| matches!(fl.kind, Kind::Level { scatter: false }) && fl.within && fl.chan == fg.chan && dev(l) * dg > 0.0 && dev(l).abs() >= 0.5 * opt.level_effect)
                    })
                };
                if matches!(feats[f].kind, Kind::Rate | Kind::Stability | Kind::Laser) || (matches!(feats[f].kind, Kind::Share(_)) && !gain_moved()) {
                    fluidic[a..b].iter_mut().for_each(|r| *r = true);
                }
            }
            stretches.push(Stretch { first_bin: a, end_bin: b, events: start[b] - start[a], removed, cause: feats[f].name.clone(), change: ch, evidence: gain(a, b) });
        }
        // a run of neighbouring stretches removed for the event rate alone, all the same way, that lasts more than a
        // tenth of the run's time is a change of the sample's concentration or of the pressure, not a clog (seconds):
        // its events are as good as the rest, so it is reported, not removed. Time, not events: a doubled rate puts
        // twice the events into a short window. Only a moderate change (less than 2x either way): a clog or a stop
        // that slows the rate to a quarter is a fault however long it lasts
        let total_t: f64 = self.weight.iter().sum();
        let rate_only = |s: &Stretch| s.removed && s.change.abs() < std::f64::consts::LN_2 && feats.first().is_some_and(|f| matches!(f.kind, Kind::Rate) && f.name == s.cause);
        let mut i = 0;
        while i < stretches.len() {
            if !rate_only(&stretches[i]) {
                i += 1;
                continue;
            }
            let up = stretches[i].change > 0.0;
            let mut j = i + 1;
            while j < stretches.len() && rate_only(&stretches[j]) && (stretches[j].change > 0.0) == up && stretches[j].first_bin == stretches[j - 1].end_bin {
                j += 1;
            }
            if self.weight[stretches[i].first_bin..stretches[j - 1].end_bin].iter().sum::<f64>() > 0.1 * total_t {
                for st in &mut stretches[i..j] {
                    st.removed = false;
                    removed_bins[st.first_bin..st.end_bin].iter_mut().for_each(|r| *r = false);
                    fluidic[st.first_bin..st.end_bin].iter_mut().for_each(|r| *r = false);
                }
            }
            i = j;
        }
        Pass { fluidic, base, phi: phis, stretches, removed_bins }
    }

    /// Lasting steps. Jumps are found one at a time where one-sided local-linear fits from the left and from the right
    /// of a bin boundary disagree (jump-preserving regression: Qiu 2003; Gijbels, Lambert & Qiu 2007), judged with the
    /// stretches' sparse-or-dense evidence and thresholds; a window stops at the jumps already found. The jumps cut
    /// the run into segments. The segment holding the most events is the reference; walking out from it, a segment
    /// whose near end differs from the last kept segment's near end by a change that is significant and large enough
    /// to matter is removed, and the next one is compared with the same kept segment. A step that lasts to the end of
    /// the run, which the baseline's local line follows, is removed this way; a slow drift has no jump and is kept.
    /// The event rate places jumps but removes no segment: a lasting change of rate (a flow-rate setting, a thinning
    /// sample) leaves the events as good as before. Bins already removed as stretches (`transient`) are skipped.
    fn steps(&self, transient: &[bool], phi: &[f64]) -> (Vec<bool>, Vec<Stretch>) {
        let (feats, start) = (self.feats, self.start);
        let nb = start.len() - 1;
        let p = feats.len();
        let w = (nb / 4).max(10);
        // time on [-1, 1] (conditioning) and, per feature, prefix sums of the weights 1 / (se phi)^2 times 1, t ... t^4,
        // y, t y, t^2 y over the bins it can use, and their count
        let (t0, t1) = (self.centre[0], self.centre[nb - 1]);
        let tt: Vec<f64> = self.centre.iter().map(|c| if t1 > t0 { 2.0 * (c - t0) / (t1 - t0) - 1.0 } else { 0.0 }).collect();
        let sums: Vec<Vec<[f64; 9]>> = (0..p)
            .map(|f| {
                let x = &feats[f].x;
                let mut acc = [0.0f64; 9];
                let mut out = Vec::with_capacity(nb + 1);
                out.push(acc);
                for b in 0..nb {
                    let (x, se) = (x[b], feats[f].se[b]);
                    if !transient[b] && x.is_finite() && se.is_finite() && se > 0.0 {
                        let wt = 1.0 / (se * phi[f]).powi(2);
                        let t = tt[b];
                        for (a, v) in acc.iter_mut().zip([wt, wt * t, wt * t * t, wt * t * t * t, wt * t * t * t * t, wt * x, wt * t * x, wt * t * t * x, 1.0]) {
                            *a += v;
                        }
                    }
                    out.push(acc);
                }
                out
            })
            .collect();
        // sums over bins a..b: [w, wt, wt^2, wt^3, wt^4, wy, wty, wt^2y, count]
        let range = |f: usize, a: usize, b: usize| -> [f64; 9] {
            let (u, v) = (&sums[f][b], &sums[f][a]);
            std::array::from_fn(|i| u[i] - v[i])
        };
        // the change δ of feature f from bins `l` to bins `r` under y = a + b t + c t^2 + δ [in r]: one smooth trend
        // through both sides, so a drift, even a bending one, is not read as a change, and every bin counts; and its
        // variance. A line without the bend, or two means, when there are too few bins to place more
        let delta = |f: usize, l: (usize, usize), r: (usize, usize)| -> Option<(f64, f64)> {
            let (sl, sr) = (range(f, l.0, l.1), range(f, r.0, r.1));
            if sl[8] < 3.0 || sr[8] < 3.0 {
                return None;
            }
            let all: [f64; 9] = std::array::from_fn(|i| sl[i] + sr[i]);
            let order = if sl[8] + sr[8] >= 20.0 { 2 } else if sl[8] + sr[8] >= 12.0 { 1 } else { 0 };
            for q in (0..=order).rev() {
                // normal equations of [1, t .. t^q, D]: trend moments from both sides, D's from the right side
                let m = q + 2;
                let mut a = vec![vec![0.0; m + 1]; m];
                for i in 0..=q {
                    for j in 0..=q {
                        a[i][j] = all[i + j];
                    }
                    a[i][q + 1] = sr[i];
                    a[q + 1][i] = sr[i];
                    a[i][m] = all[5 + i];
                }
                a[q + 1][q + 1] = sr[0];
                a[q + 1][m] = sr[5];
                if let Some((est, var)) = solve_last(a) {
                    return Some((est, var));
                }
            }
            None
        };
        let pf = p as f64;
        // one cut position at a time is tried (nb of them, not the nb^2 stretches of the baseline search)
        let tries = (nb as f64).ln() + 3.0;
        let tau = 2.0 * pf.max(2.0).ln();
        let score = |z2: &[f64]| {
            let q = z2.len() as f64;
            let sp: f64 = z2.iter().map(|v| (v - tau).max(0.0)).sum();
            let de: f64 = z2.iter().sum();
            (sp - 2.0 * tries).max(de - (q + 2.0 * (q * tries).sqrt() + 2.0 * tries))
        };
        let mut jumps: Vec<usize> = Vec::new();
        let mut z2 = Vec::with_capacity(p);
        for _ in 0..24 {
            let mut best: Option<(f64, usize)> = None;
            for cut in 1..nb {
                if jumps.contains(&cut) {
                    continue;
                }
                let lo = jumps.iter().copied().filter(|&j| j < cut).max().unwrap_or(0).max(cut.saturating_sub(w));
                let hi = jumps.iter().copied().filter(|&j| j > cut).min().unwrap_or(nb).min(cut + w);
                z2.clear();
                z2.extend((0..p).filter(|&f| !matches!(feats[f].kind, Kind::Laser)).filter_map(|f| delta(f, (lo, cut), (cut, hi)).map(|(dl, v)| dl * dl / v)));
                let s = score(&z2);
                if s > 0.0 && best.is_none_or(|x| s > x.0) {
                    best = Some((s, cut));
                }
            }
            match best {
                Some((_, cut)) => {
                    jumps.push(cut);
                    jumps.sort_unstable();
                }
                None => break,
            }
        }
        let mut rejected = vec![false; nb];
        let mut out = Vec::new();
        if jumps.is_empty() {
            return (rejected, out);
        }
        let mut cuts = vec![0];
        cuts.extend(&jumps);
        cuts.push(nb);
        let ns = cuts.len() - 1;
        let events = |s: usize| (cuts[s]..cuts[s + 1]).filter(|&b| !transient[b]).map(|b| start[b + 1] - start[b]).sum::<usize>();
        let r = (0..ns).max_by_key(|&s| events(s)).unwrap_or(0);
        // a segment's bins within a window of its head or its tail
        let near = |s: usize, head: bool| {
            let (a, b) = (cuts[s], cuts[s + 1]);
            if head { (a, b.min(a + w)) } else { (a.max(b.saturating_sub(w)), b) }
        };
        let bar = tau + 2.0 * tries;
        // the strongest feature that differs, significantly and enough to matter, from kept segment `k` (its end that
        // faces `s`) to segment `s` (its end that faces `k`)
        let differ = |k: usize, s: usize, any_size: bool, only: &[usize]| -> Option<(usize, f64, f64)> {
            let (lk, ls) = if s > k { (near(k, false), near(s, true)) } else { (near(k, true), near(s, false)) };
            let mut best: Option<(usize, f64, f64)> = None;
            for f in 0..p {
                let kind = feats[f].kind;
                if matches!(kind, Kind::Rate) || matches!(kind, Kind::Laser) || (matches!(kind, Kind::Share(_)) && !any_size) || !self.removable(kind) || !(only.is_empty() || only.contains(&f)) {
                    continue;
                }
                // a lasting fault of one detector is a change of its gain, which moves the channel's gain feature
                // too: a fluorescence level or negative spread alone removes no state, only the detector's features
                // together, below (v5: single-feature steps in real runs did not repeat in the run's other half)
                if matches!(kind, Kind::Level { scatter: false } | Kind::NegSpread) {
                    continue;
                }
                // the kept side as the reference: δ is the other segment's level minus the kept one's
                let Some((dl, v)) = delta(f, lk, ls) else { continue };
                let zz = dl * dl / v;
                // the kept segment's own level near the boundary, to judge a share's change on its own scale
                let rk = range(f, lk.0, lk.1);
                let vk = if rk[0] > 0.0 { rk[5] / rk[0] } else { continue };
                // at the start of a run (`any_size`) only the stream's stability is removed whatever its size: an
                // unsteady start widens it. Levels and spreads need their usual size there too (v4 removed any
                // significant difference at the start; on real runs that cut 8 % for a change of 0.02, v5 2026-12-09)
                let any = any_size && matches!(kind, Kind::Stability);
                let size_ok = any || self.large(kind, vk, vk + dl);
                if zz > bar && size_ok && best.is_none_or(|x| zz > x.2) {
                    let change = match kind {
                        Kind::Share(_) => {
                            let sh = |v: f64| v.clamp(0.0, std::f64::consts::FRAC_PI_2).sin().powi(2).max(1e-6);
                            (sh(vk + dl) / sh(vk)).ln()
                        }
                        _ => dl,
                    };
                    best = Some((f, change, zz));
                }
            }
            if best.is_none() {
                // one detector's gain g moves its level, its negative spread and its linear spread (gain feature)
                // together, by about ln g: a change along a known direction, whose likelihood-ratio test is the
                // precision-weighted projection z² = (Σ δ/v)² / Σ 1/v (one degree of freedom; v4 summed the χ² and
                // asked every feature to move the same way, so noise in one feature vetoed real ×1.25 steps), with
                // the allowance raised by the log of the channels tried. Its size is read from the gain feature,
                // which reads ln g itself (a gain multiplies the linear values); the level and the negative spread
                // read it low on the arcsinh scale (tanh < 1)
                let nch = feats.iter().filter_map(|f| f.chan).max().map_or(1, |m| m + 1);
                let x = tries + (nch as f64).ln();
                let mut by: Vec<Vec<(usize, f64, f64)>> = vec![Vec::new(); nch];
                for f in 0..p {
                    let kind = feats[f].kind;
                    let Some(c) = feats[f].chan else { continue };
                    if !self.removable(kind) || !(only.is_empty() || only.contains(&f)) {
                        continue;
                    }
                    let Some((dl, v)) = delta(f, lk, ls) else { continue };
                    by[c].push((f, dl, v));
                }
                for g in by.iter().filter(|g| g.len() >= 2) {
                    let (sw, swd) = g.iter().fold((0.0, 0.0), |(a, b), e| (a + 1.0 / e.2, b + e.1 / e.2));
                    let (est, zp2) = (swd / sw, swd * swd / sw);
                    let size = g.iter().find(|e| matches!(feats[e.0].kind, Kind::Gain { .. })).map_or(est, |e| e.1);
                    if zp2 > 2.0 * x && size.abs() >= self.opt.level_effect && size * est > 0.0 {
                        let top = g.iter().max_by(|a, b| (a.1 * a.1 / a.2).total_cmp(&(b.1 * b.1 / b.2))).unwrap();
                        if best.is_none_or(|b: (usize, f64, f64)| zp2 > b.2) {
                            best = Some((top.0, size, zp2));
                        }
                    }
                }
            }
            // beyond a removed segment, a level that the kept states themselves come back to (a stretch as long as this
            // one, anywhere from the reference to here) is the run's own up and down, not a further step
            if let (Some((f, _, _)), false) = (best, only.is_empty()) {
                let level = |a: usize, b: usize| {
                    let r = range(f, a, b);
                    (r[8] >= 3.0 && r[0] > 0.0).then(|| r[5] / r[0])
                };
                let (from, to) = (cuts[k.min(r)], cuts[k.max(r) + 1]);
                let len = (ls.1 - ls.0).min(to - from);
                let (lo, hi) = (from..=to - len).filter_map(|a| level(a, a + len)).fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| (lo.min(v), hi.max(v)));
                if level(ls.0, ls.1).is_some_and(|v| v >= lo && v <= hi) {
                    return None;
                }
            }
            best
        };
        // a second witness for a step: DeCAFS (`crate::decafs`), whose level may wander from bin to bin, finds a sudden
        // change of one of the detector's features between the kept state `k` and state `s`, two bins either side.
        // Bins set aside are not seen by it, so its change lies anywhere from the last bin it saw to the next
        let mut series: Vec<Option<Vec<(usize, usize)>>> = vec![None; p];
        let mut sudden = |f: usize, k: usize, s: usize| {
            let (from, to) = if s > k { (cuts[k + 1], cuts[s]) } else { (cuts[s + 1], cuts[k]) };
            !self.opt.sudden || (0..p).filter(|&g| g == f || (feats[f].chan.is_some() && feats[g].chan == feats[f].chan)).any(|g| {
                series[g]
                    .get_or_insert_with(|| {
                        let at: Vec<usize> = (0..nb).filter(|&b| !transient[b] && feats[g].x[b].is_finite()).collect();
                        let x: Vec<f64> = at.iter().map(|&b| feats[g].x[b]).collect();
                        crate::decafs::decafs(&x).unwrap_or_default().into_iter().map(|i| (at[i - 1] + 1, at[i])).collect()
                    })
                    .iter()
                    .any(|&(a, b)| b + 2 >= from && a <= to + 2)
            })
        };
        let mut gradual: Vec<Option<(usize, f64, f64)>> = vec![None; ns];
        let mut seg_rej: Vec<Option<(usize, f64, f64)>> = vec![None; ns];
        let mut reject = |s: usize, x: (usize, f64, f64)| seg_rej[s] = Some(x);
        let mut emit = |s: usize, (f, change, zz): (usize, f64, f64)| {
            rejected[cuts[s]..cuts[s + 1]].iter_mut().for_each(|x| *x = true);
            out.push(Stretch {
                first_bin: cuts[s],
                end_bin: cuts[s + 1],
                events: start[cuts[s + 1]] - start[cuts[s]],
                removed: true,
                cause: format!("{} (lasting step)", feats[f].name),
                change,
                evidence: zz - bar,
            });
        };
        // only lasting states: a segment of fewer than `min_events` is a short fault, which the stretches find with
        // exact edges; it is neither removed here nor used as the kept state to compare the next one with
        let min_events = (0.05 * start[nb] as f64) as usize;
        // across a rejected segment, a segment is compared with the last kept one only in the features that rejected
        // the segments between: a fault that lasts (a voltage step to the end) keeps the same channels, while a
        // segment beyond a short fault that differs in other channels differs by the slow wander of a run over the gap
        // a gain change is judged on all features of its detector together, so right behind a removed segment all of
        // them are carried on: with one alone, a second step of the same detector could not be judged, and both steps
        // stayed in. Not across a stretch too short to judge: a level that lasts goes on without one, and in a channel
        // that swings through the run every further swing would count as a step
        let alike = |x: usize| (0..p).filter(move |&f| f == x || (feats[x].chan.is_some() && feats[f].chan == feats[x].chan));
        let mut kept = r;
        let mut gap: Vec<usize> = Vec::new();
        let mut before = r;
        for s in r + 1..ns {
            if events(s) < min_events {
                continue;
            }
            let only: Vec<usize> = if before + 1 == s { gap.iter().flat_map(|&x| alike(x)).collect() } else { gap.clone() };
            before = s;
            match differ(kept, s, false, &only) {
                None => {
                    // like the kept state in the gap's channels: the comparison starts again from it
                    kept = s;
                    gap.clear();
                }
                Some(x) if gap.is_empty() && !sudden(x.0, kept, s) => {
                    // it came gradually: the run's own wandering, and the state the next one is compared with
                    gradual[s] = Some(x);
                    kept = s;
                }
                Some(x) => {
                    gap.push(x.0);
                    reject(s, x);
                }
            }
        }
        kept = r;
        before = r;
        gap.clear();
        // the start of a run: while the sample line flushes and the pressure settles, carryover from the last tube, an
        // unsteady stream and a rate that has not settled all sit in the first seconds. A first state holding at most
        // a tenth of the events that differs significantly from the next kept one is removed whatever the size of the
        // change (its share of the events is the cost)
        for s in (0..r).rev() {
            // all its events, the bins set aside as short faults included
            let first = s == 0 && (start[cuts[1]] as f64) <= 0.1 * start[nb] as f64;
            if events(s) < min_events && !first {
                continue;
            }
            let only: Vec<usize> = if s + 1 == before { gap.iter().flat_map(|&x| alike(x)).collect() } else { gap.clone() };
            before = s;
            match differ(kept, s, first, &only) {
                None => {
                    kept = s;
                    gap.clear();
                }
                Some(x) if gap.is_empty() && !sudden(x.0, kept, s) => {
                    // it came gradually: the run's own wandering, and the state the next one is compared with
                    gradual[s] = Some(x);
                    kept = s;
                }
                Some(x) => {
                    gap.push(x.0);
                    reject(s, x);
                }
            }
        }
        // a lasting state runs to an end of the run (a voltage changed and left, a start that had not settled): the
        // states removed are those joined to the first or the last bin through states removed (or too short to
        // judge); a state that differs with kept states on both sides came back, and is a short fault's to judge
        let judged = |s: usize| events(s) >= min_events || (s == 0 && seg_rej[0].is_some());
        for s in 0..ns {
            let Some(x) = seg_rej[s] else { continue };
            let to_end = (s + 1..ns).all(|q| seg_rej[q].is_some() || !judged(q));
            let from_start = (0..s).all(|q| seg_rej[q].is_some() || !judged(q));
            if to_end || from_start {
                emit(s, x);
            }
        }
        for s in 0..ns {
            if let Some((f, change, zz)) = gradual[s] {
                out.push(Stretch {
                    first_bin: cuts[s],
                    end_bin: cuts[s + 1],
                    events: start[cuts[s + 1]] - start[cuts[s]],
                    removed: false,
                    cause: format!("{} ({GRADUAL})", feats[f].name),
                    change,
                    evidence: zz - bar,
                });
            }
        }
        (rejected, out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A run of `n` events at a steady rate with two populations in two fluorescence channels and one scatter channel;
    /// `fault(i, t, &mut [f0, f1, fsc])` may change event i (at time t) in place.
    fn run(n: usize, seed: u64, fault: impl Fn(usize, f64, &mut [f64; 3])) -> (Vec<f64>, [Vec<f64>; 3]) {
        let mut rng = Rng::new(seed);
        let mut gauss = || {
            let (u, v) = (rng.next_f64().max(1e-300), rng.next_f64());
            (-2.0 * u.ln()).sqrt() * (std::f64::consts::TAU * v).cos()
        };
        let (mut t, mut now) = (Vec::with_capacity(n), 0.0);
        let mut ch = [Vec::with_capacity(n), Vec::with_capacity(n), Vec::with_capacity(n)];
        for i in 0..n {
            now += 0.001 * (1.0 + 0.1 * gauss()).max(0.1);
            let pos = i % 3 == 0;
            let mut e = [if pos { 3.0 } else { 0.5 } + 0.3 * gauss(), if pos { 0.5 } else { 2.5 } + 0.3 * gauss(), 4.0 + 0.2 * gauss()];
            fault(i, now, &mut e);
            t.push(now);
            for c in 0..3 {
                ch[c].push(e[c]);
            }
        }
        (t, ch)
    }

    fn clean_of(t: &[f64], ch: &[Vec<f64>; 3], opt: &Options) -> QcResult {
        let chans = [
            Channel { name: "A", values: &ch[0], scatter: false, laser: None },
            Channel { name: "B", values: &ch[1], scatter: false, laser: None },
            Channel { name: "FSC", values: &ch[2], scatter: true, laser: None },
        ];
        clean(Some(t), &chans, opt).unwrap()
    }

    fn removed(r: &QcResult, range: std::ops::Range<usize>) -> f64 {
        let len = range.len().max(1);
        r.keep[range].iter().filter(|k| !**k).count() as f64 / len as f64
    }

    #[test]
    fn a_steady_run_keeps_its_events() {
        for seed in 1..=3 {
            let (t, ch) = run(100_000, seed, |_, _, _| {});
            let r = clean_of(&t, &ch, &Options::default());
            assert!(removed(&r, 0..100_000) < 0.02, "seed {seed}: {:.3} removed", removed(&r, 0..100_000));
        }
    }

    #[test]
    fn a_shift_in_one_channel_is_removed_and_the_rest_kept() {
        let (t, ch) = run(100_000, 7, |i, _, e| {
            if (50_000..60_000).contains(&i) {
                e[0] += 0.8;
            }
        });
        let r = clean_of(&t, &ch, &Options::default());
        assert!(removed(&r, 50_000..60_000) > 0.9, "caught {:.3}", removed(&r, 50_000..60_000));
        let good = (removed(&r, 0..50_000) * 50_000.0 + removed(&r, 60_000..100_000) * 40_000.0) / 90_000.0;
        assert!(good < 0.03, "lost {good:.3} of the good events");
    }

    #[test]
    fn a_clog_is_removed_from_the_event_rate() {
        // the rate falls to a quarter for 3 % of the events, about 11 % of the run's time (a clog lasting more than a
        // fifth of the run's time becomes the baseline: see the module notes)
        let (mut t, ch) = run(100_000, 11, |_, _, _| {});
        let (a, b) = (30_000, 33_000);
        let gap = (t[b] - t[a]) * 3.0;
        for (i, v) in t.iter_mut().enumerate() {
            if i >= a {
                *v += gap * ((i.min(b) - a) as f64 / (b - a) as f64);
            }
        }
        let r = clean_of(&t, &ch, &Options::default());
        assert!(r.rate_checked);
        assert!(removed(&r, a..b) > 0.9, "caught {:.3}", removed(&r, a..b));
        assert!(r.stretches.iter().any(|s| s.removed && s.cause == "event rate"), "{:?}", r.stretches);
    }

    #[test]
    fn kinetic_mode_keeps_a_fluorescence_change_and_reports_it() {
        let (t, ch) = run(100_000, 5, |i, _, e| {
            if (50_000..60_000).contains(&i) {
                e[0] += 0.8;
            }
        });
        let r = clean_of(&t, &ch, &Options { kinetic: true, ..Options::default() });
        assert!(removed(&r, 50_000..60_000) < 0.05, "kinetic mode removed {:.3}: {:?}", removed(&r, 50_000..60_000), r.stretches);
        assert!(r.stretches.iter().any(|s| !s.removed && s.first_bin * r.events_per_bin < 60_000 && s.end_bin * r.events_per_bin > 50_000), "the change is not reported: {:?}", r.stretches);
    }

    #[test]
    fn slow_drift_is_reported_not_removed() {
        let (t, ch) = run(100_000, 9, |i, _, e| e[0] += 0.4 * i as f64 / 100_000.0);
        let r = clean_of(&t, &ch, &Options::default());
        assert!(removed(&r, 0..100_000) < 0.03, "{:.3} removed", removed(&r, 0..100_000));
        assert!(r.drift.iter().any(|d| d.what == "A"), "{:?}", r.drift);
    }

    #[test]
    fn a_gain_step_to_the_end_of_the_run_is_removed() {
        // a detector's voltage changed at 85 % of the run: every signal in B is 1.6x from there on
        let (t, ch) = run(100_000, 11, |i, _, e| {
            if i >= 85_000 {
                e[1] = (1.6 * e[1].sinh()).asinh();
            }
        });
        let r = clean_of(&t, &ch, &Options::default());
        assert!(removed(&r, 85_000..100_000) > 0.9, "caught {:.3}: {:?}", removed(&r, 85_000..100_000), r.stretches);
        assert!(removed(&r, 0..85_000) < 0.03, "lost {:.3}: {:?}", removed(&r, 0..85_000), r.stretches);
    }

    #[test]
    fn a_small_dip_shared_by_a_lasers_channels_is_removed_when_the_laser_is_known() {
        // the laser behind A and B loses 12 % for 5 % of the run: each channel alone moves its bright population by
        // about 0.127 on the arcsinh scale, under the 0.15 a channel's level needs, but the laser's pooled factor is
        // ln 0.88 = -0.128, over the 0.10 a laser's power needs
        let (t, ch) = run(100_000, 17, |i, _, e| {
            if (40_000..45_000).contains(&i) {
                e[0] = (0.88 * e[0].sinh()).asinh();
                e[1] = (0.88 * e[1].sinh()).asinh();
            }
        });
        let opt = Options { laser_effect: 0.10, ..Options::default() };
        let with = |laser: Option<u32>| {
            let chans = [
                Channel { name: "A", values: &ch[0], scatter: false, laser },
                Channel { name: "B", values: &ch[1], scatter: false, laser },
                Channel { name: "FSC", values: &ch[2], scatter: true, laser: None },
            ];
            clean(Some(&t), &chans, &opt).unwrap()
        };
        let known = with(Some(488));
        assert!(removed(&known, 40_000..45_000) > 0.9, "caught {:.3}: {:?}", removed(&known, 40_000..45_000), known.stretches);
        let good = (removed(&known, 0..40_000) * 40_000.0 + removed(&known, 45_000..100_000) * 55_000.0) / 95_000.0;
        assert!(good < 0.03, "lost {good:.3}: {:?}", known.stretches);
        assert!(known.stretches.iter().any(|s| s.removed && s.cause == "488 nm laser"), "{:?}", known.stretches);
        let unknown = with(None);
        assert!(removed(&unknown, 40_000..45_000) < 0.5, "without the laser a 12 % dip is under each channel's size: {:?}", unknown.stretches);
    }

    #[test]
    fn a_short_laser_dip_is_removed_without_the_run_around_it() {
        // the laser behind A and B loses 30 % of its power for 5 % of the run
        let (t, ch) = run(100_000, 13, |i, _, e| {
            if (40_000..45_000).contains(&i) {
                e[0] = (0.7 * e[0].sinh()).asinh();
                e[1] = (0.7 * e[1].sinh()).asinh();
            }
        });
        let r = clean_of(&t, &ch, &Options::default());
        assert!(removed(&r, 40_000..45_000) > 0.9, "caught {:.3}", removed(&r, 40_000..45_000));
        let good = (removed(&r, 0..40_000) * 40_000.0 + removed(&r, 45_000..100_000) * 55_000.0) / 95_000.0;
        assert!(good < 0.03, "lost {good:.3}: {:?}", r.stretches);
    }

    #[test]
    fn a_gain_that_changes_twice_is_removed_from_the_first_step_on() {
        // the voltage of B changed at 70 % and again at 85 % of the run
        for seed in 11..=16 {
            let (t, ch) = run(100_000, seed, |i, _, e| {
                let g = if i >= 85_000 { 1.7 } else if i >= 70_000 { 1.3 } else { 1.0 };
                e[1] = (g * e[1].sinh()).asinh();
            });
            let r = clean_of(&t, &ch, &Options::default());
            assert!(removed(&r, 70_000..85_000) > 0.9 && removed(&r, 85_000..100_000) > 0.9, "seed {seed}: {:?}", r.stretches);
        }
    }

    #[test]
    fn a_channel_that_swings_through_the_run_is_not_cut_swing_by_swing() {
        // B goes up and down: a swing at either end may pass for a lasting step, a second one behind it may not
        for (n, swings, seed) in (1..=6).map(|s| (30_000, 6.0, s)).chain([2, 4, 12].map(|s| (100_000, 3.0, s))) {
            let (t, ch) = run(n, seed, |i, _, e| {
                e[1] = 0.6 * (i as f64 / n as f64 * swings * std::f64::consts::TAU).sin() + 0.5 * (e[1] - 1.8);
            });
            let r = clean_of(&t, &ch, &Options::default());
            let last = r.stretches.iter().map(|s| s.end_bin).max().unwrap_or(0);
            let steps: Vec<_> = r.stretches.iter().filter(|s| s.removed && s.cause.contains("lasting")).collect();
            let early = steps.iter().filter(|s| s.first_bin + s.end_bin < last).count();
            assert!(early < 2 && steps.len() - early < 2, "{n} events, seed {seed}: {steps:?}");
        }
    }

    #[test]
    fn a_gradual_swing_is_reported_and_kept_and_a_step_on_it_still_goes() {
        // B swings twice over the run; the cells stay good
        let swing = |i: usize| 0.3 * (i as f64 / 30_000.0 * 2.0 * std::f64::consts::TAU).sin();
        let (mut lost, mut said, mut caught) = (0.0, 0, 0.0);
        for seed in 1..=10 {
            let (t, ch) = run(30_000, seed, |i, _, e| e[1] += swing(i));
            let r = clean_of(&t, &ch, &Options::default());
            lost += removed(&r, 0..30_000) / 10.0;
            said += r.stretches.iter().any(|s| !s.removed && s.cause.contains(GRADUAL)) as usize;
            // the same run with its voltage changed at 80 %
            let (t, ch) = run(30_000, seed, |i, _, e| {
                let g = if i >= 24_000 { 1.6 } else { 1.0 };
                e[1] = (g * e[1].sinh()).asinh() + swing(i);
            });
            caught += removed(&clean_of(&t, &ch, &Options::default()), 24_000..30_000) / 10.0;
            // without the second witness swings were cut out
            let old = clean_of(&t, &ch, &Options { sudden: false, ..Default::default() });
            assert!(old.stretches.iter().all(|s| !s.cause.contains(GRADUAL)));
        }
        assert!(lost < 0.05 && said >= 5 && caught > 0.8, "lost {lost:.3}, reported in {said} of 10, step caught {caught:.3}");
    }
}
