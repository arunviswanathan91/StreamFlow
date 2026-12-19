//! Kinetic parameters of a signal over acquisition time (calcium flux and similar), per sample (plan D2).
//!
//! The stimulus is where the tube came off to add it: the longest pause between consecutive events, when that
//! pause stands out (at least 20 times the median spacing of events and 1% of the run); otherwise the time given,
//! and without one the first 10% of the run serves as the baseline and no stimulus is assumed. After the
//! stimulus the run is cut into equal time bins; each bin's median is the curve.
//! - baseline: median of the events before the stimulus;
//! - peak: the highest bin median after it, its time from the stimulus (time to peak, TTP) and the fold over
//!   baseline;
//! - half-max time: the first bin after the stimulus whose median reaches baseline + half (peak - baseline);
//! - AUC: trapezoid area of (bin median - baseline) over time after the stimulus;
//! - % responding: of the events after the stimulus, the share above the baseline events' 95th percentile (5% are
//!   above it by chance, so it is reported next to that).

#[derive(Debug, Clone, PartialEq)]
pub struct Kinetics {
    /// Where the response starts (time units of the time channel).
    pub stimulus: f64,
    /// How the stimulus was found: "pause" (and its length), "given", or "none" (baseline = first 10%).
    pub stimulus_from: String,
    pub pause: f64,
    pub baseline: f64,
    pub peak: f64,
    pub time_to_peak: f64,
    pub fold: f64,
    /// Time from the stimulus to half the rise; NaN when the signal never gets there.
    pub half_max_time: f64,
    pub auc: f64,
    pub pct_responding: f64,
    pub n_before: usize,
    pub n_after: usize,
}

fn median(v: &mut [f64]) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    let n = v.len();
    if n % 2 == 1 { v[n / 2] } else { 0.5 * (v[n / 2 - 1] + v[n / 2]) }
}

/// The kinetic parameters of `(time, value)` events (any order). `stimulus` overrides the pause search.
pub fn kinetics(time: &[f64], value: &[f64], bins: usize, stimulus: Option<f64>) -> Result<Kinetics, String> {
    if time.len() != value.len() {
        return Err("time and value differ in length".into());
    }
    let mut ev: Vec<(f64, f64)> = time.iter().zip(value).filter(|(t, v)| t.is_finite() && v.is_finite()).map(|(t, v)| (*t, *v)).collect();
    if ev.len() < 50 {
        return Err(format!("{} events with a time and a value: too few for kinetics", ev.len()));
    }
    ev.sort_by(|a, b| a.0.total_cmp(&b.0));
    let (t0, t1) = (ev[0].0, ev[ev.len() - 1].0);
    if !(t1 > t0) {
        return Err("every event has the same time".into());
    }
    // the longest pause between events
    let gaps: Vec<f64> = ev.windows(2).map(|w| w[1].0 - w[0].0).collect();
    let mut sorted = gaps.clone();
    let med_gap = median(&mut sorted);
    let (gi, gmax) = gaps.iter().enumerate().fold((0, f64::NEG_INFINITY), |b, (i, &g)| if g > b.1 { (i, g) } else { b });
    let pause_ok = gmax >= 20.0 * med_gap.max(f64::MIN_POSITIVE) && gmax >= 0.01 * (t1 - t0) && gi + 1 >= 10 && gi + 1 <= ev.len() - 10;
    let (stim, from, pause) = match stimulus {
        Some(s) => (s, "given".to_string(), 0.0),
        None if pause_ok => (ev[gi + 1].0, "pause".to_string(), gmax),
        None => (t0 + 0.1 * (t1 - t0), "none".to_string(), 0.0),
    };
    let mut before: Vec<f64> = ev.iter().filter(|e| e.0 < stim).map(|e| e.1).collect();
    let after: Vec<(f64, f64)> = ev.iter().filter(|e| e.0 >= stim).cloned().collect();
    if before.len() < 10 || after.len() < 10 {
        return Err(format!("{} events before the stimulus and {} after it: too few on one side", before.len(), after.len()));
    }
    let n_before = before.len();
    let baseline = median(&mut before);
    let p95 = crate::stats::percentile(&before, 95.0);
    let bins = bins.clamp(5, 1000);
    let (a0, a1) = (stim, t1);
    let w = (a1 - a0) / bins as f64;
    let mut per: Vec<Vec<f64>> = vec![Vec::new(); bins];
    for &(t, v) in &after {
        let k = (((t - a0) / w) as usize).min(bins - 1);
        per[k].push(v);
    }
    let curve: Vec<(f64, f64)> = per.iter_mut().enumerate().filter(|(_, b)| !b.is_empty()).map(|(k, b)| (a0 + (k as f64 + 0.5) * w - stim, median(b))).collect();
    let (tp, peak) = curve.iter().fold((f64::NAN, f64::NEG_INFINITY), |b, &(t, m)| if m > b.1 { (t, m) } else { b });
    let half = baseline + 0.5 * (peak - baseline);
    let half_t = if peak > baseline { curve.iter().find(|c| c.1 >= half).map_or(f64::NAN, |c| c.0) } else { f64::NAN };
    // area from the stimulus: the first point is joined to baseline at time 0
    let mut auc = 0.0;
    let mut prev = (0.0, 0.0);
    for &(t, m) in &curve {
        let y = m - baseline;
        auc += 0.5 * (prev.1 + y) * (t - prev.0);
        prev = (t, y);
    }
    let pct = 100.0 * after.iter().filter(|e| e.1 > p95).count() as f64 / after.len() as f64;
    Ok(Kinetics { stimulus: stim, stimulus_from: from, pause, baseline, peak, time_to_peak: tp, fold: if baseline > 0.0 { peak / baseline } else { f64::NAN }, half_max_time: half_t, auc, pct_responding: pct, n_before, n_after: after.len() })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 3000 events at an even rate; a 30 s pause at t = 60; afterwards a rise to 5x by an exponential with time
    /// constant 10 s, then a slow decay; 30% of cells do not respond.
    fn flux() -> (Vec<f64>, Vec<f64>) {
        let (mut t, mut v) = (vec![], vec![]);
        for i in 0..1000 {
            t.push(i as f64 * 0.06);
            v.push(100.0 + ((i * 37) % 21) as f64 - 10.0);
        }
        for i in 0..2000 {
            let s = i as f64 * 0.09; // seconds since the stimulus
            t.push(90.0 + s);
            let rise = (1.0 - (-s / 10.0).exp()) * (-s / 200.0).exp();
            let responds = i % 10 >= 3;
            v.push(100.0 + ((i * 37) % 21) as f64 - 10.0 + if responds { 400.0 * rise } else { 0.0 });
        }
        (t, v)
    }

    #[test]
    fn stimulus_from_the_pause_and_the_shape_of_the_response() {
        let (t, v) = flux();
        let k = kinetics(&t, &v, 60, None).unwrap();
        assert_eq!(k.stimulus_from, "pause");
        assert!((k.stimulus - 90.0).abs() < 1e-9 && (k.pause - 30.06).abs() < 1e-6, "{k:?}");
        assert!((k.baseline - 100.0).abs() <= 1.0, "{k:?}");
        // the median curve: 70% respond, so the median follows the responders; it peaks near 10 ln(21) = 30 s
        assert!(k.time_to_peak > 20.0 && k.time_to_peak < 40.0, "{k:?}");
        assert!(k.peak > 380.0 && k.peak < 440.0 && k.fold > 3.8, "{k:?}");
        // half of the rise of 1 - e^(-s/10): about 10 ln 2 = 6.9 s (bins of 3 s)
        assert!(k.half_max_time > 4.0 && k.half_max_time < 10.0, "{k:?}");
        assert!(k.pct_responding > 65.0 && k.pct_responding < 75.0, "{k:?}");
        assert!(k.auc > 0.0);
        // a stimulus given by hand wins; no pause and no time: the first 10% is the baseline
        assert_eq!(kinetics(&t, &v, 60, Some(91.0)).unwrap().stimulus_from, "given");
        let even: Vec<f64> = (0..3000).map(|i| i as f64 * 0.06).collect();
        let k2 = kinetics(&even, &v, 60, None).unwrap();
        assert_eq!(k2.stimulus_from, "none");
        assert!((k2.stimulus - 0.1 * 2999.0 * 0.06).abs() < 1e-9);
    }

    #[test]
    fn flat_signal_has_no_half_max_and_few_responders() {
        let t: Vec<f64> = (0..2000).map(|i| if i < 500 { i as f64 } else { 600.0 + i as f64 }).collect();
        let v: Vec<f64> = (0..2000).map(|i| 100.0 + ((i * 37) % 21) as f64).collect();
        let k = kinetics(&t, &v, 20, None).unwrap();
        assert_eq!(k.stimulus_from, "pause");
        assert!(k.pct_responding < 10.0 && k.fold < 1.2, "{k:?}");
        assert!(kinetics(&t[..20], &v[..20], 20, None).is_err());
    }
}
