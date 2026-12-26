//! Acquisition QC in the manner of flowAI (Monaco et al., "flowAI: automatic and interactive anomaly discerning
//! tools for flow cytometry data", Bioinformatics 32:2473-2480, 2016), written from the paper. Three checks, each
//! giving a keep mask over the events in acquisition order:
//!
//! 1. [`flow_rate`]: the run is cut into time bins (`second_fraction` s) and the events per bin are the flow rate.
//!    The rate is split into trend and cycle by the Christiano-Fitzgerald band-pass filter (Christiano &
//!    Fitzgerald, Int. Econ. Rev. 44:435, 2003; random-walk, asymmetric, full-sample form). The paper's penalised
//!    rate `y + |c|` above the median and `y - |c|` below it is tested by the generalized ESD test (Rosner 1983) with
//!    the paper's statistic `|y.pen - median(y)| / MAD(y)`, and the events of the bins it flags are removed.
//! 2. [`signal`]: events are cut into bins of equal count (500, or fewer so that there are at least 100 bins), each
//!    fluorescence channel's bin medians form a series, and binary segmentation for a change in mean and variance
//!    (the paper's method) finds at most `max_cpts` changepoints per channel whose cost drop exceeds `penalty`.
//!    "The longest region that does not contain changepoints in any of the channels" is kept.
//! 3. [`dynamic_range`]: events at a channel's upper limit, scatter below 0, and fluorescence below the
//!    Iglewicz-Hoaglin threshold of that channel's negative values (`median - 3.5 MAD / 0.6745`) are removed.
//!
//! The paper leaves open the filter's band, the signal check's bin size and penalty, and the ESD's outlier cap.
//! flowAI's documented defaults give 0.1 s, alpha 0.01 and three changepoints. The rest was chosen here and checked
//! against R flowAI 1.36 run as a program on the same events (2026-12-08; 4 real files, 6 with a shifted channel,
//! 3 with a clog):
//! - signal check: the penalty is 300, not flowAI's 500. With the mean-and-variance cost a split of `m` bins
//!   gains at most about `m ln(variance ratio)`, and at 500 a 1.5-unit shift over a tenth of a 100-bin run was
//!   missed. At 300 every injected shift was found and no stable file lost an event; at 100-150 stable stretches
//!   were cut. R matched on files under about 262,000 events (kappa 0.99); above that R cut at the middle of the run
//!   whether or not anything changed there, which this does not do.
//! - flow rate: clogs caught 99-100 % (R 81-99 %). On a steady simulated run the paper's statistic flags about
//!   3 % of the events (counting noise widened by its cycle). Elsewhere R also flags the first and last ~4 s of every run
//!   (an end effect of its filter) and more single bins.
//! - dynamic range: 99.5-99.96 % of events judged alike.

use crate::changepoint::{binseg, diff_sigma, pelt, Cost, Penalty};
use crate::distrib::t_ppf;
use crate::esd::generalized_esd;
use crate::stats;

#[derive(Debug, Clone, Copy)]
pub struct RateOptions {
    /// Width of a time bin in seconds.
    pub second_fraction: f64,
    /// Significance of the generalized ESD test.
    pub alpha: f64,
    /// At most this share of the bins can be flagged.
    pub max_outlier_share: f64,
    /// Christiano-Fitzgerald pass band, in bins (periods from `cf_low` to `cf_high` are the cycle).
    pub cf_low: f64,
    pub cf_high: f64,
}

impl Default for RateOptions {
    fn default() -> Self {
        Self { second_fraction: 0.1, alpha: 0.01, max_outlier_share: 0.5, cf_low: 2.0, cf_high: 40.0 }
    }
}

#[derive(Debug, Clone)]
pub struct RateResult {
    pub keep: Vec<bool>,
    /// Events per time bin, the flow rate (per `second_fraction`).
    pub rate: Vec<f64>,
    /// The CF trend of the rate.
    pub trend: Vec<f64>,
    pub flagged_bins: Vec<bool>,
}

/// The flow-rate check. `time` is the Time channel in acquisition order, `timestep` its unit in seconds ($TIMESTEP).
pub fn flow_rate(time: &[f64], timestep: f64, opt: &RateOptions) -> Result<RateResult, String> {
    if !(timestep > 0.0 && timestep.is_finite()) {
        return Err("the time step must be a positive number of seconds".into());
    }
    if !(opt.second_fraction > 0.0) {
        return Err("the time bin must be a positive number of seconds".into());
    }
    if time.iter().any(|t| !t.is_finite()) {
        return Err("the Time channel holds a value that is not a finite number".into());
    }
    if time.windows(2).any(|w| w[1] < w[0]) {
        return Err("the events are not in acquisition order (Time decreases)".into());
    }
    let (t0, t1) = match (time.first(), time.last()) {
        (Some(&a), Some(&b)) => (a, b),
        _ => return Err("no events".into()),
    };
    let width = opt.second_fraction / timestep;
    let n_bins = bin_count(t0, t1, width)?;
    let bin_of: Vec<usize> = time.iter().map(|t| (((t - t0) / width).floor() as usize).min(n_bins - 1)).collect();
    let mut rate = vec![0.0; n_bins];
    for &b in &bin_of {
        rate[b] += 1.0;
    }
    let mut flagged_bins = vec![false; n_bins];
    if n_bins < 8 {
        // "0 % removed" would read as "looked at and found clean"
        return Err(format!("the run is too short: {n_bins} time bin(s), and at least 8 are needed"));
    }
    if !(opt.cf_low > 0.0 && opt.cf_high > opt.cf_low) {
        return Err("the pass band needs 0 < shortest period < longest period".into());
    }
    let cycle = cf_filter(&rate, opt.cf_low, opt.cf_high);
    let trend: Vec<f64> = rate.iter().zip(&cycle).map(|(y, c)| y - c).collect();
    let med = stats::median(&rate);
    let pen: Vec<f64> = rate.iter().zip(&cycle).map(|(y, c)| if *y >= med { y + c.abs() } else { y - c.abs() }).collect();
    let cap = ((n_bins as f64) * opt.max_outlier_share) as usize;
    // the paper's statistic: R_i = max |y.pen - median(y)| / MAD(y), centre and scale from the rate itself, so
    // the penalty widens a bin's deviation instead of the yardstick; Rosner's critical values
    let scale = 1.4826 * stats::mad(&rate);
    if scale > 0.0 {
        let mut dev: Vec<(f64, usize)> = pen.iter().enumerate().map(|(i, p)| ((p - med).abs() / scale, i)).collect();
        dev.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        let nf = n_bins as f64;
        let mut found = 0;
        for (k, &(ri, _)) in dev.iter().enumerate().take(cap.min(n_bins.saturating_sub(3))) {
            let fi = (k + 1) as f64;
            let t = t_ppf(1.0 - opt.alpha / (2.0 * (nf - fi + 1.0)), nf - fi - 1.0);
            let lambda = (nf - fi) * t / ((nf - fi - 1.0 + t * t) * (nf - fi + 1.0)).sqrt();
            if ri > lambda {
                found = k + 1;
            }
        }
        for &(_, i) in &dev[..found] {
            flagged_bins[i] = true;
        }
    } else {
        // a perfectly even rate: any bin off it is flagged by the robust ESD on the penalised rate
        for i in generalized_esd(&pen, opt.alpha, cap, true) {
            flagged_bins[i] = true;
        }
    }
    let keep = bin_of.iter().map(|&b| !flagged_bins[b]).collect();
    Ok(RateResult { keep, rate, trend, flagged_bins })
}

/// The most time bins a run is looked at in (at a tenth of a second: almost three hours).
const MAX_BINS: usize = 100_000;

/// Time bins of `width` from `t0` to `t1`. A damaged Time channel or `$TIMESTEP` can ask for billions.
fn bin_count(t0: f64, t1: f64, width: f64) -> Result<usize, String> {
    let bins = ((t1 - t0) / width).floor() + 1.0;
    if !(bins <= MAX_BINS as f64) {
        return Err(format!("the Time channel spans {bins:.0} time bins, more than {MAX_BINS}: the times or $TIMESTEP look damaged"));
    }
    Ok((bins as usize).max(1))
}

/// The cycle component of the Christiano-Fitzgerald band-pass filter (random-walk, asymmetric, full sample) for
/// periods `low..high` (in samples). The series' drift (the line through its ends) is removed first.
pub fn cf_filter(y: &[f64], low: f64, high: f64) -> Vec<f64> {
    let n = y.len();
    if n < 3 {
        return vec![0.0; n];
    }
    let drift = (y[n - 1] - y[0]) / (n - 1) as f64;
    let x: Vec<f64> = y.iter().enumerate().map(|(i, v)| v - drift * i as f64).collect();
    let (a, b) = (2.0 * std::f64::consts::PI / high, 2.0 * std::f64::consts::PI / low);
    let bw: Vec<f64> = (0..n).map(|j| if j == 0 { (b - a) / std::f64::consts::PI } else { ((j as f64 * b).sin() - (j as f64 * a).sin()) / (std::f64::consts::PI * j as f64) }).collect();
    // cumulative sums of the weights give the end weights that make every row sum to zero
    let mut cum = vec![0.0; n + 1];
    for j in 0..n {
        cum[j + 1] = cum[j] + bw[j];
    }
    (0..n)
        .map(|t| {
            // m values follow t: B_1..B_{m-1} on the inner ones and -B_0/2 - sum B_1..B_{m-1} on the last (at m = 0
            // the last is x[t] itself), so that every row's weights sum to zero
            let inner = |m: usize| if m >= 1 { cum[m] - cum[1] } else { 0.0 };
            let mut c = bw[0] * x[t];
            let after = n - 1 - t;
            for j in 1..after {
                c += bw[j] * x[t + j];
            }
            c += (-0.5 * bw[0] - inner(after)) * x[n - 1];
            for j in 1..t {
                c += bw[j] * x[t - j];
            }
            c += (-0.5 * bw[0] - inner(t)) * x[0];
            c
        })
        .collect()
}

#[derive(Debug, Clone, Copy)]
pub struct SignalOptions {
    /// Events per bin, at most (fewer when the run would give fewer than `min_bins` bins).
    pub bin_events: usize,
    /// Bins the run is cut into, at least.
    pub min_bins: usize,
    /// Smallest cost drop (twice the Gaussian log-likelihood gain) that makes a changepoint.
    pub penalty: f64,
    /// At most this many changepoints per channel.
    pub max_cpts: usize,
}

impl Default for SignalOptions {
    fn default() -> Self {
        Self { bin_events: 500, min_bins: 100, penalty: 300.0, max_cpts: 3 }
    }
}

#[derive(Debug, Clone)]
pub struct SignalResult {
    pub keep: Vec<bool>,
    pub bin_events: usize,
    /// Changepoints per channel, as bin indices (a changepoint `k` starts a new segment at bin `k`).
    pub changepoints: Vec<Vec<usize>>,
    /// The bins kept, `start..end`.
    pub kept_bins: (usize, usize),
    pub n_bins: usize,
}

/// The signal-acquisition check over fluorescence channels (each a vector in acquisition order, all the same length).
pub fn signal(channels: &[Vec<f64>], opt: &SignalOptions) -> Result<SignalResult, String> {
    let n = channels.first().map_or(0, |c| c.len());
    if channels.iter().any(|c| c.len() != n) {
        return Err("the channels differ in length".into());
    }
    if opt.bin_events < 2 {
        return Err("a bin needs at least 2 events".into());
    }
    if !(opt.penalty.is_finite() && opt.penalty >= 0.0) {
        return Err("the penalty must be a non-negative number".into());
    }
    let size = opt.bin_events.min(n.div_ceil(opt.min_bins.max(1))).max(2);
    let n_bins = n / size;
    if n_bins < 4 {
        return Err(format!("too few events: {n_bins} bin(s), and at least 4 are needed"));
    }
    let bin_of = |i: usize| (i / size).min(n_bins.saturating_sub(1));
    let mut changepoints = Vec::with_capacity(channels.len());
    for ch in channels {
        let med: Vec<f64> = (0..n_bins)
            .map(|k| {
                let end = if k + 1 == n_bins { n } else { (k + 1) * size };
                let v: Vec<f64> = ch[k * size..end].iter().copied().filter(|x| x.is_finite()).collect();
                if v.is_empty() { f64::NAN } else { stats::median(&v) }
            })
            .collect();
        if med.iter().any(|m| !m.is_finite()) {
            return Err("a bin holds no finite value".into());
        }
        changepoints.push(binseg(&med, Cost::MeanVar, Penalty::Manual(opt.penalty), 2, opt.max_cpts)?);
    }
    // the longest stretch of bins with no changepoint in any channel (ties: the earliest)
    let mut cuts: Vec<usize> = changepoints.iter().flatten().copied().collect();
    cuts.push(0);
    cuts.push(n_bins);
    cuts.sort_unstable();
    cuts.dedup();
    let kept_bins = cuts.windows(2).map(|w| (w[0], w[1])).max_by(|p, q| (p.1 - p.0).cmp(&(q.1 - q.0)).then(q.0.cmp(&p.0))).unwrap_or((0, n_bins));
    let keep = (0..n).map(|i| n_bins == 0 || (kept_bins.0..kept_bins.1).contains(&bin_of(i))).collect();
    Ok(SignalResult { keep, bin_events: size, changepoints, kept_bins, n_bins })
}

/// One channel for the dynamic-range check.
pub struct RangeChannel<'a> {
    pub values: &'a [f64],
    /// A scatter channel (negative values removed) rather than fluorescence (negative outliers removed).
    pub scatter: bool,
    /// The channel's upper limit ($PnR); events at or above it are removed.
    pub upper: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct RangeResult {
    pub keep: Vec<bool>,
    /// Per channel: events removed at the upper limit, events removed at the low end.
    pub removed: Vec<(usize, usize)>,
}

/// The dynamic-range check, both limits.
pub fn dynamic_range(channels: &[RangeChannel]) -> Result<RangeResult, String> {
    let n = channels.first().map_or(0, |c| c.values.len());
    if channels.iter().any(|c| c.values.len() != n) {
        return Err("the channels differ in length".into());
    }
    let mut keep = vec![true; n];
    let mut removed = Vec::with_capacity(channels.len());
    for c in channels {
        let mut up = 0;
        if let Some(u) = c.upper {
            for (i, v) in c.values.iter().enumerate() {
                if *v >= u {
                    up += 1;
                    keep[i] = false;
                }
            }
        }
        let low_cut = if c.scatter {
            Some(0.0)
        } else {
            let neg: Vec<f64> = c.values.iter().copied().filter(|v| *v < 0.0).collect();
            (neg.len() >= 3).then(|| {
                let m = stats::median(&neg);
                m - 3.5 * stats::mad(&neg) / 0.6745
            })
        };
        let mut low = 0;
        if let Some(cut) = low_cut {
            for (i, v) in c.values.iter().enumerate() {
                if *v < cut {
                    low += 1;
                    keep[i] = false;
                }
            }
        }
        removed.push((up, low));
    }
    Ok(RangeResult { keep, removed })
}

/// Options of the StreamFLOW variants ([`flow_rate_steps`], [`signal_steps`]).
#[derive(Debug, Clone, Copy)]
pub struct StepOptions {
    /// Width of a flow-rate time bin in seconds.
    pub second_fraction: f64,
    /// A flow-rate stretch is removed when its rate is this far (a share) from the run's typical rate.
    pub rate_change: f64,
    /// Events per signal bin, at most, and bins the run is cut into, at least (as [`SignalOptions`]).
    pub bin_events: usize,
    pub min_bins: usize,
    /// A signal stretch is removed when its level is this far (arcsinh units) from the channel's typical level.
    pub signal_change: f64,
}

impl Default for StepOptions {
    fn default() -> Self {
        Self { second_fraction: 0.1, rate_change: 0.25, bin_events: 500, min_bins: 100, signal_change: 0.2 }
    }
}

/// StreamFLOW variant of the flow-rate check (not the paper's rule). The events per time bin are put on a
/// variance-stabilised scale (Anscombe: `2 sqrt(count + 3/8)`, about unit variance for Poisson counts), PELT with
/// the MBIC penalty finds where the rate steps, and a stretch is removed only when its mean rate differs from the
/// run's typical rate (the median bin) by `rate_change` or more. A clog or a burst is a step down or up and goes;
/// the slow wander of a normal run (a few percent) is never removed, and nothing is removed for counting noise alone.
/// The first and last bin (usually partial) are judged with their neighbours, never alone.
pub fn flow_rate_steps(time: &[f64], timestep: f64, opt: &StepOptions) -> Result<RateResult, String> {
    if !(timestep > 0.0 && timestep.is_finite()) || !(opt.second_fraction > 0.0) {
        return Err("the time step and the bin width must be positive numbers of seconds".into());
    }
    if time.iter().any(|t| !t.is_finite()) {
        return Err("the Time channel holds a value that is not a finite number".into());
    }
    if time.windows(2).any(|w| w[1] < w[0]) {
        return Err("the events are not in acquisition order (Time decreases)".into());
    }
    let (t0, t1) = match (time.first(), time.last()) {
        (Some(&a), Some(&b)) => (a, b),
        _ => return Err("no events".into()),
    };
    let width = opt.second_fraction / timestep;
    let n_bins = bin_count(t0, t1, width)?;
    let bin_of: Vec<usize> = time.iter().map(|t| (((t - t0) / width).floor() as usize).min(n_bins - 1)).collect();
    let mut rate = vec![0.0; n_bins];
    for &b in &bin_of {
        rate[b] += 1.0;
    }
    let mut flagged_bins = vec![false; n_bins];
    if n_bins < 8 {
        // "0 % removed" would read as "looked at and found clean"
        return Err(format!("the run is too short: {n_bins} time bin(s), and at least 8 are needed"));
    }
    // the inner bins; the partial first and last bins take their neighbour's verdict
    let inner = &rate[1..n_bins - 1];
    let z: Vec<f64> = inner.iter().map(|c: &f64| 2.0 * (c + 0.375).sqrt()).collect();
    let cps = pelt(&z, Cost::MeanSigma(1.0), Penalty::Mbic, 1)?;
    let typical = stats::median(inner);
    let mut trend = rate.clone();
    let mut bounds = vec![0];
    bounds.extend(cps);
    bounds.push(inner.len());
    for w in bounds.windows(2) {
        let m = stats::mean(&inner[w[0]..w[1]]);
        trend[w[0] + 1..w[1] + 1].iter_mut().for_each(|t| *t = m);
        if typical > 0.0 && (m / typical - 1.0).abs() >= opt.rate_change {
            flagged_bins[w[0] + 1..w[1] + 1].iter_mut().for_each(|f| *f = true);
        }
    }
    flagged_bins[0] = flagged_bins[1];
    flagged_bins[n_bins - 1] = flagged_bins[n_bins - 2];
    let keep = bin_of.iter().map(|&b| !flagged_bins[b]).collect();
    Ok(RateResult { keep, rate, trend, flagged_bins })
}

/// StreamFLOW variant of the signal check (not the paper's rule). Bins as [`signal`], but each bin's level is its
/// 5 % trimmed mean: a bin median jumps between two populations of about equal size (it sits in the gap between
/// them), which made whole stable channels look unstable. Per channel, PELT (change in mean, the noise scale
/// estimated from the bin-to-bin differences, MBIC penalty) splits the bin levels into
/// stretches, and a stretch is removed when its level differs from the channel's typical level (the median bin) by
/// `signal_change` or more. Only the stretches that moved go, however many there are and wherever they lie; the
/// paper's rule keeps the single longest stretch without a changepoint and so also drops the good run on the far
/// side of a fault, and a gradual drift smaller than `signal_change` is left alone. `kept_bins` is the longest kept
/// stretch; `changepoints` per channel are the stretch starts.
pub fn signal_steps(channels: &[Vec<f64>], opt: &StepOptions) -> Result<SignalResult, String> {
    let n = channels.first().map_or(0, |c| c.len());
    if channels.iter().any(|c| c.len() != n) {
        return Err("the channels differ in length".into());
    }
    if opt.bin_events < 2 {
        return Err("a bin needs at least 2 events".into());
    }
    let size = opt.bin_events.min(n.div_ceil(opt.min_bins.max(1))).max(2);
    let n_bins = n / size;
    if n_bins < 4 {
        return Err(format!("too few events: {n_bins} bin(s), and at least 4 are needed"));
    }
    let bin_of = |i: usize| (i / size).min(n_bins.saturating_sub(1));
    let mut bad = vec![false; n_bins];
    let mut changepoints = Vec::with_capacity(channels.len());
    for ch in channels {
        let med: Vec<f64> = (0..n_bins)
            .map(|k| {
                let end = if k + 1 == n_bins { n } else { (k + 1) * size };
                let mut v: Vec<f64> = ch[k * size..end].iter().copied().filter(|x| x.is_finite()).collect();
                trimmed_mean(&mut v, 0.05)
            })
            .collect();
        if med.iter().any(|m| !m.is_finite()) {
            return Err("a bin holds no finite value".into());
        }
        let cps = pelt(&med, Cost::MeanSigma(diff_sigma(&med)), Penalty::Mbic, 1)?;
        let typical = stats::median(&med);
        let mut bounds = vec![0];
        bounds.extend(cps.iter().copied());
        bounds.push(n_bins);
        for w in bounds.windows(2) {
            if (stats::mean(&med[w[0]..w[1]]) - typical).abs() >= opt.signal_change {
                bad[w[0]..w[1]].iter_mut().for_each(|b| *b = true);
            }
        }
        changepoints.push(cps);
    }
    let mut kept_bins = (0, 0);
    let mut k = 0;
    while k < n_bins {
        let a = k;
        while k < n_bins && !bad[k] {
            k += 1;
        }
        if k - a > kept_bins.1 - kept_bins.0 {
            kept_bins = (a, k);
        }
        k += 1;
    }
    let keep = (0..n).map(|i| n_bins == 0 || !bad[bin_of(i)]).collect();
    Ok(SignalResult { keep, bin_events: size, changepoints, kept_bins, n_bins })
}

/// Mean of the values left after dropping `trim` of them at each end (NaN for none); sorts `v`.
fn trimmed_mean(v: &mut [f64], trim: f64) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    v.sort_by(f64::total_cmp);
    let k = ((v.len() as f64) * trim).floor() as usize;
    let mid = &v[k..v.len() - k];
    if mid.is_empty() { stats::median(v) } else { stats::mean(mid) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    fn normal(r: &mut Rng) -> f64 {
        let (u, v) = (r.next_f64().max(1e-300), r.next_f64());
        (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
    }

    #[test]
    fn the_cf_filter_passes_its_band_and_drops_the_trend() {
        let n = 400;
        let slow: Vec<f64> = (0..n).map(|i| 5.0 + 0.02 * i as f64 + (i as f64 * 2.0 * std::f64::consts::PI / 200.0).sin()).collect();
        let fast: Vec<f64> = (0..n).map(|i| (i as f64 * 2.0 * std::f64::consts::PI / 10.0).sin()).collect();
        let sum: Vec<f64> = slow.iter().zip(&fast).map(|(a, b)| a + b).collect();
        let c = cf_filter(&sum, 2.0, 40.0);
        // in the middle the cycle is the fast wave
        let err = (100..300).map(|i| (c[i] - fast[i]).abs()).fold(0.0, f64::max);
        assert!(err < 0.15, "cycle differs from the period-10 wave by {err}");
    }

    #[test]
    fn a_clog_in_the_flow_rate_is_flagged_and_a_steady_run_is_not() {
        let mut r = Rng::new(4);
        // 60 s at about 2,000 events/s, timestep 0.01 s; a clog 30-33 s drops the rate to a fifth
        let mut t = Vec::new();
        let mut now = 0.0;
        while now < 6000.0 {
            let rate = if (3000.0..3300.0).contains(&now) { 4.0 } else { 20.0 }; // events per time unit
            now += -(r.next_f64().max(1e-12)).ln() / rate;
            t.push(now.floor());
        }
        let res = flow_rate(&t, 0.01, &RateOptions::default()).unwrap();
        let clog: Vec<usize> = (0..t.len()).filter(|&i| (3010.0..3290.0).contains(&t[i])).collect();
        let caught = clog.iter().filter(|&&i| !res.keep[i]).count() as f64 / clog.len() as f64;
        let elsewhere = (0..t.len()).filter(|&i| !(2900.0..3400.0).contains(&t[i]) && !res.keep[i]).count() as f64 / t.len() as f64;
        assert!(caught > 0.9, "only {:.0} % of the clog removed", 100.0 * caught);
        // the paper's statistic widens each bin by its cycle but keeps the rate's own MAD as the yardstick, so a
        // few bins of pure counting noise cross it too (2.7 % here; R flowAI removes 2-4 % of real runs the same way)
        assert!(elsewhere < 0.04, "{:.1} % removed away from the clog", 100.0 * elsewhere);
        assert!(flow_rate(&[2.0, 1.0], 0.01, &RateOptions::default()).is_err());
    }

    #[test]
    fn the_signal_check_keeps_the_longest_stretch_free_of_changepoints() {
        let mut r = Rng::new(8);
        let n = 100_000;
        // channel 1 shifts during events 30,000-40,000; channel 0 stays
        let ch: Vec<Vec<f64>> = (0..2)
            .map(|c| (0..n).map(|i| 2.0 + if c == 1 && (30_000..40_000).contains(&i) { 1.0 } else { 0.0 } + 0.5 * normal(&mut r)).collect())
            .collect();
        let s = signal(&ch, &SignalOptions::default()).unwrap();
        assert!(s.changepoints[0].is_empty(), "{:?}", s.changepoints);
        assert_eq!(s.changepoints[1], vec![60, 80]);
        assert_eq!(s.kept_bins, (80, 200));
        assert!((0..40_000).all(|i| !s.keep[i]) && (40_000..n).all(|i| s.keep[i]));
        let steady = signal(&ch[..1], &SignalOptions::default()).unwrap();
        assert!(steady.keep.iter().all(|&k| k));
    }

    #[test]
    fn the_dynamic_range_check_removes_the_limits() {
        let fl = vec![100.0, 50.0, -5.0, -6.0, -4.0, -5.5, -300.0, 262_143.0];
        let sc = vec![10.0, 10.0, 10.0, -1.0, 10.0, 10.0, 10.0, 10.0];
        let r = dynamic_range(&[
            RangeChannel { values: &fl, scatter: false, upper: Some(262_143.0) },
            RangeChannel { values: &sc, scatter: true, upper: None },
        ])
        .unwrap();
        assert_eq!(r.keep, vec![true, true, true, false, true, true, false, false]);
        assert_eq!(r.removed, vec![(1, 1), (0, 1)]);
    }

    /// Poisson arrivals at `rate(t)` events per second over `secs` seconds (time in seconds).
    fn arrivals(r: &mut Rng, secs: f64, rate: impl Fn(f64) -> f64, top: f64) -> Vec<f64> {
        let mut t = Vec::new();
        let mut now = 0.0;
        while now < secs {
            now += -(r.next_f64().max(1e-12)).ln() / top;
            if r.next_f64() < rate(now) / top {
                t.push(now);
            }
        }
        t
    }

    #[test]
    fn the_step_rate_check_leaves_normal_wander_and_takes_a_clog_and_a_burst() {
        let mut r = Rng::new(41);
        // 120 s at about 1,000 events/s wandering +-10 % over a minute: nothing to remove (the paper's test flags some)
        let wander = |t: f64| 1000.0 * (1.0 + 0.1 * (t * std::f64::consts::TAU / 60.0).sin());
        let t = arrivals(&mut r, 120.0, wander, 1200.0);
        let steps = flow_rate_steps(&t, 1.0, &StepOptions::default()).unwrap();
        assert!(steps.keep.iter().all(|k| *k), "{} removed", steps.keep.iter().filter(|k| !**k).count());
        assert!(flow_rate(&t, 1.0, &RateOptions::default()).unwrap().keep.iter().any(|k| !*k), "the paper's test flags normal wander");
        // a clog (40-43 s at half the rate) and a burst (80-80.3 s at 4x)
        let fault = |t: f64| if (40.0..43.0).contains(&t) { 500.0 } else if (80.0..80.3).contains(&t) { 4000.0 } else { wander(t) };
        let t = arrivals(&mut r, 120.0, fault, 4000.0);
        let k = flow_rate_steps(&t, 1.0, &StepOptions::default()).unwrap().keep;
        let gone = |a: f64, b: f64| t.iter().zip(&k).filter(|(x, _)| (a..b).contains(*x)).filter(|(_, k)| !**k).count() as f64 / t.iter().filter(|x| (a..b).contains(*x)).count() as f64;
        assert!(gone(40.2, 42.8) > 0.95 && gone(80.0, 80.3) > 0.9, "clog {:.2}, burst {:.2}", gone(40.2, 42.8), gone(80.0, 80.3));
        assert!(gone(0.0, 39.0) + gone(44.0, 79.0) + gone(82.0, 120.0) < 0.01, "only the faults go");
    }

    #[test]
    fn the_step_signal_check_removes_only_what_moved() {
        let mut r = Rng::new(42);
        let n = 100_000;
        // channel 0: half the cells at 0.5, half at 4 (its median sits in the gap); channel 1 moves +0.6 over
        // 20-25 % and 70-75 % of the run; channel 2 drifts down 0.1 over the run (harmless)
        let a: Vec<f64> = (0..n).map(|_| if r.next_f64() < 0.5 { 0.5 } else { 4.0 } + 0.35 * normal(&mut r)).collect();
        let bad = |i: usize| (20_000..25_000).contains(&i) || (70_000..75_000).contains(&i);
        let b: Vec<f64> = (0..n).map(|i| 3.0 + if bad(i) { 0.6 } else { 0.0 } + 0.35 * normal(&mut r)).collect();
        let c: Vec<f64> = (0..n).map(|i| 2.0 - 0.1 * i as f64 / n as f64 + 0.35 * normal(&mut r)).collect();
        let ch = [a, b, c];
        let s = signal_steps(&ch, &StepOptions::default()).unwrap();
        let wrong = (0..n).filter(|&i| s.keep[i] == bad(i)).count();
        assert!(wrong <= 1_000, "{wrong} events judged wrongly; changepoints {:?}", s.changepoints);

    }

    #[test]
    fn a_run_too_short_to_check_is_not_called_clean() {
        let t: Vec<f64> = (0..200).map(|i| i as f64 * 0.001).collect();
        for r in [flow_rate(&t, 1.0, &RateOptions::default()), flow_rate_steps(&t, 1.0, &StepOptions::default())] {
            assert!(r.unwrap_err().contains("too short"));
        }
        let v = vec![vec![1.0, 2.0, 3.0]];
        assert!(signal(&v, &SignalOptions::default()).unwrap_err().contains("too few events"));
        assert!(signal_steps(&v, &StepOptions::default()).unwrap_err().contains("too few events"));
    }
}
