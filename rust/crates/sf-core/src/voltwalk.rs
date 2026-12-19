//! Detector voltage walk (plan D5): the same dim particles or cells acquired at a series of PMT/APD voltages, and the
//! lowest voltage at which the detector's electronic noise no longer widens them. This is the "peak 2" method of
//! Maecker & Trotter (Cytometry A 2006;69(9):1037-42): the robust CV of a dim population falls as the voltage
//! rises while noise dominates, then levels off; the voltage where it reaches the plateau is the minimum one to use.
//!
//! Spread is FlowJo's robust SD, half the distance between the 15.87th and 84.13th percentiles (type-7), which is
//! the SD for a normal population and ignores the tails; the robust CV is that over the median. The plateau is
//! taken as the lowest voltage whose robust CV is within `tolerance` (e.g. 10 %) of the smallest robust CV at that
//! voltage or above, so a later rise (saturation, or the population leaving the scale) does not move it. Voltages
//! at which events pile at the top of the range are flagged and never recommended.

use crate::stats;

#[derive(Debug, Clone, PartialEq)]
pub struct WalkStep {
    pub voltage: f64,
    pub n: usize,
    pub median: f64,
    /// Robust SD: (P84.13 - P15.87) / 2.
    pub rsd: f64,
    /// Robust CV, percent.
    pub rcv: f64,
    /// Fraction of events at or above the saturation level.
    pub saturated: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Walk {
    /// In order of voltage.
    pub steps: Vec<WalkStep>,
    /// The recommended (minimum) voltage, when the walk reaches a plateau below saturation.
    pub recommended: Option<f64>,
    /// Why there is no recommendation, or what to watch.
    pub notes: Vec<String>,
}

/// One step of the walk: the population's values at one voltage, and the level from which an event is saturated.
pub fn step(voltage: f64, values: &[f64], saturation_level: f64) -> Option<WalkStep> {
    let v: Vec<f64> = values.iter().copied().filter(|x| x.is_finite()).collect();
    if v.len() < 50 {
        return None;
    }
    let median = stats::percentile(&v, 50.0);
    let rsd = 0.5 * (stats::percentile(&v, 84.13) - stats::percentile(&v, 15.87));
    let saturated = v.iter().filter(|&&x| x >= saturation_level).count() as f64 / v.len() as f64;
    Some(WalkStep { voltage, n: v.len(), median, rsd, rcv: if median > 0.0 { 100.0 * rsd / median } else { f64::INFINITY }, saturated })
}

/// The walk over steps in any order. `tolerance` is the fraction above the plateau's robust CV still counted as on
/// it (0.10 = 10 %); `max_saturated` the largest saturated fraction allowed for a recommended voltage.
pub fn walk(mut steps: Vec<WalkStep>, tolerance: f64, max_saturated: f64) -> Walk {
    steps.sort_by(|a, b| a.voltage.total_cmp(&b.voltage));
    let mut notes = Vec::new();
    let mut voltages: Vec<f64> = steps.iter().map(|s| s.voltage).collect();
    voltages.dedup();
    if voltages.len() < 3 {
        notes.push(format!("{} distinct voltage(s): a walk needs at least 3 to show where the robust CV levels off", voltages.len()));
        return Walk { steps, recommended: None, notes };
    }
    let usable: Vec<bool> = steps.iter().map(|s| s.saturated <= max_saturated && s.median > 0.0 && s.rcv.is_finite()).collect();
    let mut recommended = None;
    for i in 0..steps.len() {
        if !usable[i] {
            continue;
        }
        // the plateau seen from here: the smallest robust CV at this voltage or above, among usable steps
        let floor = (i..steps.len()).filter(|&j| usable[j]).map(|j| steps[j].rcv).fold(f64::INFINITY, f64::min);
        if steps[i].rcv <= floor * (1.0 + tolerance) {
            recommended = Some(steps[i].voltage);
            break;
        }
    }
    if let Some(r) = recommended {
        if steps.last().map_or(false, |s| s.voltage == r) {
            notes.push("the robust CV was still falling at the highest voltage: walk higher to find the plateau".into());
            recommended = None;
        }
    }
    if steps.iter().any(|s| s.saturated > max_saturated) {
        notes.push(format!("events pile at the top of the range at {} V: those voltages are not recommended", steps.iter().filter(|s| s.saturated > max_saturated).map(|s| format!("{}", s.voltage)).collect::<Vec<_>>().join(", ")));
    }
    Walk { steps, recommended, notes }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    fn normal(r: &mut Rng) -> f64 {
        let (u, v) = (r.next_f64().max(1e-300), r.next_f64());
        (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
    }

    /// A dim bead whose signal grows as V^7 (a PMT's gain) over a fixed electronic noise of SD 40: the robust CV is
    /// sqrt(cv_bead^2 + (40 / signal)^2), which falls and levels off at the bead's own 4 %.
    fn simulate(volts: &[f64], seed: u64) -> Vec<WalkStep> {
        let mut r = Rng::new(seed);
        volts
            .iter()
            .map(|&v| {
                let signal = 200.0 * (v / 400.0).powi(7);
                let vals: Vec<f64> = (0..20_000).map(|_| (signal * (1.0 + 0.04 * normal(&mut r)) + 40.0 * normal(&mut r)).min(262_143.0)).collect();
                step(v, &vals, 262_143.0 * 0.999).unwrap()
            })
            .collect()
    }

    #[test]
    fn the_walk_finds_where_the_robust_cv_levels_off() {
        let volts = [400.0, 450.0, 500.0, 550.0, 600.0, 650.0, 700.0, 750.0];
        let w = walk(simulate(&volts, 3), 0.10, 0.01);
        // robust CV % = sqrt(4^2 + (100 * 40 / signal)^2); within 10 % of the ~4.0 % floor needs 4000 / signal <= 1.85,
        // signal >= 2160; 200 (V/400)^7 is 1858 at 550 V and 3417 at 600 V, so the first step on the plateau is 600 V
        assert_eq!(w.recommended, Some(600.0), "{:?}", w.steps.iter().map(|s| (s.voltage, (s.rcv * 10.0).round() / 10.0)).collect::<Vec<_>>());
        assert!(w.steps.windows(2).take(3).all(|p| p[1].rcv < p[0].rcv), "falls while noise dominates");
        // the robust SD of a normal population is its SD
        let mut r = Rng::new(5);
        let vals: Vec<f64> = (0..200_000).map(|_| 1000.0 + 50.0 * normal(&mut r)).collect();
        let s = step(500.0, &vals, 1e9).unwrap();
        assert!((s.rsd - 50.0).abs() < 0.6 && (s.rcv - 5.0).abs() < 0.06, "{s:?}");
    }

    #[test]
    fn saturation_and_short_walks_give_no_false_recommendation() {
        // still falling at the top
        let w = walk(simulate(&[300.0, 350.0, 400.0, 450.0], 4), 0.10, 0.01);
        assert_eq!(w.recommended, None);
        assert!(w.notes.iter().any(|n| n.contains("still falling")), "{:?}", w.notes);
        // two voltages are not a walk
        assert!(walk(simulate(&[500.0, 600.0], 4), 0.1, 0.01).recommended.is_none());
        // a saturated step is flagged and never chosen
        let mut st = simulate(&[400.0, 500.0, 600.0, 700.0, 800.0], 6);
        st[2].saturated = 0.2;
        let w = walk(st, 0.10, 0.01);
        assert_ne!(w.recommended, Some(600.0));
        assert!(w.notes.iter().any(|n| n.contains("600")));
    }
}
