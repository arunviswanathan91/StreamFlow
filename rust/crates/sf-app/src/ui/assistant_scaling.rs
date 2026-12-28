//! Scaling (plan I4) and parameter classes (plan I5), in the app and for AI agents.
//!
//! - Scaling rules per cytometer (`sf_core::scalerules`): saved for new workspaces; applied to the open one only on
//!   request. A plot opens on the rule's scale only for channels a rule matched, so with no rules every plot is
//!   exactly as before.
//! - Logicle W from the negatives (Parks, Roederer & Moore, Cytometry A 2006, doi:10.1002/cyto.a.20258) for one
//!   channel of a population, on request.
//! - Auto range per workspace (`Session::robust_range`).
//! - `parameter_classes`: what each parameter is (unmixed by software or by the instrument, raw detector, imaging),
//!   and `reunmix_from_file`: the file's own acquisition matrix applied again by OLS. BD's SpectralFX unmixing is
//!   proprietary: the instrument's unmixed parameters are kept as written and never claimed to be reproduced.

use super::App;
use crate::assist::ToolOutput;
use sf_core::json::Json;
use sf_core::paramclass::ParamClass;
use sf_core::scale::{logicle_decades_for_top, logicle_width_from_negatives, ScaleSpec};
use sf_core::scalerules::{resolve, rules_from_json, rules_to_json, ScaleRule};

type R<T> = Result<T, String>;

impl App {
    /// Every sample's channels resolved by `rules` again (replacing what earlier rules gave); the lines say what.
    fn apply_rules_to_workspace(&mut self, rules: &[ScaleRule]) -> Vec<String> {
        self.session.scale_defaults.clear();
        self.session.scale_guessed.clear();
        let mut lines = Vec::new();
        let all: Vec<usize> = (0..self.session.samples().len()).collect();
        for &i in &all {
            lines.extend(self.session.apply_scale_rules(rules, i, &all));
        }
        self.session.scale_notes = lines.clone();
        lines
    }

    /// Logicle W for `chan` from the population's negative values; T, M and A from `current` when it is a Logicle
    /// scale, else T = the channel's range and M from T.
    fn estimate_width(&mut self, sample: usize, node: sf_gating::NodeId, chan: &str, current: &ScaleSpec) -> R<(ScaleSpec, String)> {
        let values = self.session.population_values(sample, node, chan)?;
        let range = self.session.sample(sample).range_of(chan);
        let (t, m, a, w0) = match current {
            ScaleSpec::Logicle { t, w, m, a } => (*t, *m, *a, *w),
            _ => (range, logicle_decades_for_top(range), 0.0, 0.5),
        };
        let e = logicle_width_from_negatives(&values, t, m, w0);
        let spec = ScaleSpec::Logicle { t, w: e.w, m, a };
        spec.build()?;
        let text = format!(
            "{chan}: logicle W = {:.3} (T {t}, M {m:.2}){}{}",
            e.w,
            e.r.map_or(String::new(), |r| format!(", from r = {r:.1}, the 5th percentile of {} negative value(s)", e.n_negative)),
            e.note.as_ref().map_or(String::new(), |n| format!(" ({n})"))
        );
        Ok((spec, text))
    }

    pub(super) fn run_scaling_tool(&mut self, name: &str, input: &Json) -> Option<ToolOutput> {
        let r = match name {
            "parameter_classes" => self.t_param_classes(input),
            "reunmix_from_file" => self.t_reunmix(input),
            "scale_rules" => self.t_scale_rules(input),
            _ => return None,
        };
        Some(r.map(ToolOutput::ok).unwrap_or_else(ToolOutput::err))
    }

    fn t_param_classes(&mut self, input: &Json) -> R<String> {
        let si = self.sample_arg(input)?;
        let s = self.session.sample(si);
        let cyt = s.cytometer();
        let classes = s.param_classes();
        let mut t = format!("{} ($CYT \"{}\"): {} parameters.\n", s.name, cyt, s.channels.len());
        for cls in sf_core::paramclass::ALL {
            let names: Vec<String> = s.channels.iter().zip(&classes).filter(|(_, c)| **c == cls).map(|(n, _)| n.clone()).collect();
            if !names.is_empty() {
                t.push_str(&format!("  {} ({}): {}\n", cls.label(), names.len(), names.join(", ")));
            }
        }
        if s.hides_raw_detectors() {
            t.push_str("Raw detectors are hidden from the parameter lists by default (unmixed parameters exist); each list has Show raw detectors.\n");
        }
        if classes.contains(&ParamClass::HwUnmixed) {
            t.push_str("Parameters unmixed by the instrument (BD SpectralFX, proprietary) are kept exactly as written; StreamFLOW does not reproduce that unmixing.\n");
        }
        if classes.contains(&ParamClass::Imaging) {
            t.push_str("Imaging parameters are never used as spectral detectors.\n");
        }
        match s.acquisition_matrix() {
            Some(Ok(m)) => t.push_str(&format!("The file carries an acquisition matrix ({}: {} dyes x {} detectors): reunmix_from_file applies it again by ordinary least squares as Unmix- channels, beside the instrument's.\n", m.keyword, m.fluors.len(), m.detectors.len())),
            Some(Err(e)) => t.push_str(&format!("The file has a matrix keyword that could not be read: {e}\n")),
            None => t.push_str("The file carries no acquisition matrix.\n"),
        }
        Ok(t)
    }

    fn t_reunmix(&mut self, input: &Json) -> R<String> {
        let n = self.session.samples().len();
        let samples: Vec<usize> = match input.get("samples").and_then(Json::as_arr) {
            Some(a) => a.iter().filter_map(Json::as_f64).filter(|&x| x >= 0.0 && x.fract() == 0.0 && (x as usize) < n).map(|x| x as usize).collect(),
            None => (0..n).filter(|&i| self.session.sample(i).acquisition_matrix().is_some()).collect(),
        };
        if samples.is_empty() {
            return Err("no sample carries an acquisition matrix (parameter_classes says which do)".into());
        }
        let mut t = String::from("Re-unmixed by ordinary least squares with each file's own acquisition matrix (no autofluorescence term). The instrument's unmixed parameters are kept as written; compare them with the Unmix- channels.\n");
        let mut first = None;
        for i in samples {
            match crate::spectral_app::unmix_from_file_matrix(&mut self.session, i) {
                Ok((r, m)) => {
                    first.get_or_insert(i);
                    t.push_str(&format!("  {}: {} events, {} dyes over {} detectors, median residual {:.1}, condition number {:.1}\n", r.sample, r.n_events, m.f(), m.d(), r.median_residual, m.qc.condition));
                }
                Err(e) => t.push_str(&format!("  {}: {e}\n", self.session.sample(i).name)),
            }
        }
        if first.is_none() {
            return Err(t.trim_end().to_string());
        }
        self.status = "Re-unmixed from the files' own matrices (OLS).".into();
        Ok(t.trim_end().to_string())
    }

    fn t_scale_rules(&mut self, input: &Json) -> R<String> {
        let action = input.get("action").and_then(Json::as_str).unwrap_or("list");
        let rules_in = || -> R<Vec<ScaleRule>> {
            match input.get("rules") {
                Some(j) => rules_from_json(j),
                None => Ok(crate::scale_rules::current()),
            }
        };
        let listing = |rules: &[ScaleRule]| -> String {
            if rules.is_empty() {
                return "No scaling rules: every channel opens on the built-in scale.".into();
            }
            rules.iter().enumerate().map(|(k, r)| format!("  {}. {}", k + 1, r.describe())).collect::<Vec<_>>().join("\n")
        };
        match action {
            "list" => {
                let rules = crate::scale_rules::current();
                Ok(format!("Saved rules (first match wins):\n{}\nThis workspace: {} channel(s) on a rule's scale; auto range leaves out far outliers: {}.\nAs JSON: {}", listing(&rules), self.session.scale_defaults.len(), self.session.robust_range, rules_to_json(&rules).write()))
            }
            "set" => {
                let rules = match input.get("rules") {
                    Some(j) => rules_from_json(j)?,
                    None => return Err("set needs 'rules' (a list; [] removes them all)".into()),
                };
                crate::scale_rules::set(rules.clone())?;
                Ok(format!("Saved {} rule(s); new workspaces use them (apply puts them on this one):\n{}", rules.len(), listing(&rules)))
            }
            "preview" => {
                let rules = rules_in()?;
                let si = self.sample_arg(input)?;
                let s = self.session.sample(si);
                let (cyt, classes, d) = (s.cytometer(), s.param_classes(), s.channels.len());
                let mut t = format!("{} under {} rule(s) (nothing changed):\n", s.name, rules.len());
                for (c, name) in s.channels.iter().enumerate() {
                    let values: Vec<f64> = (0..s.n_events).map(|r| s.events[r * d + c] as f64).collect();
                    match resolve(&rules, name, &cyt, classes[c], s.ranges[c], Some(&values)) {
                        Some(r) => t.push_str(&format!("  {name}: rule {} -> {}{}\n", r.rule + 1, r.spec.to_text(), if r.notes.is_empty() { String::new() } else { format!(" ({})", r.notes.join("; ")) })),
                        None => t.push_str(&format!("  {name}: no rule, built-in {}\n", crate::session::default_scale(name, s.ranges[c]).to_text())),
                    }
                }
                Ok(t.trim_end().to_string())
            }
            "apply" => {
                let rules = rules_in()?;
                let lines = self.apply_rules_to_workspace(&rules);
                Ok(format!("{} channel(s) of this workspace now open on a rule's scale (graphs already open keep theirs; saved with the workspace):\n{}", lines.len(), lines.iter().map(|l| format!("  {l}")).collect::<Vec<_>>().join("\n")))
            }
            "clear" => {
                self.session.scale_defaults.clear();
                self.session.scale_guessed.clear();
                self.session.scale_notes.clear();
                Ok("This workspace's channels open on the built-in scales again.".into())
            }
            "robust_range" => {
                let on = input.get("on").and_then(Json::as_bool).ok_or("robust_range needs 'on' (true or false)")?;
                self.session.robust_range = on;
                Ok(format!("Auto range of this workspace {}.", if on { "now leaves out a few events far beyond the rest" } else { "covers every event again (min to max, 1% padding)" }))
            }
            "estimate_width" => {
                let si = self.sample_arg(input)?;
                let chan = input.get("channel").and_then(Json::as_str).ok_or("estimate_width needs 'channel'")?;
                let chan = self.channel_arg(si, chan)?;
                let path = super::assistant_tools::path_arg(input, "population")?;
                let node = self.node_at(si, &path)?;
                let current = self.session.default_scale_of(si, &chan);
                let (spec, text) = self.estimate_width(si, node, &chan, &current)?;
                let mut out = format!("{text}. Scale: {}.", spec.to_text());
                if input.get("apply").and_then(Json::as_bool).unwrap_or(false) {
                    self.session.scale_defaults.insert(chan.clone(), spec.clone());
                    self.session.scale_guessed.remove(&chan);
                    let ids: Vec<u64> = self.session.windows.iter().filter(|w| w.sample == si && (w.x_chan == chan || w.y_chan == chan)).map(|w| w.id).collect();
                    for id in &ids {
                        if let Some(w) = self.session.window_mut(*id) {
                            if w.x_chan == chan {
                                w.x_scale = spec.clone();
                            }
                            if w.y_chan == chan {
                                w.y_scale = spec.clone();
                            }
                        }
                        self.refit_window(*id);
                    }
                    out.push_str(&format!(" {chan} now opens on it in this workspace ({} open graph(s) changed).", ids.len()));
                } else {
                    out.push_str(" Nothing changed (apply true puts it on the channel).");
                }
                Ok(out)
            }
            a => Err(format!("action must be list, set, preview, apply, clear, robust_range or estimate_width, not '{a}'")),
        }
    }
}
