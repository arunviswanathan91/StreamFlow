//! A display/gating scale as plain data: what an axis (and a gate drawn on it) is expressed in.
//!
//! A gate drawn on a logicle axis lives in logicle space, so the gate must carry the scale to be tested
//! correctly; this is that description. It round-trips through a short text form (`arcsinh:150`,
//! `logicle:262144,0.5,4.5,0`, ...) used in saved workspaces.

use crate::flowjo::{Biex, WspLog};
use crate::hyperlog::Hyperlog;
use crate::logicle::Logicle;
use crate::transforms::{Arcsinh, Transform};

#[derive(Debug, Clone, PartialEq)]
pub enum ScaleSpec {
    /// Raw data values.
    Identity,
    /// `(x - min) / (max - min)`: FlowJo's linear axis.
    Linear { min: f64, max: f64 },
    /// `asinh(x / cofactor)` (the engine's arcsinh).
    Arcsinh { cofactor: f64 },
    Log { offset: f64, decades: f64 },
    Biex { neg: f64, width: f64, pos: f64, max: f64 },
    Logicle { t: f64, w: f64, m: f64, a: f64 },
    /// Bagwell's hyperlog in the Gating-ML 2.0 parameters ([`crate::hyperlog`]).
    Hyperlog { t: f64, w: f64, m: f64, a: f64 },
}

/// `(x - min) / (max - min)`.
#[derive(Debug, Clone, Copy)]
struct LinearScale {
    min: f64,
    span: f64,
}

impl Transform for LinearScale {
    fn forward(&self, x: f64) -> f64 {
        (x - self.min) / self.span
    }
    fn inverse(&self, y: f64) -> f64 {
        y * self.span + self.min
    }
    fn name(&self) -> &'static str {
        "linear"
    }
}

#[derive(Debug, Clone, Copy)]
struct IdentityScale;

impl Transform for IdentityScale {
    fn forward(&self, x: f64) -> f64 {
        x
    }
    fn inverse(&self, y: f64) -> f64 {
        y
    }
    fn name(&self) -> &'static str {
        "identity"
    }
}

impl ScaleSpec {
    pub fn is_identity(&self) -> bool {
        matches!(self, ScaleSpec::Identity)
    }

    pub fn build(&self) -> Result<Box<dyn Transform + Send + Sync>, String> {
        Ok(match *self {
            ScaleSpec::Identity => Box::new(IdentityScale),
            ScaleSpec::Linear { min, max } => {
                if !(max > min) || !min.is_finite() || !max.is_finite() {
                    return Err(format!("linear axis needs max > min (got {min}..{max})"));
                }
                Box::new(LinearScale { min, span: max - min })
            }
            ScaleSpec::Arcsinh { cofactor } => {
                if !(cofactor > 0.0) || !cofactor.is_finite() {
                    return Err(format!("arcsinh cofactor must be positive (got {cofactor})"));
                }
                Box::new(Arcsinh::new(cofactor))
            }
            ScaleSpec::Log { offset, decades } => Box::new(WspLog::new(offset, decades)?),
            ScaleSpec::Biex { neg, width, pos, max } => Box::new(Biex::new(neg, width, pos, max)?),
            ScaleSpec::Logicle { t, w, m, a } => Box::new(Logicle::new(t, w, m, a)?),
            ScaleSpec::Hyperlog { t, w, m, a } => Box::new(Hyperlog::new(t, w, m, a)?),
        })
    }

    /// The scale that shows `v / gain` exactly where this one shows `v`.
    pub fn for_divided(&self, gain: f64) -> ScaleSpec {
        match *self {
            ScaleSpec::Identity => ScaleSpec::Linear { min: 0.0, max: 1.0 / gain },
            ScaleSpec::Linear { min, max } => ScaleSpec::Linear { min: min / gain, max: max / gain },
            ScaleSpec::Arcsinh { cofactor } => ScaleSpec::Arcsinh { cofactor: cofactor / gain },
            ScaleSpec::Log { offset, decades } => ScaleSpec::Log { offset: offset / gain, decades },
            ScaleSpec::Biex { neg, width, pos, max } => ScaleSpec::Biex { neg, width, pos, max: max / gain },
            ScaleSpec::Logicle { t, w, m, a } => ScaleSpec::Logicle { t: t / gain, w, m, a },
            ScaleSpec::Hyperlog { t, w, m, a } => ScaleSpec::Hyperlog { t: t / gain, w, m, a },
        }
    }

    /// Short text form, the inverse of [`ScaleSpec::parse`].
    pub fn to_text(&self) -> String {
        match *self {
            ScaleSpec::Identity => "linear".into(),
            ScaleSpec::Linear { min, max } => format!("range:{min},{max}"),
            ScaleSpec::Arcsinh { cofactor } => format!("arcsinh:{cofactor}"),
            ScaleSpec::Log { offset, decades } => format!("log:{offset},{decades}"),
            ScaleSpec::Biex { neg, width, pos, max } => format!("biex:{neg},{width},{pos},{max}"),
            ScaleSpec::Logicle { t, w, m, a } => format!("logicle:{t},{w},{m},{a}"),
            ScaleSpec::Hyperlog { t, w, m, a } => format!("hyperlog:{t},{w},{m},{a}"),
        }
    }

    /// Parse the text form. Bare names written by the Java app (`Linear`, `Arcsinh`, `Logicle`, `Log`) are
    /// accepted with `None` for the parameters it did not store: `Ok((spec_with_defaults, true))` flags
    /// that defaults were assumed so the caller can say so.
    pub fn parse(s: &str) -> Result<(ScaleSpec, bool), String> {
        let (name, args) = match s.split_once(':') {
            Some((n, a)) => (n.trim().to_ascii_lowercase(), Some(a)),
            None => (s.trim().to_ascii_lowercase(), None),
        };
        let nums = |a: &str, want: usize| -> Result<Vec<f64>, String> {
            let v: Vec<f64> = a.split(',').map(|t| t.trim().parse::<f64>().map_err(|_| format!("bad number '{t}' in scale '{s}'"))).collect::<Result<_, _>>()?;
            if v.len() != want {
                return Err(format!("scale '{s}' needs {want} numbers"));
            }
            Ok(v)
        };
        Ok(match (name.as_str(), args) {
            ("linear" | "none" | "identity", None) => (ScaleSpec::Identity, false),
            ("range", Some(a)) => {
                let v = nums(a, 2)?;
                (ScaleSpec::Linear { min: v[0], max: v[1] }, false)
            }
            ("arcsinh", Some(a)) => (ScaleSpec::Arcsinh { cofactor: nums(a, 1)?[0] }, false),
            ("arcsinh", None) => (ScaleSpec::Arcsinh { cofactor: 150.0 }, true), // the engine's default cofactor
            ("log", Some(a)) => {
                let v = nums(a, 2)?;
                (ScaleSpec::Log { offset: v[0], decades: v[1] }, false)
            }
            // the old app's bare "Log" was GatingML log(T = 262144, M = 4.5): y = log10(x / T) / M + 1,
            // which is this scale with offset = T / 10^M and decades = M
            ("log", None) => (ScaleSpec::Log { offset: 262144.0 / 10f64.powf(4.5), decades: 4.5 }, true),
            ("biex", Some(a)) => {
                let v = nums(a, 4)?;
                (ScaleSpec::Biex { neg: v[0], width: v[1], pos: v[2], max: v[3] }, false)
            }
            ("logicle", Some(a)) => {
                let v = nums(a, 4)?;
                (ScaleSpec::Logicle { t: v[0], w: v[1], m: v[2], a: v[3] }, false)
            }
            ("hyperlog", Some(a)) => {
                let v = nums(a, 4)?;
                (ScaleSpec::Hyperlog { t: v[0], w: v[1], m: v[2], a: v[3] }, false)
            }
            ("logicle", None) => (ScaleSpec::Logicle { t: 262144.0, w: 0.5, m: 4.5, a: 0.0 }, true), // FlowJo/flowutils defaults
            _ => return Err(format!("unknown scale '{s}'")),
        })
    }
}

/// The classic 18-bit top of scale, for which 4.5 decades is the usual Logicle M.
pub const CLASSIC_TOP: f64 = 262_144.0;

/// Logicle decades (M) for a top of scale `t`: the classic 4.5 for an 18-bit range (T = 262,144), one more decade for
/// each decade of range above it, capped at 7 (wide-range instruments such as the BD FACSDiscover S8 or a Cytek
/// Aurora at 4,194,304 get 5.70). Never below 4.5.
pub fn logicle_decades_for_top(t: f64) -> f64 {
    if !(t > 0.0) || !t.is_finite() {
        return 4.5;
    }
    (4.5 + (t / CLASSIC_TOP).log10()).clamp(4.5, 7.0)
}

/// What [`logicle_width_from_negatives`] found.
#[derive(Debug, Clone, PartialEq)]
pub struct WidthEstimate {
    /// The width to use, in decades (always valid for `M`: `0 <= W <= M / 2`).
    pub w: f64,
    /// The reference negative value `r` (the 5th percentile of the negative values), when there were enough.
    pub r: Option<f64>,
    /// How many negative values the estimate was taken over.
    pub n_negative: usize,
    /// `None` when `w` is the paper's formula as computed; otherwise why it is not (too few negatives, so the default
    /// was kept; or the formula's value was clamped to the valid range).
    pub note: Option<String>,
}

/// Fewer negative values than this and the 5th percentile is not a measurement: the default width is kept (and said).
pub const MIN_NEGATIVES: usize = 20;

/// Logicle linear-region width W estimated from the data's negative values, as defined by Parks, Roederer & Moore,
/// "A new Logicle display method avoids deceptive effects of logarithmic scaling for low signals and compensated
/// data", Cytometry A 69A:541-551 (2006), doi:10.1002/cyto.a.20258: with `r` the reference negative value (the paper
/// uses the 5th percentile of the negative data, so that 95% of the negative events fall inside the linear region),
/// `W = (M - log10(T / |r|)) / 2`. Written from that definition (no code copied).
///
/// `values` are raw data values (any order; non-finite ones are ignored), `t` the top of scale, `m` the decades.
/// With fewer than [`MIN_NEGATIVES`] negative values the paper's estimate has nothing to stand on: `default_w` is
/// returned with a note (never silently). A result outside `0..=M/2` is clamped, with a note.
pub fn logicle_width_from_negatives(values: &[f64], t: f64, m: f64, default_w: f64) -> WidthEstimate {
    let mut neg: Vec<f64> = values.iter().copied().filter(|v| v.is_finite() && *v < 0.0).collect();
    let n_negative = neg.len();
    if !(t > 0.0 && t.is_finite()) {
        return WidthEstimate { w: default_w.clamp(0.0, m / 2.0), r: None, n_negative, note: Some(format!("the top of the scale is {t}: the default width {default_w} was kept")) };
    }
    if n_negative < MIN_NEGATIVES {
        return WidthEstimate { w: default_w.clamp(0.0, m / 2.0), r: None, n_negative, note: Some(format!("only {n_negative} negative value(s) (needs {MIN_NEGATIVES}): the default width {default_w} was kept")) };
    }
    neg.sort_by(f64::total_cmp);
    // the 5th percentile of the negative values: the value 5% of the way from the most negative one (linear
    // interpolation between order statistics, the usual type-7 definition)
    let h = 0.05 * (n_negative - 1) as f64;
    let (lo, frac) = (h.floor() as usize, h - h.floor());
    let r = neg[lo] + frac * (neg[(lo + 1).min(n_negative - 1)] - neg[lo]);
    let raw = (m - (t / r.abs()).log10()) / 2.0;
    let w = raw.clamp(0.0, m / 2.0);
    let note = if (w - raw).abs() > 1e-12 { Some(format!("the formula gave W = {raw:.3}, outside 0..{:.2} (M/2): clamped to {w:.3}", m / 2.0)) } else { None };
    WidthEstimate { w, r: Some(r), n_negative, note }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decades_follow_the_top_of_scale_and_stop_at_seven() {
        assert!((logicle_decades_for_top(262_144.0) - 4.5).abs() < 1e-12);
        assert!((logicle_decades_for_top(4_194_304.0) - (4.5 + 16f64.log10())).abs() < 1e-12);
        assert_eq!(logicle_decades_for_top(1e12), 7.0);
        assert_eq!(logicle_decades_for_top(1024.0), 4.5);
        assert_eq!(logicle_decades_for_top(f64::NAN), 4.5);
    }

    #[test]
    fn the_width_follows_the_papers_formula_from_the_fifth_percentile_of_the_negatives() {
        // negatives spread uniformly over -1000..0 (step 1): the 5th percentile of them is -950.05
        let mut v: Vec<f64> = (1..=1000).map(|k| -(k as f64)).collect();
        v.extend((0..5000).map(|k| k as f64 * 40.0));
        let e = logicle_width_from_negatives(&v, 262_144.0, 4.5, 0.5);
        let r = e.r.unwrap();
        assert!((r - (-950.05)).abs() < 1e-9, "r = {r}");
        let want = (4.5 - (262_144.0 / 950.05f64).log10()) / 2.0;
        assert!((e.w - want).abs() < 1e-12 && e.note.is_none(), "{e:?}");
        assert_eq!(e.n_negative, 1000);
        // the width it gives builds a valid Logicle that puts r inside the region around zero
        assert!(ScaleSpec::Logicle { t: 262_144.0, w: e.w, m: 4.5, a: 0.0 }.build().is_ok());
        // wider negatives need a wider linear region
        let wide: Vec<f64> = v.iter().map(|x| if *x < 0.0 { x * 10.0 } else { *x }).collect();
        assert!(logicle_width_from_negatives(&wide, 262_144.0, 4.5, 0.5).w > e.w + 0.4);
    }

    #[test]
    fn too_few_negatives_keep_the_default_and_say_so_and_extremes_are_clamped() {
        let v: Vec<f64> = (0..1000).map(|k| k as f64).chain([-5.0, -3.0]).collect();
        let e = logicle_width_from_negatives(&v, 262_144.0, 4.5, 0.5);
        assert_eq!((e.w, e.r), (0.5, None));
        assert!(e.note.unwrap().contains("only 2 negative"));
        // tiny negatives: the formula goes below 0
        let tiny: Vec<f64> = (1..=100).map(|k| -(k as f64) * 1e-3).collect();
        let e = logicle_width_from_negatives(&tiny, 262_144.0, 4.5, 0.5);
        assert_eq!(e.w, 0.0);
        assert!(e.note.unwrap().contains("clamped"));
        // huge negatives: above M/2
        let huge: Vec<f64> = (1..=100).map(|k| -(k as f64) * 1e6).collect();
        assert_eq!(logicle_width_from_negatives(&huge, 262_144.0, 4.5, 0.5).w, 2.25);
    }

    #[test]
    fn every_spec_round_trips_through_text_and_builds_a_working_transform() {
        let specs = [
            ScaleSpec::Identity,
            ScaleSpec::Linear { min: 0.0, max: 262144.0 },
            ScaleSpec::Arcsinh { cofactor: 5.0 },
            ScaleSpec::Log { offset: 1.0, decades: 4.0 },
            ScaleSpec::Biex { neg: 0.0, width: -10.0, pos: 4.41854, max: 262144.0 },
            ScaleSpec::Logicle { t: 262144.0, w: 0.5, m: 4.5, a: 0.0 },
            ScaleSpec::Hyperlog { t: 262144.0, w: 0.5, m: 4.5, a: 0.0 },
        ];
        for s in specs {
            let (back, assumed) = ScaleSpec::parse(&s.to_text()).unwrap();
            assert_eq!((&back, assumed), (&s, false), "{}", s.to_text());
            let t = s.build().unwrap();
            let y = t.forward(1234.5);
            assert!(y.is_finite(), "{s:?}");
            assert!((t.inverse(y) - 1234.5).abs() < 1e-3 * 1234.5, "{s:?}: {}", t.inverse(y));
        }
    }

    #[test]
    fn a_scale_for_divided_values_shows_them_where_the_undivided_ones_were() {
        for text in ["linear", "biex:0,-10,4.41854,262144", "biex:1,-100,4.5,1024"] {
            check(ScaleSpec::parse(text).unwrap().0);
        }
        check(ScaleSpec::Linear { min: -10.0, max: 1024.0 });
        check(ScaleSpec::Arcsinh { cofactor: 150.0 });
        check(ScaleSpec::Log { offset: 1.0, decades: 4.0 });
        check(ScaleSpec::Logicle { t: 262_144.0, w: 0.5, m: 4.5, a: 0.0 });
        check(ScaleSpec::Hyperlog { t: 10_000.0, w: 0.5, m: 4.5, a: 0.0 });
        fn check(s: ScaleSpec) {
            for gain in [0.5, 6.5536, 48.0] {
                let (a, b) = (s.build().unwrap(), s.for_divided(gain).build().unwrap());
                for v in [-50.0, 3.0, 700.0, 9000.0] {
                    let (x, y) = (a.forward(v), b.forward(v / gain));
                    assert!(!x.is_finite() && !y.is_finite() || (x - y).abs() <= 1e-6 * x.abs().max(1.0), "{s:?} gain {gain} at {v}: {x} {y}");
                }
            }
        }
    }

    #[test]
    fn bare_log_is_the_old_apps_gatingml_log_and_a_bad_biex_width_is_an_error_not_a_crash() {
        let (spec, assumed) = ScaleSpec::parse("Log").unwrap();
        assert!(assumed);
        let t = spec.build().unwrap();
        // GatingML log(T = 262144, M = 4.5): y = log10(x / T) / M + 1
        for x in [10.0f64, 500.0, 262144.0] {
            assert!((t.forward(x) - ((x / 262144.0).log10() / 4.5 + 1.0)).abs() < 1e-12);
        }
        for width in [-0.5, -0.1] {
            assert!(ScaleSpec::parse(&format!("biex:0,{width},4.41854,262144")).unwrap().0.build().is_err(), "width {width}");
        }
        assert!(ScaleSpec::parse("biex:0,-1,4.41854,262144").unwrap().0.build().is_ok());
    }

    #[test]
    fn java_bare_names_are_accepted_but_flag_assumed_parameters() {
        assert_eq!(ScaleSpec::parse("Linear").unwrap(), (ScaleSpec::Identity, false));
        assert_eq!(ScaleSpec::parse("Arcsinh").unwrap(), (ScaleSpec::Arcsinh { cofactor: 150.0 }, true));
        assert!(matches!(ScaleSpec::parse("Logicle").unwrap(), (ScaleSpec::Logicle { .. }, true)));
        assert!(ScaleSpec::parse("sqrt").is_err() && ScaleSpec::parse("arcsinh:abc").is_err() && ScaleSpec::parse("logicle:1,2").is_err());
        assert!(ScaleSpec::Linear { min: 5.0, max: 5.0 }.build().is_err());
        assert!(ScaleSpec::Arcsinh { cofactor: 0.0 }.build().is_err());
    }
}
