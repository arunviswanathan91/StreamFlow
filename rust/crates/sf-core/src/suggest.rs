//! Choose a display transform and its parameters for one channel from its data (`suggest_transform`), the way
//! FlowJo and flowCore set a logicle width per channel instead of one width for every channel.
//!
//! * Scatter, time and map coordinates: linear.
//! * Mass cytometry (ion counts): arcsinh with cofactor 5 (Bendall et al., Science 2011;332:687, the field's
//!   standard for CyTOF data).
//! * Fluorescence with no value at or below zero (log-amplified data decoded through `$PnE`): a log scale whose
//!   decades span the data (bottom at the 0.1th percentile, rounded down to half a decade).
//! * Other fluorescence: Logicle (Parks, Roederer & Moore, Cytometry A 2006;69:541-551) with the top of scale `T` at
//!   the channel's range, `M` = 4.5 decades (for 18-bit data; fewer for a smaller range) and the linear width
//!   chosen from the negative events as that paper recommends: `W = (M - log10(T / |r|)) / 2`, `r` the 5th
//!   percentile of the negative values, so the most negative events still sit on the scale. With (almost) no
//!   negative values `W` = 0. `W` is kept within `0 <= W <= M / 2` (the Logicle constraint) and named when clamped.
//!   The same `T, W, M` give the matching Hyperlog (Bagwell 2005), offered as the alternative.

use crate::scale::ScaleSpec;
use crate::stats;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelRole {
    /// Scatter, time, width, map coordinates: shown linear.
    Linear,
    Fluorescence,
    MassCytometry,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Suggestion {
    pub spec: ScaleSpec,
    /// The same choice as a Hyperlog, when the suggestion is a Logicle.
    pub hyperlog: Option<ScaleSpec>,
    /// One sentence: why this transform and these numbers.
    pub reason: String,
    /// Finite values the choice was made from.
    pub n: usize,
    pub negatives: usize,
    /// The 5th percentile of the negative values (Logicle width rule), when there were enough negatives.
    pub r: Option<f64>,
}

/// Fewest negative values (and share of all values) for the width rule to use them.
const MIN_NEG: usize = 20;
const MIN_NEG_SHARE: f64 = 0.001;

/// `top`: the channel's range (`$PnR`), the top of scale. `values`: its data (any order; NaN ignored).
pub fn suggest(values: &[f32], top: f64, role: ChannelRole) -> Suggestion {
    let v: Vec<f64> = values.iter().map(|&x| x as f64).filter(|x| x.is_finite()).collect();
    let n = v.len();
    let negatives = v.iter().filter(|&&x| x < 0.0).count();
    let base = |spec: ScaleSpec, reason: String| Suggestion { spec, hyperlog: None, reason, n, negatives, r: None };
    match role {
        ChannelRole::Linear => return base(ScaleSpec::Identity, "scatter, time and map coordinates are shown linear".into()),
        ChannelRole::MassCytometry => return base(ScaleSpec::Arcsinh { cofactor: 5.0 }, "mass cytometry counts: arcsinh with cofactor 5 (Bendall 2011)".into()),
        ChannelRole::Fluorescence => {}
    }
    let max = v.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    let t = if top.is_finite() && top > 0.0 { top.max(if max.is_finite() { max } else { 0.0 }) } else if max > 0.0 { max } else { 262_144.0 };
    if n == 0 {
        return base(ScaleSpec::Logicle { t, w: 0.5, m: 4.5_f64.min(t.log10()).max(1.0), a: 0.0 }, "no values: the standard logicle".into());
    }
    let at_or_below_zero = v.iter().filter(|&&x| x <= 0.0).count();
    if at_or_below_zero == 0 {
        // log-amplified (or otherwise strictly positive) data: a log scale over the decades the data fill
        let low = stats::percentile(&v, 0.1).max(t * 1e-9);
        let decades = ((t / low).log10() * 2.0).ceil() / 2.0;
        let decades = decades.clamp(1.0, 8.0);
        return base(
            ScaleSpec::Log { offset: t / 10f64.powf(decades), decades },
            format!("every value is above zero (log-amplified data): a log scale of {} decades below {}", fmt(decades), fmt(t)),
        );
    }
    // 4.5 decades for 18-bit (262144) data, as FlowJo and Parks 2006 use; a smaller range keeps the same headroom
    let m = (4.5 - (262_144f64.log10() - t.log10()).max(0.0)).clamp(2.0, 4.5);
    let m = (m * 20.0).round() / 20.0;
    let neg: Vec<f64> = v.iter().cloned().filter(|&x| x < 0.0).collect();
    let (w, r, why) = if neg.len() >= MIN_NEG && neg.len() as f64 >= MIN_NEG_SHARE * n as f64 {
        let r = stats::percentile(&neg, 5.0);
        let raw = (m - (t / r.abs()).log10()) / 2.0;
        let w = raw.clamp(0.0, m / 2.0);
        let note = if raw < 0.0 {
            " (the formula gives below 0: negatives are tiny, W set to 0)".to_string()
        } else if raw > m / 2.0 {
            format!(" (the formula gives {}, above M/2: W set to M/2)", fmt(raw))
        } else {
            String::new()
        };
        (w, Some(r), format!("{} negative values, 5th percentile r = {}: W = (M - log10(T/|r|))/2 = {}{note}", neg.len(), fmt(r), fmt(w)))
    } else {
        (0.0, None, format!("only {} negative value(s): W = 0", neg.len()))
    };
    let w = (w * 1000.0).round() / 1000.0;
    Suggestion {
        spec: ScaleSpec::Logicle { t, w, m, a: 0.0 },
        hyperlog: (w > 0.0).then_some(ScaleSpec::Hyperlog { t, w, m, a: 0.0 }),
        reason: format!("logicle T = {}, M = {}, A = 0; {why} (Parks 2006)", fmt(t), fmt(m)),
        n,
        negatives,
        r,
    }
}

fn fmt(x: f64) -> String {
    let s = if x.abs() >= 100.0 { format!("{x:.0}") } else { format!("{x:.3}") };
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    fn normal(rng: &mut Rng, mean: f64, sd: f64) -> f64 {
        let (u, v) = (rng.next_f64().max(1e-300), rng.next_f64());
        mean + sd * (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
    }

    #[test]
    fn logicle_width_follows_the_parks_rule_on_the_negative_tail() {
        // a compensated channel: a negative population centred at 0 with SD 150 (its 5th percentile of negatives is
        // the 95th percentile of |N(0,150)| folded: about -1.96 * 150 = -294) and a bright population
        let mut rng = Rng::new(7);
        let mut v: Vec<f32> = (0..40_000).map(|_| normal(&mut rng, 0.0, 150.0) as f32).collect();
        v.extend((0..10_000).map(|_| normal(&mut rng, 20_000.0, 3_000.0) as f32));
        let s = suggest(&v, 262_144.0, ChannelRole::Fluorescence);
        let r = s.r.unwrap();
        assert!((r + 294.0).abs() < 15.0, "r = {r}");
        let ScaleSpec::Logicle { t, w, m, a } = s.spec else { panic!("{:?}", s.spec) };
        assert_eq!((t, m, a), (262_144.0, 4.5, 0.0));
        let want = (4.5 - (262_144.0 / r.abs()).log10()) / 2.0;
        assert!((w - want).abs() < 1e-3, "W {w} vs the formula {want}");
        assert!(w > 0.7 && w < 0.85, "W {w}");
        assert!(matches!(s.hyperlog, Some(ScaleSpec::Hyperlog { w: hw, .. }) if hw == w));
        assert!(s.reason.contains("Parks"), "{}", s.reason);
        // wider negative spread -> wider linear region
        let wide: Vec<f32> = v.iter().map(|x| if *x < 5_000.0 { x * 4.0 } else { *x }).collect();
        let ScaleSpec::Logicle { w: w2, .. } = suggest(&wide, 262_144.0, ChannelRole::Fluorescence).spec else { panic!() };
        assert!(w2 > w + 0.25, "4x the spread is log10(4)/2 = 0.30 more width: {w} -> {w2}");
        // the suggested scale is a working transform
        s.spec.build().unwrap();
    }

    #[test]
    fn positive_only_data_get_a_log_scale_and_scatter_and_cytof_their_own() {
        // FCS 2.0 log-amplified data decoded to 1..10^4
        let mut rng = Rng::new(3);
        let v: Vec<f32> = (0..5000).map(|_| 10f64.powf(rng.next_f64() * 4.0) as f32).collect();
        let s = suggest(&v, 10_000.0, ChannelRole::Fluorescence);
        let ScaleSpec::Log { offset, decades } = s.spec else { panic!("{:?}", s.spec) };
        assert_eq!(decades, 4.0);
        assert!((offset - 1.0).abs() < 1e-9);
        assert_eq!(suggest(&v, 1024.0, ChannelRole::Linear).spec, ScaleSpec::Identity);
        assert_eq!(suggest(&v, 1024.0, ChannelRole::MassCytometry).spec, ScaleSpec::Arcsinh { cofactor: 5.0 });
    }

    #[test]
    fn few_negatives_give_w_zero_and_small_ranges_fewer_decades() {
        let mut v: Vec<f32> = (1..=10_000).map(|i| i as f32).collect();
        v.extend([-1.0, -2.0, 0.0]);
        let s = suggest(&v, 262_144.0, ChannelRole::Fluorescence);
        assert!(matches!(s.spec, ScaleSpec::Logicle { w, .. } if w == 0.0), "{:?}", s.spec);
        assert!(s.hyperlog.is_none(), "hyperlog needs W > 0");
        assert!(s.reason.contains("only 2 negative"), "{}", s.reason);
        // a 10-bit linear channel (range 1024): 4.5 - (5.42 - 3.01) = 2.09 decades
        let s = suggest(&v.iter().map(|x| x / 10.0).collect::<Vec<_>>(), 1024.0, ChannelRole::Fluorescence);
        assert!(matches!(s.spec, ScaleSpec::Logicle { m, .. } if (m - 2.1).abs() < 1e-9), "{:?}", s.spec);
        // a huge negative tail is clamped to M/2
        let mut v: Vec<f32> = (0..1000).map(|i| -(i as f32) * 300.0).collect();
        v.extend((0..1000).map(|i| i as f32 * 200.0));
        let s = suggest(&v, 262_144.0, ChannelRole::Fluorescence);
        assert!(matches!(s.spec, ScaleSpec::Logicle { w, .. } if w == 2.25), "{:?}", s.spec);
        assert!(s.reason.contains("above M/2"), "{}", s.reason);
        // nothing finite: still a usable scale
        assert!(suggest(&[f32::NAN], 262_144.0, ChannelRole::Fluorescence).spec.build().is_ok());
    }
}
