//! How well a dye or a detector resolves cells, and how many cells to record.
//!
//! * [`separation`]: the stain index `(median+ - median-) / (2 rSD-)` (Maecker, Frey, Nomura & Trotter, Cytometry A
//!   2004;62(2):169-73) with the robust SD, and the separation index
//!   `(median+ - median-) / ((p84- - median-) / 0.995)` (Bigos, Curr Protoc Cytom 2007;1.21), whose noise is the
//!   negatives' upper side only (0.995 is the normal quantile of 0.84): the side a dim positive has to clear. For
//!   symmetric negatives it is twice the stain index; negatives with a tail to the right make it smaller than that.
//! * [`grades`]: a 1-5 brightness for dyes measured on the same antigen, equal steps of log stain index.
//! * [`electronic_noise`]: from a voltage walk, `rCV^2 = floor^2 + SDen^2 / median^2`. One particle at several voltages
//!   changes only its gain, so photon noise and its own spread keep their share of the signal and the electronic noise
//!   does not grow. Two rules place the lowest voltage: the dim population's rSD at 2.5 x SDen (electronic noise is
//!   then 1/2.5^2 = 16 % of its variance) or its median at 10 x SDen.
//! * [`acquisition`]: events to record for a rare population's counting CV, and the time that takes.

use crate::stats;

#[derive(Debug, Clone, PartialEq)]
pub struct Separation {
    pub n_pos: usize,
    pub n_neg: usize,
    pub median_pos: f64,
    pub median_neg: f64,
    /// Robust SD of the negatives, (P84.13 - P15.87) / 2.
    pub rsd_neg: f64,
    pub stain_index: f64,
    /// None when the negatives' upper side has no width.
    pub separation_index: Option<f64>,
}

/// None when there is no positive, fewer than two negatives, or no spread in the negatives.
pub fn separation(pos: &[f64], neg: &[f64]) -> Option<Separation> {
    let fin = |v: &[f64]| v.iter().copied().filter(|x| x.is_finite()).collect::<Vec<f64>>();
    let (pos, neg) = (fin(pos), fin(neg));
    let (stain_index, median_pos, median_neg, rsd_neg) = crate::dose::stain_index(&pos, &neg)?;
    let upper = (stats::percentile(&neg, 84.0) - median_neg) / 0.995;
    Some(Separation { n_pos: pos.len(), n_neg: neg.len(), median_pos, median_neg, rsd_neg, stain_index, separation_index: (upper > 0.0).then(|| (median_pos - median_neg) / upper) })
}

/// A 1 (dimmest) to 5 (brightest) grade per stain index: five equal steps of log10 between the lowest and the highest
/// of THIS set, so a grade compares only the dyes graded together. None for a stain index that is not positive, and for
/// all of them when fewer than five are, or when the brightest is not at least twice the dimmest.
pub fn grades(stain_index: &[f64]) -> Vec<Option<u8>> {
    let l: Vec<Option<f64>> = stain_index.iter().map(|&s| (s.is_finite() && s > 0.0).then(|| s.log10())).collect();
    let (lo, hi) = l.iter().flatten().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), &x| (a.min(x), b.max(x)));
    if l.iter().flatten().count() < 5 || hi - lo < 2f64.log10() {
        return vec![None; l.len()];
    }
    l.iter().map(|x| x.map(|x| 1 + ((x - lo) / (hi - lo) * 5.0).floor().clamp(0.0, 4.0) as u8)).collect()
}

#[derive(Debug, Clone, PartialEq)]
pub struct ElectronicNoise {
    /// SD of the electronic noise, in the channel's units.
    pub sd: f64,
    /// The CV (fraction) the population keeps at high voltage: its own spread and its photon noise.
    pub cv_floor: f64,
    /// Largest relative difference between a measured rSD and the fitted one.
    pub worst: f64,
}

/// Share of the variance that is electronic noise when the rSD is `ratio` x SDen.
pub fn noise_share(ratio: f64) -> f64 {
    1.0 / (ratio * ratio)
}

/// Fit `(median, rSD)` of one population at three or more voltages. Relative-error least squares of
/// `rSD^2 = SDen^2 + floor^2 median^2`. An error says why there is no answer, rather than a noise of 0.
pub fn electronic_noise(steps: &[(f64, f64)]) -> Result<ElectronicNoise, String> {
    let p: Vec<(f64, f64)> = steps.iter().copied().filter(|(m, s)| m.is_finite() && s.is_finite() && *s > 0.0).collect();
    if p.len() < 3 {
        return Err("electronic noise needs the population at three or more voltages".into());
    }
    let (lo, hi) = p.iter().fold((f64::INFINITY, 0.0f64), |(a, b), (m, _)| (a.min(m.abs()), b.max(m.abs())));
    if hi < 2.0 * lo {
        return Err("the signal changes less than twofold over the walk, too little to tell electronic noise from the population's own spread".into());
    }
    let (mut a, mut b, mut c, mut d, mut e) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for (m, s) in &p {
        let (u, v) = (1.0 / (s * s), m * m / (s * s));
        a += u * u;
        b += u * v;
        c += v * v;
        d += u;
        e += v;
    }
    let det = a * c - b * b;
    let (en2, fl2) = ((d * c - e * b) / det, (a * e - b * d) / det);
    if !(en2 > 0.0) || !en2.is_finite() {
        return Err("no electronic noise is measurable: the robust CV does not fall as the voltage rises".into());
    }
    let (en2, fl2) = if fl2 < 0.0 { (d / a, 0.0) } else { (en2, fl2) };
    let worst = p.iter().map(|(m, s)| ((en2 + fl2 * m * m).sqrt() / s - 1.0).abs()).fold(0.0, f64::max);
    Ok(ElectronicNoise { sd: en2.sqrt(), cv_floor: fl2.sqrt(), worst })
}

/// The voltage at which `y` first reaches `target`, by straight lines in log-log between neighbouring steps (a
/// detector's gain is a power of its voltage). `points` are `(voltage, y)` in order of voltage. None when it never
/// does, or already has at the lowest voltage (the answer then lies below the walk).
pub fn voltage_reaching(points: &[(f64, f64)], target: f64) -> Option<f64> {
    let p: Vec<(f64, f64)> = points.iter().copied().filter(|(v, y)| *v > 0.0 && *y > 0.0).collect();
    p.windows(2).find(|w| w[0].1 < target && w[1].1 >= target).map(|w| {
        let f = (target / w[0].1).ln() / (w[1].1 / w[0].1).ln();
        (w[0].0.ln() + f * (w[1].0 / w[0].0).ln()).exp()
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct Acquisition {
    /// Events of the population for the counting CV.
    pub target: u64,
    /// Events of the parent to record.
    pub parent: u64,
    /// Events of every kind to record, when the parent is `parent_fraction` of them.
    pub total: u64,
    pub seconds: Option<f64>,
    /// Fraction of events with another one inside the window, `1 - exp(-rate x window)`.
    pub coincident: Option<f64>,
}

/// `frequency`: the population as a fraction of its parent; `parent_fraction`: the parent as a fraction of all events;
/// `rate`: events per second; `window_us`: the time one event occupies, in microseconds.
pub fn acquisition(frequency: f64, cv_pct: f64, parent_fraction: f64, rate: Option<f64>, window_us: Option<f64>) -> Result<Acquisition, String> {
    let frac = |v: f64| v > 0.0 && v <= 1.0;
    if !frac(frequency) || !frac(parent_fraction) {
        return Err("frequencies are above 0 and at most 100 %".into());
    }
    if !(cv_pct > 0.0 && cv_pct <= 100.0) {
        return Err("the counting CV is above 0 and at most 100 %".into());
    }
    if rate.is_some_and(|r| !(r > 0.0 && r.is_finite())) || window_us.is_some_and(|w| !(w > 0.0 && w.is_finite())) {
        return Err("the event rate and the window must be above 0".into());
    }
    // 400 / 0.0001 is 4000000.0000000005 in floating point: not one event more
    let up = |x: f64| (x - 1e-9 * x.max(1.0)).ceil().max(1.0);
    let target = up(crate::ptest::events_for_cv(cv_pct));
    let parent = up(target / frequency);
    let total = up(parent / parent_fraction);
    Ok(Acquisition { target: target as u64, parent: parent as u64, total: total as u64, seconds: rate.map(|r| total / r), coincident: rate.zip(window_us).map(|(r, w)| 1.0 - (-r * w * 1e-6).exp()) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::distrib::norm_ppf;

    fn normal(m: f64, s: f64, n: usize) -> Vec<f64> {
        (1..n).map(|i| m + s * norm_ppf(i as f64 / n as f64)).collect()
    }

    #[test]
    fn the_separation_index_is_twice_the_stain_index_until_the_negatives_have_a_tail() {
        let r = separation(&[900.0; 50], &normal(100.0, 20.0, 4000)).unwrap();
        assert!((r.stain_index - 20.0).abs() < 0.05 && (r.separation_index.unwrap() - 40.0).abs() < 0.15, "{r:?}");
        // a right tail: the upper side is wider, so the separation index falls below twice the stain index
        let tail: Vec<f64> = normal(0.0, 1.0, 4000).iter().map(|z| 100.0 + if *z > 0.0 { 40.0 } else { 20.0 } * z).collect();
        let t = separation(&[900.0; 50], &tail).unwrap();
        assert!((t.stain_index - 800.0 / 60.0).abs() < 0.05 && (t.separation_index.unwrap() - 20.0).abs() < 0.1, "{t:?}");
        assert!(separation(&[], &[1.0, 2.0]).is_none() && separation(&[5.0], &[1.0, 1.0, 1.0]).is_none());
        // a value that is not a number is left out, not spread into the median
        assert_eq!(separation(&[900.0, f64::NAN], &normal(100.0, 20.0, 400)).unwrap().n_pos, 1);
    }

    #[test]
    fn grades_are_equal_log_steps_within_the_set() {
        assert_eq!(grades(&[10.0, 1000.0, 100.0, 20.0, 400.0]), vec![Some(1), Some(5), Some(3), Some(1), Some(5)]);
        assert_eq!(grades(&[10.0, 1000.0, 100.0, 20.0, 400.0, -3.0])[5], None);
        assert!(grades(&[10.0, 100.0, 1000.0]).iter().all(Option::is_none), "too few to grade");
        assert!(grades(&[10.0, 11.0, 12.0, 13.0, 14.0]).iter().all(Option::is_none), "all about equal");
    }

    #[test]
    fn electronic_noise_comes_back_from_a_walk() {
        // SDen 40, floor 5 %, gain as the 7th power of the voltage
        let v = [400.0, 450.0, 500.0, 550.0, 600.0, 650.0, 700.0];
        let med = |v: f64| 200.0 * (v / 400.0f64).powi(7);
        let rsd = |v: f64| (1600.0 + (0.05 * med(v)).powi(2)).sqrt();
        let n = electronic_noise(&v.map(|v| (med(v), rsd(v)))).unwrap();
        assert!((n.sd - 40.0).abs() < 1e-6 && (n.cv_floor - 0.05).abs() < 1e-9 && n.worst < 1e-9, "{n:?}");
        // rSD = 100 where 0.05 x median = sqrt(100^2 - 40^2), median = 10 x 40 where (V/400)^7 = 2
        let at = voltage_reaching(&v.map(|v| (v, rsd(v))), 2.5 * n.sd).unwrap();
        let want = 400.0 * ((100.0f64 * 100.0 - 1600.0).sqrt() / 0.05 / 200.0).powf(1.0 / 7.0);
        assert!((at - want).abs() < 3.0, "{at} {want}");
        assert!((voltage_reaching(&v.map(|v| (v, med(v))), 400.0).unwrap() - 400.0 * 2f64.powf(1.0 / 7.0)).abs() < 1e-6);
        assert!(voltage_reaching(&v.map(|v| (v, med(v))), 1e9).is_none() && voltage_reaching(&v.map(|v| (v, med(v))), 1.0).is_none());
        assert!((noise_share(2.5) - 0.16).abs() < 1e-12);
        assert!(electronic_noise(&[(100.0, 5.0), (1000.0, 50.0), (10_000.0, 500.0)]).is_err(), "no fall in the CV, no noise");
        assert!(electronic_noise(&[(100.0, 5.0), (110.0, 5.2), (120.0, 5.4)]).unwrap_err().contains("twofold"));
    }

    #[test]
    fn events_to_record_follow_the_counting_cv() {
        // 5 % CV needs 400 events; at 0.01 % of a parent that is half of everything: 4 million, 8 million
        let a = acquisition(1e-4, 5.0, 0.5, Some(10_000.0), Some(10.0)).unwrap();
        assert_eq!((a.target, a.parent, a.total), (400, 4_000_000, 8_000_000));
        assert!((a.seconds.unwrap() - 800.0).abs() < 1e-9 && (a.coincident.unwrap() - 0.095162582).abs() < 1e-8);
        assert!(acquisition(0.0, 5.0, 1.0, None, None).is_err() && acquisition(0.1, 5.0, 1.2, None, None).is_err() && acquisition(0.1, 5.0, 1.0, Some(0.0), None).is_err());
    }
}
