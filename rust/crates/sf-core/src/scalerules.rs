//! Per-cytometer scaling rules (plan I4): "on this instrument, channels like this are shown on that scale".
//!
//! A rule has an optional instrument filter (a piece of `$CYT`, any case), a condition on the channel (name
//! contains / starts with / ends with / matches a regular expression / is of a parameter class), and a transform with
//! its parameters. The first rule that matches a channel decides its default scale; channels no rule matches keep the
//! app's built-in default. A Logicle rule may leave W to be estimated from the channel's negative values (Parks et al.
//! 2006, see [`crate::scale::logicle_width_from_negatives`]) and M to follow the top of scale (up to 7 decades).
//!
//! Rules are behaviour in the spirit of FlowJo's advanced transform settings, written from its public description; no
//! code is shared with any other program.

use crate::json::Json;
use crate::miniregex::Regex;
use crate::paramclass::ParamClass;
use crate::scale::{logicle_decades_for_top, logicle_width_from_negatives, ScaleSpec};

#[derive(Debug, Clone, PartialEq)]
pub enum Condition {
    Contains(String),
    StartsWith(String),
    EndsWith(String),
    Regex(Regex),
    Class(ParamClass),
}

impl Condition {
    pub fn kind(&self) -> &'static str {
        match self {
            Condition::Contains(_) => "contains",
            Condition::StartsWith(_) => "starts_with",
            Condition::EndsWith(_) => "ends_with",
            Condition::Regex(_) => "regex",
            Condition::Class(_) => "class",
        }
    }

    pub fn value(&self) -> String {
        match self {
            Condition::Contains(s) | Condition::StartsWith(s) | Condition::EndsWith(s) => s.clone(),
            Condition::Regex(r) => r.as_str().to_string(),
            Condition::Class(c) => c.key().to_string(),
        }
    }

    /// Build from its kind word and value (text conditions ignore case).
    pub fn parse(kind: &str, value: &str) -> Result<Condition, String> {
        Ok(match kind.trim().to_ascii_lowercase().as_str() {
            "contains" => Condition::Contains(value.to_string()),
            "starts_with" | "starts" | "prefix" => Condition::StartsWith(value.to_string()),
            "ends_with" | "ends" | "suffix" => Condition::EndsWith(value.to_string()),
            "regex" => Condition::Regex(Regex::new(value, true).map_err(|e| format!("pattern '{value}': {e}"))?),
            "class" | "type" | "channel_type" => Condition::Class(ParamClass::from_key(value).ok_or_else(|| format!("unknown channel type '{value}' (one of: {})", crate::paramclass::ALL.iter().map(|c| c.key()).collect::<Vec<_>>().join(", ")))?),
            other => return Err(format!("unknown condition '{other}' (contains, starts_with, ends_with, regex, class)")),
        })
    }

    pub fn matches(&self, channel: &str, class: ParamClass) -> bool {
        let low = channel.to_lowercase();
        match self {
            Condition::Contains(s) => !s.is_empty() && low.contains(&s.to_lowercase()),
            Condition::StartsWith(s) => !s.is_empty() && low.starts_with(&s.to_lowercase()),
            Condition::EndsWith(s) => !s.is_empty() && low.ends_with(&s.to_lowercase()),
            Condition::Regex(r) => r.is_match(channel),
            Condition::Class(c) => *c == class,
        }
    }

    pub fn describe(&self) -> String {
        match self {
            Condition::Contains(s) => format!("name contains \"{s}\""),
            Condition::StartsWith(s) => format!("name starts with \"{s}\""),
            Condition::EndsWith(s) => format!("name ends with \"{s}\""),
            Condition::Regex(r) => format!("name matches /{}/", r.as_str()),
            Condition::Class(c) => format!("channel type is {}", c.label()),
        }
    }
}

/// The transform a rule gives. `None` parameters are worked out per channel: the top of scale from the channel's
/// range, M from the top ([`logicle_decades_for_top`]), W from the negative values.
#[derive(Debug, Clone, PartialEq)]
pub enum RuleTransform {
    Linear,
    Log { decades: f64 },
    Arcsinh { cofactor: f64 },
    Logicle { t: Option<f64>, w: Option<f64>, m: Option<f64>, a: f64 },
}

impl RuleTransform {
    pub fn describe(&self) -> String {
        let opt = |v: &Option<f64>, auto: &str| v.map_or(auto.to_string(), |x| format!("{x}"));
        match self {
            RuleTransform::Linear => "linear".into(),
            RuleTransform::Log { decades } => format!("log, {decades} decades"),
            RuleTransform::Arcsinh { cofactor } => format!("arcsinh, cofactor {cofactor}"),
            RuleTransform::Logicle { t, w, m, a } => format!("logicle T={} W={} M={} A={a}", opt(t, "channel range"), opt(w, "from the negatives"), opt(m, "from T (up to 7)")),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ScaleRule {
    /// A piece of `$CYT` (any case); empty = every instrument.
    pub cytometer: String,
    pub condition: Condition,
    pub transform: RuleTransform,
}

/// What a rule made of one channel.
#[derive(Debug, Clone, PartialEq)]
pub struct Resolved {
    pub spec: ScaleSpec,
    /// Which rule (0-based).
    pub rule: usize,
    /// The width was wanted from the data but these held too few negative values, so the usual one stands in.
    pub guessed: bool,
    /// Anything worked out or assumed (W estimated, too few negatives, ...), for the user to read.
    pub notes: Vec<String>,
}

impl ScaleRule {
    pub fn applies(&self, channel: &str, cyt: &str, class: ParamClass) -> bool {
        (self.cytometer.trim().is_empty() || cyt.to_lowercase().contains(&self.cytometer.trim().to_lowercase())) && self.condition.matches(channel, class)
    }

    pub fn describe(&self) -> String {
        let on = if self.cytometer.trim().is_empty() { "any instrument".to_string() } else { format!("$CYT contains \"{}\"", self.cytometer.trim()) };
        format!("{on}, {}: {}", self.condition.describe(), self.transform.describe())
    }

    pub fn to_json(&self) -> Json {
        let mut t = Json::obj();
        t = match &self.transform {
            RuleTransform::Linear => t.with("kind", Json::Str("linear".into())),
            RuleTransform::Log { decades } => t.with("kind", Json::Str("log".into())).with("decades", Json::num(*decades)),
            RuleTransform::Arcsinh { cofactor } => t.with("kind", Json::Str("arcsinh".into())).with("cofactor", Json::num(*cofactor)),
            RuleTransform::Logicle { t: tt, w, m, a } => {
                let mut o = t.with("kind", Json::Str("logicle".into())).with("a", Json::num(*a));
                for (k, v) in [("t", tt), ("w", w), ("m", m)] {
                    o = o.with(k, v.map_or(Json::Str("auto".into()), Json::num));
                }
                o
            }
        };
        Json::obj().with("cytometer", Json::Str(self.cytometer.clone())).with("condition", Json::Str(self.condition.kind().into())).with("value", Json::Str(self.condition.value())).with("transform", t)
    }

    pub fn from_json(j: &Json) -> Result<ScaleRule, String> {
        let cytometer = j.get("cytometer").and_then(Json::as_str).unwrap_or("").to_string();
        let kind = j.get("condition").and_then(Json::as_str).ok_or("a rule needs 'condition' (contains, starts_with, ends_with, regex, class)")?;
        let value = j.get("value").and_then(Json::as_str).ok_or("a rule needs 'value' (the text, pattern or channel type)")?;
        let condition = Condition::parse(kind, value)?;
        let t = j.get("transform").ok_or("a rule needs 'transform'")?;
        let tk = t.get("kind").and_then(Json::as_str).ok_or("the transform needs 'kind' (linear, log, arcsinh, logicle)")?;
        let num = |k: &str| t.get(k).and_then(Json::as_f64);
        // a number, or "auto" / missing = work it out per channel
        let auto = |k: &str| -> Result<Option<f64>, String> {
            match t.get(k) {
                None | Some(Json::Null) => Ok(None),
                Some(Json::Str(s)) if s.eq_ignore_ascii_case("auto") => Ok(None),
                Some(v) => v.as_f64().map(Some).ok_or_else(|| format!("logicle '{k}' must be a number or \"auto\"")),
            }
        };
        let transform = match tk.to_ascii_lowercase().as_str() {
            "linear" => RuleTransform::Linear,
            "log" => RuleTransform::Log { decades: num("decades").unwrap_or(4.5) },
            "arcsinh" => RuleTransform::Arcsinh { cofactor: num("cofactor").ok_or("arcsinh needs 'cofactor'")? },
            "logicle" => RuleTransform::Logicle { t: auto("t")?, w: auto("w")?, m: auto("m")?, a: num("a").unwrap_or(0.0) },
            other => return Err(format!("unknown transform '{other}' (linear, log, arcsinh, logicle)")),
        };
        let rule = ScaleRule { cytometer, condition, transform };
        // the fixed parameters must make a valid scale on their own
        rule.check()?;
        Ok(rule)
    }

    /// Fixed parameters that can never build a scale are refused when the rule is made, not when a file is opened.
    pub fn check(&self) -> Result<(), String> {
        match self.transform {
            RuleTransform::Log { decades } if !(decades > 0.0 && decades <= 10.0) => Err(format!("log decades must be in 0..10 (got {decades})")),
            RuleTransform::Arcsinh { cofactor } if !(cofactor > 0.0 && cofactor.is_finite()) => Err(format!("arcsinh cofactor must be positive (got {cofactor})")),
            RuleTransform::Logicle { t, w, m, a } => {
                if t.is_some_and(|t| !(t > 0.0 && t.is_finite())) || w.is_some_and(|w| !(0.0..=3.5).contains(&w)) || m.is_some_and(|m| !(m > 0.0 && m <= 10.0)) || !(a.is_finite() && a >= 0.0 && a <= 3.0) {
                    return Err(format!("logicle parameters out of range ({})", self.transform.describe()));
                }
                if let (Some(w), Some(m)) = (w, m) {
                    if 2.0 * w > m {
                        return Err(format!("logicle needs 2W <= M (W={w}, M={m})"));
                    }
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// This rule's scale for a channel with top of range `range`; `values` (raw) are needed only for W "from the
    /// negatives" (without them the usual 0.5 is used, and said).
    pub fn make(&self, range: f64, values: Option<&[f64]>) -> Result<(ScaleSpec, Vec<String>), String> {
        let top = if range > 0.0 && range.is_finite() { range } else { crate::scale::CLASSIC_TOP };
        let mut notes = Vec::new();
        let spec = match self.transform {
            RuleTransform::Linear => ScaleSpec::Identity,
            RuleTransform::Arcsinh { cofactor } => ScaleSpec::Arcsinh { cofactor },
            RuleTransform::Log { decades } => ScaleSpec::Log { offset: top / 10f64.powf(decades), decades },
            RuleTransform::Logicle { t, w, m, a } => {
                let t = t.unwrap_or(top);
                let m = m.unwrap_or_else(|| logicle_decades_for_top(t));
                let w = match w {
                    Some(w) => w,
                    None => match values {
                        Some(v) => {
                            let e = logicle_width_from_negatives(v, t, m, 0.5);
                            match (&e.note, e.r) {
                                (Some(n), _) => notes.push(format!("W: {n}")),
                                (None, Some(r)) => notes.push(format!("W = {:.3} from the 5th percentile of {} negative values ({r:.1})", e.w, e.n_negative)),
                                _ => {}
                            }
                            e.w
                        }
                        None => {
                            notes.push("W: no data to estimate it from, the usual 0.5 was used".into());
                            0.5
                        }
                    },
                };
                // a valid Logicle: W at most M/2, A at most M - 2W
                let w = w.min(m / 2.0);
                ScaleSpec::Logicle { t, w, m, a: a.min(m - 2.0 * w) }
            }
        };
        spec.build()?;
        Ok((spec, notes))
    }
}

/// The scale the first matching rule gives a channel, or `None` when no rule matches (keep the built-in default).
/// A rule whose scale cannot be built is skipped with a note in the next rule's result (never silently).
pub fn resolve(rules: &[ScaleRule], channel: &str, cyt: &str, class: ParamClass, range: f64, values: Option<&[f64]>) -> Option<Resolved> {
    let mut skipped = Vec::new();
    for (i, r) in rules.iter().enumerate() {
        if !r.applies(channel, cyt, class) {
            continue;
        }
        match r.make(range, values) {
            Ok((spec, mut notes)) => {
                skipped.append(&mut notes);
                let guessed = matches!(r.transform, RuleTransform::Logicle { w: None, .. }) && skipped.iter().any(|n| n.starts_with("W: "));
                return Some(Resolved { spec, rule: i, guessed, notes: skipped });
            }
            Err(e) => skipped.push(format!("rule {} skipped: {e}", i + 1)),
        }
    }
    None
}

pub fn rules_to_json(rules: &[ScaleRule]) -> Json {
    Json::Arr(rules.iter().map(ScaleRule::to_json).collect())
}

pub fn rules_from_json(j: &Json) -> Result<Vec<ScaleRule>, String> {
    j.as_arr().ok_or("the rules must be a list")?.iter().enumerate().map(|(i, r)| ScaleRule::from_json(r).map_err(|e| format!("rule {}: {e}", i + 1))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paramclass::classify;

    fn rule(cyt: &str, kind: &str, value: &str, t: RuleTransform) -> ScaleRule {
        ScaleRule { cytometer: cyt.into(), condition: Condition::parse(kind, value).unwrap(), transform: t }
    }

    #[test]
    fn the_first_matching_rule_wins_and_the_instrument_filter_holds() {
        let rules = vec![
            rule("S8", "class", "imaging", RuleTransform::Linear),
            rule("S8", "regex", "^(UV|V|B|YG|R)[0-9]+-A$", RuleTransform::Arcsinh { cofactor: 2000.0 }),
            rule("", "starts_with", "PE", RuleTransform::Logicle { t: None, w: Some(1.0), m: None, a: 0.0 }),
        ];
        let s8 = "BD FACSDiscover S8";
        let class = |c: &str, cyt: &str| classify(c, cyt, false);
        let r = resolve(&rules, "ImgBArea", s8, class("ImgBArea", s8), 1e6, None).unwrap();
        assert_eq!((r.rule, r.spec), (0, ScaleSpec::Identity));
        assert_eq!(resolve(&rules, "V7-A", s8, class("V7-A", s8), 4e6, None).unwrap().spec, ScaleSpec::Arcsinh { cofactor: 2000.0 });
        // the same detector name on another instrument: the S8 rules do not apply, nothing else matches
        assert!(resolve(&rules, "V7-A", "Aurora", class("V7-A", "Aurora"), 4e6, None).is_none());
        // a rule for every instrument; T from the range, M from T
        let r = resolve(&rules, "PE-Cy7-A", "Aurora", class("PE-Cy7-A", "Aurora"), 4_194_304.0, None).unwrap();
        match r.spec {
            ScaleSpec::Logicle { t, w, m, a } => {
                assert_eq!((t, w, a), (4_194_304.0, 1.0, 0.0));
                assert!((m - logicle_decades_for_top(4_194_304.0)).abs() < 1e-12);
            }
            other => panic!("{other:?}"),
        }
        assert!(resolve(&rules, "FITC-A", "Aurora", ParamClass::Fluorescence, 1e6, None).is_none());
    }

    #[test]
    fn logicle_width_from_the_data_is_estimated_and_noted() {
        let r = rule("", "class", "fluorescence", RuleTransform::Logicle { t: Some(262_144.0), w: None, m: Some(4.5), a: 0.0 });
        let v: Vec<f64> = (1..=1000).map(|k| -(k as f64)).chain((0..4000).map(|k| k as f64 * 50.0)).collect();
        let (spec, notes) = r.make(262_144.0, Some(&v)).unwrap();
        let ScaleSpec::Logicle { w, .. } = spec else { panic!() };
        let want = (4.5 - (262_144.0 / 950.05f64).log10()) / 2.0;
        assert!((w - want).abs() < 1e-12, "{w}");
        assert!(notes[0].contains("5th percentile"), "{notes:?}");
        // no data: 0.5, said
        let (spec, notes) = r.make(262_144.0, None).unwrap();
        assert!(matches!(spec, ScaleSpec::Logicle { w, .. } if w == 0.5) && notes[0].contains("no data"));
    }

    #[test]
    fn rules_round_trip_through_json_and_bad_ones_are_refused() {
        let rules = vec![
            rule("Discover S8", "regex", "-T$", RuleTransform::Linear),
            rule("", "contains", "cd45", RuleTransform::Logicle { t: None, w: None, m: Some(5.0), a: 0.5 }),
            rule("aurora", "ends_with", "-A", RuleTransform::Arcsinh { cofactor: 6000.0 }),
            rule("", "starts_with", "Fx-", RuleTransform::Log { decades: 4.0 }),
        ];
        let text = rules_to_json(&rules).write();
        let back = rules_from_json(&Json::parse(&text).unwrap()).unwrap();
        assert_eq!(back, rules);
        for bad in [
            r#"[{"condition":"regex","value":"(ab","transform":{"kind":"linear"}}]"#,
            r#"[{"condition":"class","value":"plasma","transform":{"kind":"linear"}}]"#,
            r#"[{"condition":"contains","value":"x","transform":{"kind":"logicle","w":3,"m":4.5}}]"#,
            r#"[{"condition":"contains","value":"x","transform":{"kind":"arcsinh","cofactor":0}}]"#,
            r#"[{"condition":"contains","value":"x","transform":{"kind":"sqrt"}}]"#,
        ] {
            assert!(rules_from_json(&Json::parse(bad).unwrap()).is_err(), "{bad}");
        }
        // text conditions ignore case; an empty one matches nothing
        assert!(Condition::parse("contains", "CD45").unwrap().matches("BV510-A cd45", ParamClass::Fluorescence));
        assert!(!Condition::parse("contains", "").unwrap().matches("x", ParamClass::Fluorescence));
    }
}
