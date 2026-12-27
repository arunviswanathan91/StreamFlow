//! Acquisition QC in the manner of flowClean (Fletez-Brant et al., "flowClean: Automated identification and
//! removal of fluorescence anomalies in flow cytometry data", Cytometry A 89:461-471, 2016), written from the paper.
//!
//! The run (events in acquisition order) is cut into `bins` bins of equal event count. Each marker is split at its
//! median over the whole file into low and high, and each event's combination of lows and highs is its phenotype;
//! phenotypes with more than `n_cell_cutoff` events are tracked (at least `min_phenotypes` are needed). Per bin
//! the tracked phenotypes' shares form a composition, zeros are replaced multiplicatively (half an event's share;
//! the paper's "modified Aitchison" replacement, whose constants it does not give) and the composition goes through
//! the centred log-ratio. Each bin's composition is summarised by the paper's positive-part norm
//! `(sum over z > 0 of z^p)^(1/p)`, `p` the number of positive parts. Changes in the mean of that series are found by
//! PELT with the MBIC penalty (the paper names the changepoint package's mean test with its defaults); the
//! segment covering the most bins is the reference, and bins in segments whose mean exceeds `fc_max` times the
//! reference's are bad.
//!
//! The paper's Poisson check for bins with too few events is not done (its formula is under-specified). When fewer
//! than `min_phenotypes` phenotypes qualify the file is refused; the R package then tries other percentile splits,
//! which the paper does not specify.
//!
//! Checked against R flowClean 1.x run as a program on the same events (2026-12-08; 4 real files, 6 with one channel
//! shifted over a tenth of the run, 3 with a clog): on the 7 files without a shift both removed nothing (one of them
//! 18 markers, refused here for too few phenotypes). Of the 5 shifted files run here every shift was removed whole
//! with nothing else; R removed 1 of the 6. With the noise SD fixed at 1 (the changepoint package's default mean
//! test on unscaled data) only 1 of 5 was found, so the SD is estimated from the series by default.

use crate::changepoint::{pelt, Cost, Penalty};
use crate::stats;
use std::collections::HashMap;

#[derive(Debug, Clone, Copy)]
pub struct Options {
    pub bins: usize,
    pub n_cell_cutoff: usize,
    pub min_phenotypes: usize,
    pub fc_max: f64,
    /// The noise SD of the norm series for the changepoint cost; `None` estimates it from the series (robustly).
    pub sigma: Option<f64>,
    /// StreamFLOW variant (not the paper's rule): a segment is judged against the run's typical level (the median
    /// of the bins' norms) instead of the longest segment's. On a run with a slow, harmless drift the longest segment
    /// can lie at one end, and the far end then reads as a change; the median sits in the middle of the run.
    /// `false` takes the longest segment, as the paper does.
    pub median_reference: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self { bins: 100, n_cell_cutoff: 500, min_phenotypes: 5, fc_max: 1.3, sigma: None, median_reference: true }
    }
}

#[derive(Debug, Clone)]
pub struct Cleaned {
    pub keep: Vec<bool>,
    pub phenotypes: usize,
    /// Per bin: the positive-part norm of the CLR composition.
    pub norm: Vec<f64>,
    /// Changepoints of `norm` (bin indices starting a new segment).
    pub changepoints: Vec<usize>,
    pub reference_level: f64,
    pub bad_bins: Vec<bool>,
}

impl Cleaned {
    pub fn removed_pct(&self) -> f64 {
        100.0 * self.keep.iter().filter(|k| !**k).count() as f64 / self.keep.len().max(1) as f64
    }
}

/// `(sum over z > 0 of z^p)^(1/p)` with `p` the number of positive parts, through logs so a large `p` cannot overflow.
fn positive_norm(z: &[f64]) -> f64 {
    let pos: Vec<f64> = z.iter().copied().filter(|&x| x > 0.0).collect();
    if pos.is_empty() {
        return 0.0;
    }
    let p = pos.len() as f64;
    let logs: Vec<f64> = pos.iter().map(|x| p * x.ln()).collect();
    let m = logs.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    ((m + logs.iter().map(|l| (l - m).exp()).sum::<f64>().ln()) / p).exp()
}

/// flowClean on `markers` (each a vector in acquisition order; scatter and Time left out by the caller).
pub fn clean(markers: &[Vec<f64>], o: &Options) -> Result<Cleaned, String> {
    let n = markers.first().map_or(0, |m| m.len());
    if markers.is_empty() || markers.iter().any(|m| m.len() != n) {
        return Err("give at least one marker, all of the same length".into());
    }
    if markers.len() > 63 {
        return Err("at most 63 markers".into());
    }
    if markers.iter().flatten().any(|v| !v.is_finite()) {
        return Err("a value is not a finite number".into());
    }
    if o.bins < 4 || n < 2 * o.bins {
        return Err(format!("{n} events are too few for {} bins", o.bins));
    }
    let meds: Vec<f64> = markers.iter().map(|m| stats::median(m)).collect();
    let code: Vec<u64> = (0..n).map(|i| markers.iter().zip(&meds).enumerate().fold(0u64, |c, (b, (m, md))| if m[i] > *md { c | (1 << b) } else { c })).collect();
    let mut total: HashMap<u64, usize> = HashMap::new();
    for &c in &code {
        *total.entry(c).or_default() += 1;
    }
    let mut tracked: Vec<u64> = total.iter().filter(|&(_, &k)| k > o.n_cell_cutoff).map(|(&c, _)| c).collect();
    tracked.sort_unstable();
    if tracked.len() < o.min_phenotypes {
        return Err(format!("only {} phenotypes hold more than {} events; {} are needed", tracked.len(), o.n_cell_cutoff, o.min_phenotypes));
    }
    let slot: HashMap<u64, usize> = tracked.iter().enumerate().map(|(i, &c)| (c, i)).collect();
    let bin_of = |i: usize| i * o.bins / n;
    let mut counts = vec![vec![0.0; tracked.len()]; o.bins];
    for (i, c) in code.iter().enumerate() {
        if let Some(&j) = slot.get(c) {
            counts[bin_of(i)][j] += 1.0;
        }
    }
    let norm: Vec<f64> = counts
        .iter()
        .map(|m| {
            let tot: f64 = m.iter().sum();
            if tot == 0.0 {
                return 0.0;
            }
            // zeros become half an event's share; the other parts shrink so the shares still sum to 1
            let zeros = m.iter().filter(|&&x| x == 0.0).count() as f64;
            // (a nearly empty bin has more zeros than events: together they never take more than half)
            let delta = (0.5 / tot).min(0.5 / zeros.max(1.0));
            let x: Vec<f64> = m.iter().map(|&k| if k == 0.0 { delta } else { k / tot * (1.0 - zeros * delta) }).collect();
            let lg: Vec<f64> = x.iter().map(|v| v.ln()).collect();
            let g = stats::mean(&lg);
            positive_norm(&lg.iter().map(|l| l - g).collect::<Vec<_>>())
        })
        .collect();
    let cost = o.sigma.map_or(Cost::Mean, Cost::MeanSigma);
    let changepoints = pelt(&norm, cost, Penalty::Mbic, 1)?;
    let mut bounds = vec![0];
    bounds.extend(&changepoints);
    bounds.push(o.bins);
    let segs: Vec<(usize, usize)> = bounds.windows(2).map(|w| (w[0], w[1])).collect();
    let level = |&(a, b): &(usize, usize)| stats::mean(&norm[a..b]);
    let reference = segs.iter().max_by(|p, q| (p.1 - p.0).cmp(&(q.1 - q.0)).then(q.0.cmp(&p.0))).copied().unwrap_or((0, o.bins));
    let reference_level = if o.median_reference { stats::median(&norm) } else { level(&reference) };
    let mut bad_bins = vec![false; o.bins];
    for s in &segs {
        if level(s) > o.fc_max * reference_level {
            bad_bins[s.0..s.1].iter_mut().for_each(|b| *b = true);
        }
    }
    let keep = (0..n).map(|i| !bad_bins[bin_of(i)]).collect();
    Ok(Cleaned { keep, phenotypes: tracked.len(), norm, changepoints, reference_level, bad_bins })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    fn normal(r: &mut Rng) -> f64 {
        let (u, v) = (r.next_f64().max(1e-300), r.next_f64());
        (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
    }

    /// Three markers with two populations each; during `bad` a population mix changes (marker 0 moves up).
    fn run(bad: Option<(usize, usize)>, seed: u64) -> Vec<Vec<f64>> {
        let mut r = Rng::new(seed);
        let n = 100_000;
        let mut m = vec![Vec::with_capacity(n); 3];
        for i in 0..n {
            for (c, col) in m.iter_mut().enumerate() {
                let pos = r.next_f64() < 0.5;
                let up = c == 0 && bad.is_some_and(|b| (b.0..b.1).contains(&i)) && !pos;
                col.push(if pos || up { 3.0 } else { 1.0 } + 0.3 * normal(&mut r));
            }
        }
        m
    }

    #[test]
    fn the_positive_norm_is_the_papers() {
        // p = 2 positive parts: sqrt(3^2 + 4^2)
        assert!((positive_norm(&[3.0, -1.0, 4.0, -6.0]) - 5.0).abs() < 1e-12);
        assert_eq!(positive_norm(&[-1.0, -2.0]), 0.0);
    }

    #[test]
    fn a_stable_run_is_kept_and_a_composition_change_is_removed() {
        let c = clean(&run(None, 1), &Options::default()).unwrap();
        assert_eq!(c.phenotypes, 8);
        assert!(c.removed_pct() < 2.0, "stable run lost {:.1} %", c.removed_pct());
        let b = clean(&run(Some((60_000, 70_000)), 2), &Options::default()).unwrap();
        let caught = (60_500..69_500).filter(|&i| !b.keep[i]).count();
        let wrong = (0..100_000).filter(|&i| !(59_000..71_000).contains(&i) && !b.keep[i]).count();
        assert!(caught >= 8_900, "{caught} of 9,000 removed; changepoints {:?}", b.changepoints);
        assert!(wrong < 1_000, "{wrong} removed elsewhere");
    }

    #[test]
    fn too_few_phenotypes_or_events_are_refused() {
        assert!(clean(&[vec![1.0; 1000]], &Options::default()).is_err());
        assert!(clean(&[vec![1.0; 100]], &Options::default()).is_err());
    }
}
