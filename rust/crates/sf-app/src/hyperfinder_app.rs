//! HyperFinder-like sortable gates as the app uses them (plan I6): a target population is reproduced inside a parent
//! population by a short chain of gates on the parent's events, found by `sf_core::hyperfinder`; the chain can be
//! added to the gating tree as `HyFi-` gates whose last node keeps every setting of the search (so it can be run
//! again), and is exported to FlowJo like any other gate.

use crate::session::Session;
use sf_core::hyperfinder::{hyperfinder, HyperResult, Settings, Shape};
use sf_core::json::Json;
use sf_core::scale::ScaleSpec;
use sf_gating::{Gate, NodeId};

/// Name prefix of the gates HyperFinder adds.
pub const PREFIX: &str = "HyFi-";

/// What a search was run on and what it found.
#[derive(Debug, Clone)]
pub struct HfRun {
    pub sample: usize,
    /// Population paths (below All Events): the events searched, and the population to reproduce.
    pub parent: Vec<String>,
    pub target: Vec<String>,
    /// The markers tried (channel names) and the scale each was searched on (the plots' default scale).
    pub channels: Vec<String>,
    pub scales: Vec<ScaleSpec>,
    pub settings: Settings,
    pub result: HyperResult,
    /// Each channel's extent in display space on the parent's events (to close open interval sides).
    pub extent: Vec<(f64, f64)>,
    /// Events of the parent population.
    pub n_events: usize,
}

fn find(session: &Session, sample: usize, path: &[String]) -> Result<NodeId, String> {
    if path.is_empty() {
        return Ok(sf_gating::GateTree::ROOT);
    }
    let refs: Vec<&str> = path.iter().map(String::as_str).collect();
    session.tree(sample).find(&refs).ok_or_else(|| format!("{} has no population '{}'", session.sample(sample).name, path.join(" > ")))
}

/// Run the search: `target` reproduced among the events of `parent` (both population paths of `sample`) on
/// `channels` (empty = every fluorescence, scatter and imaging parameter of the file that is not time, a raw detector
/// hidden by default, or derived from a map).
pub fn run(session: &mut Session, sample: usize, parent: &[String], target: &[String], channels: &[String], settings: &Settings) -> Result<HfRun, String> {
    settings.check()?;
    if sample >= session.samples().len() {
        return Err(format!("there is no sample {sample}"));
    }
    let (pn, tn) = (find(session, sample, parent)?, find(session, sample, target)?);
    let rows = session.population_rows(sample, pn)?;
    let in_target: std::collections::HashSet<usize> = session.population_rows(sample, tn)?.into_iter().collect();
    if rows.is_empty() {
        return Err(format!("'{}' has no events", if parent.is_empty() { "All Events".into() } else { parent.join(" > ") }));
    }
    let s = session.sample(sample);
    let channels: Vec<String> = if channels.is_empty() {
        let classes = s.param_classes();
        let hide_raw = sf_core::paramclass::hide_raw_by_default(&classes);
        use sf_core::paramclass::ParamClass as P;
        s.channels
            .iter()
            .zip(&classes)
            .filter(|(c, k)| !matches!(k, P::Time) && !(hide_raw && **k == P::RawDetector) && !c.starts_with(crate::sample::MAP_PREFIX) && !c.ends_with("-Residual"))
            .map(|(c, _)| c.clone())
            .collect()
    } else {
        for c in channels {
            if s.channel_index(c).is_none() {
                return Err(format!("{} has no channel '{c}'", s.name));
            }
        }
        channels.to_vec()
    };
    if channels.is_empty() {
        return Err("no channels to search".into());
    }
    let scales: Vec<ScaleSpec> = channels.iter().map(|c| session.default_scale_of(sample, c)).collect();
    let s = session.sample(sample);
    let tr: Vec<_> = scales.iter().map(|sc| sc.build()).collect::<Result<_, _>>()?;
    let cols: Vec<usize> = channels.iter().map(|c| s.channel_index(c).unwrap()).collect();
    let (d, dd, n) = (channels.len(), s.channels.len(), rows.len());
    let mut x = vec![0.0; n * d];
    for (e, &r) in rows.iter().enumerate() {
        for (k, &c) in cols.iter().enumerate() {
            x[e * d + k] = tr[k].forward(s.events[r * dd + c] as f64);
        }
    }
    let target_flags: Vec<bool> = rows.iter().map(|r| in_target.contains(r)).collect();
    let extent: Vec<(f64, f64)> = (0..d)
        .map(|k| (0..n).map(|e| x[e * d + k]).filter(|v| v.is_finite()).fold((f64::INFINITY, f64::NEG_INFINITY), |a, v| (a.0.min(v), a.1.max(v))))
        .collect();
    let result = hyperfinder(&x, n, d, &target_flags, &[], settings)?;
    Ok(HfRun { sample, parent: parent.to_vec(), target: target.to_vec(), channels, scales, settings: settings.clone(), result, extent, n_events: n })
}

impl HfRun {
    /// An open side of an interval or rectangle, closed well beyond the parent's events (gates need finite edges).
    fn close(&self, k: usize, lo: f64, hi: f64) -> (f64, f64) {
        let (a, b) = self.extent[k];
        let span = (b - a).abs().max(1.0);
        (if lo.is_finite() { lo } else { a - span }, if hi.is_finite() { hi } else { b + span })
    }

    /// The gates, each named (`HyFi-<name> 1`, ..., the last `HyFi-<name>`), in the scales they were found on;
    /// intervals and rectangles half-open.
    pub fn gates(&self, name: &str) -> Result<Vec<(String, Gate)>, String> {
        let base = format!("{PREFIX}{}", name.trim().trim_start_matches(PREFIX));
        let n = self.result.steps.len();
        self.result
            .steps
            .iter()
            .enumerate()
            .map(|(i, st)| {
                let g = match &st.shape {
                    Shape::Interval { col, lo, hi } => {
                        let (lo, hi) = self.close(*col, *lo, *hi);
                        Gate::interval(&self.channels[*col], lo, hi).map_err(|e| e.to_string())?.with_scales(self.scales[*col].clone(), ScaleSpec::Identity)
                    }
                    Shape::Rectangle { x, y, x0, x1, y0, y1 } => {
                        let ((x0, x1), (y0, y1)) = (self.close(*x, *x0, *x1), self.close(*y, *y0, *y1));
                        Gate::rectangle(&self.channels[*x], &self.channels[*y], x0, x1, y0, y1).map_err(|e| e.to_string())?.with_scales(self.scales[*x].clone(), self.scales[*y].clone())
                    }
                    Shape::Polygon { x, y, polygon } => Gate::polygon(&self.channels[*x], &self.channels[*y], polygon).map_err(|e| e.to_string())?.with_scales(self.scales[*x].clone(), self.scales[*y].clone()),
                };
                Ok((if i + 1 == n { base.clone() } else { format!("{base} {}", i + 1) }, g))
            })
            .collect()
    }

    /// The settings kept on the result node: enough to run the same search again.
    pub fn settings_json(&self) -> Json {
        let path = |p: &[String]| Json::Arr(p.iter().map(|s| Json::Str(s.clone())).collect());
        Json::obj()
            .with("method", Json::Str("hyperfinder".into()))
            .with("parent", path(&self.parent))
            .with("target", path(&self.target))
            .with("channels", path(&self.channels))
            .with("settings", self.settings.to_json())
            .with("validation_fbeta", self.result.steps.last().and_then(|s| s.validation).map_or(Json::Null, |v| Json::num(v.fbeta)))
    }

    /// A plain description of the strategy, step by step; `label` names a channel for the reader.
    pub fn describe(&self, label: &dyn Fn(&str) -> String) -> String {
        let r = &self.result;
        let s = &self.settings;
        let pct = |v: f64| format!("{:.1}%", 100.0 * v);
        let mut out = format!(
            "HyperFinder ({} gates, F-beta with beta = {}): {} of {} events used{}, split {} for finding the gates / {} for validating them (target: {} / {}), seed {}.\n",
            s.mode.key(),
            s.beta,
            r.n_used,
            self.n_events,
            if r.n_used < self.n_events { " (down-sampled, seeded)" } else { "" },
            r.n_train,
            r.n_validation,
            r.target_train,
            r.target_validation,
            s.seed
        );
        if !r.zero_variance.is_empty() {
            out.push_str(&format!("Left out (no variance on these events): {}.\n", r.zero_variance.iter().map(|&c| label(&self.channels[c])).collect::<Vec<_>>().join(", ")));
        }
        for (i, st) in r.steps.iter().enumerate() {
            let what = match &st.shape {
                Shape::Interval { col, lo, hi } => {
                    let inv = self.scales[*col].build().ok();
                    let raw = |v: f64| if v.is_finite() { inv.as_ref().map_or(v, |t| t.inverse(v)) } else { v };
                    let side = match (lo.is_finite(), hi.is_finite()) {
                        (true, true) => format!("{} <= {} < {}", short(raw(*lo)), label(&self.channels[*col]), short(raw(*hi))),
                        (true, false) => format!("{} >= {}", label(&self.channels[*col]), short(raw(*lo))),
                        (false, true) => format!("{} < {}", label(&self.channels[*col]), short(raw(*hi))),
                        _ => label(&self.channels[*col]),
                    };
                    format!("interval {side}")
                }
                Shape::Rectangle { x, y, .. } => format!("rectangle on {} vs {}", label(&self.channels[*x]), label(&self.channels[*y])),
                Shape::Polygon { x, y, polygon } => format!("{}-vertex convex polygon on {} vs {}", polygon.len(), label(&self.channels[*x]), label(&self.channels[*y])),
            };
            let v = st.validation.map_or(String::new(), |v| format!("; validation: precision {}, recall {}, F-beta {:.3}", pct(v.precision), pct(v.recall), v.fbeta));
            out.push_str(&format!("  {}. {what}: training precision {}, recall {}, F-beta {:.3}{v}\n", i + 1, pct(st.train.precision), pct(st.train.recall), st.train.fbeta));
        }
        out.push_str(&format!("On every event of the parent: precision {}, recall {}, F-beta {:.3} ({} events kept, {} of them target).", pct(r.all.precision), pct(r.all.recall), r.all.fbeta, r.all.kept, r.all.tp));
        if let Some(v) = r.steps.last().and_then(|s| s.validation) {
            let gap = r.steps.last().unwrap().train.fbeta - v.fbeta;
            if gap > 0.05 {
                out.push_str(&format!(" The validation F-beta is {gap:.2} below the training one: the gates fit these events more closely than new ones; fewer gates or more events would generalise better."));
            }
        }
        out
    }
}

fn short(v: f64) -> String {
    if v.abs() >= 100.0 { format!("{v:.0}") } else { format!("{v:.3}") }
}

/// Add the strategy under its parent population in `samples` as `HyFi-` gates (one undo step per sample); the last
/// gate keeps the settings. Returns (sample, last node, events) for each sample it was added to.
pub fn apply(session: &mut Session, run: &HfRun, name: &str, samples: &[usize]) -> Result<Vec<(usize, NodeId, usize)>, String> {
    let chain = run.gates(name)?;
    let settings = run.settings_json().write();
    let mut out = Vec::new();
    for &si in samples {
        let parent = find(session, si, &run.parent)?;
        let made = session.paste_gate_chain(si, parent, &chain)?;
        if let Some(&last) = made.last() {
            session.set_node_settings(si, last, Some(settings.clone()));
            out.push((si, last, session.count(si, last)));
        }
    }
    Ok(out)
}

/// The search kept on a `HyFi-` node, read back for a re-run: (parent, target, channels, settings).
pub fn saved_search(text: &str) -> Result<(Vec<String>, Vec<String>, Vec<String>, Settings), String> {
    let j = Json::parse(text).map_err(|e| format!("the saved search cannot be read: {e}"))?;
    let path = |k: &str| -> Vec<String> { j.get(k).and_then(Json::as_arr).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect()).unwrap_or_default() };
    let settings = Settings::from_json(j.get("settings").ok_or("the saved search has no settings")?)?;
    Ok((path("parent"), path("target"), path("channels"), settings))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sample::LoadedSample;
    use sf_core::rng::Rng;

    /// Events uniform on four markers; "Target" is a known box on A and C (and B above 4000), drawn as a Boolean of
    /// hand gates so the search must find it from the marker values alone.
    fn session() -> Session {
        let mut r = Rng::new(21);
        let n = 20_000;
        let chans = ["FSC-A", "A-A", "B-A", "C-A", "D-A"];
        let mut ev = Vec::with_capacity(n * chans.len());
        for _ in 0..n {
            ev.push((50_000.0 + 10_000.0 * r.next_f64()) as f32);
            for _ in 0..4 {
                ev.push((10_000.0 * r.next_f64()) as f32);
            }
        }
        let mut s = Session::new();
        let i = s.add_sample(LoadedSample::synthetic("hf.fcs", &chans, vec![262_144.0; 5], ev));
        // the target as an indexed population (its rows), as a clustering would give it
        let smp = s.sample(i);
        let d = smp.channels.len();
        let rows: Vec<u32> = (0..smp.n_events).filter(|&e| {
            let v = |c: usize| smp.events[e * d + c] as f64;
            (2000.0..6000.0).contains(&v(1)) && (3000.0..8000.0).contains(&v(3)) && v(2) >= 4000.0
        }).map(|e| e as u32).collect();
        s.set_index_population(i, sf_gating::GateTree::ROOT, "Target", rows).unwrap();
        s
    }

    #[test]
    fn a_known_box_is_found_added_as_hyfi_gates_that_keep_their_settings_and_exported_to_flowjo() {
        let mut s = session();
        let st = Settings { seed: 5, ..Settings::default() };
        let run = run(&mut s, 0, &[], &["Target".into()], &["A-A".into(), "B-A".into(), "C-A".into(), "D-A".into()], &st).unwrap();
        let last = run.result.steps.last().unwrap();
        let v = last.validation.unwrap();
        eprintln!("{}", run.describe(&|c| c.to_string()));
        assert!(run.result.all.fbeta > 0.97 && v.fbeta > 0.95, "{:?}", run.result);
        // on the plots' logicle scale, the gates are rectangles / intervals only
        assert!(run.result.steps.iter().all(|s| !matches!(s.shape, Shape::Polygon { .. })));
        let text = run.describe(&|c| c.to_string());
        assert!(text.contains("validation") && text.contains("seed 5"), "{text}");
        let made = apply(&mut s, &run, "Target", &[0]).unwrap();
        let (_, node, count) = made[0];
        assert_eq!(s.tree(0).name(node).unwrap(), "HyFi-Target");
        let truth = s.count(0, s.tree(0).find(&["Target"]).unwrap());
        assert!((count as f64 - truth as f64).abs() < 0.03 * truth as f64, "{count} vs {truth}");
        // every edge half-open, every gate in the plot scale
        let mut at = node;
        while let Some(p) = s.tree(0).parent(at).ok().flatten() {
            if let Some(g) = s.gate_of(0, at) {
                assert_eq!(g.edges, sf_gating::EdgeRule::HalfOpen);
                assert!(matches!(g.x_scale, ScaleSpec::Logicle { .. }));
            }
            at = p;
        }
        // the node keeps the search, which runs again to the same gates
        let saved = s.node_settings(0, node).unwrap();
        let (parent, target, channels, settings) = saved_search(&saved).unwrap();
        assert_eq!((parent.len(), target.clone(), settings.seed), (0, vec!["Target".to_string()], 5));
        let again = super::run(&mut s, 0, &parent, &target, &channels, &settings).unwrap();
        assert_eq!(again.result.steps, run.result.steps);
        // and through a saved workspace
        let ws = s.to_workspace_json();
        assert!(ws.write().contains("\"hyfi\""));
        // FlowJo export: the HyFi gates are ordinary gates there
        let (xml, notes) = s.to_wsp();
        assert!(xml.contains("HyFi-Target"), "{notes:?}");
        assert!(xml.contains("RectangleGate"), "the sortable gates are exported as rectangles/intervals");
    }

    #[test]
    fn bad_requests_are_refused_plainly() {
        let mut s = session();
        assert!(run(&mut s, 0, &[], &["Nope".into()], &[], &Settings::default()).unwrap_err().contains("no population"));
        assert!(run(&mut s, 0, &[], &["Target".into()], &["X-A".into()], &Settings::default()).unwrap_err().contains("no channel"));
        assert!(run(&mut s, 3, &[], &["Target".into()], &[], &Settings::default()).is_err());
        assert!(saved_search("{").is_err());
    }
}
