//! `hyperfinder` for AI agents (plan I6): a population reproduced inside its parent by gates a sorter accepts, with
//! the training and validation scores, then added as `HyFi-` gates that keep their settings for a re-run. Method:
//! `sf_core::hyperfinder`; the run and the gates: `crate::hyperfinder_app`.

use super::App;
use crate::assist::ToolOutput;
use crate::hyperfinder_app::{apply, run, saved_search};
use sf_core::hyperfinder::Settings;
use sf_core::json::Json;

type R<T> = Result<T, String>;

impl App {
    pub(super) fn run_hyperfinder_tool(&mut self, name: &str, input: &Json) -> Option<ToolOutput> {
        let r = match name {
            "hyperfinder" => self.t_hyperfinder(input),
            _ => return None,
        };
        Some(r.map(ToolOutput::ok).unwrap_or_else(ToolOutput::err))
    }

    fn t_hyperfinder(&mut self, input: &Json) -> R<String> {
        let si = self.sample_arg(input)?;
        let path = |k: &str| super::assistant_tools::path_arg(input, k);
        // a re-run of a HyFi- gate's saved search
        if input.get("rerun").is_some() {
            let p = path("rerun")?;
            let node = self.node_at(si, &p)?;
            let text = self.session.node_settings(si, node).ok_or_else(|| format!("'{}' keeps no search to run again (only HyFi- gates do)", p.join(" > ")))?;
            let (parent, target, channels, settings) = saved_search(&text)?;
            let r = run(&mut self.session, si, &parent, &target, &channels, &settings)?;
            return Ok(format!("Run again with the saved settings.
{}", r.describe(&|c| self.session.channel_label(c))));
        }
        let target = path("target")?;
        if target.is_empty() {
            return Err("'target' is required: the population to reproduce, as its path".into());
        }
        let parent = match input.get("parent") {
            Some(_) => path("parent")?,
            None => target[..target.len() - 1].to_vec(),
        };
        let mut channels = Vec::new();
        for m in input.get("channels").and_then(Json::as_arr).unwrap_or(&[]).iter().filter_map(Json::as_str) {
            channels.push(self.channel_arg(si, m)?);
        }
        // the settings, given at the top level (or inside "settings")
        let mut sj = match input.get("settings") {
            Some(j @ Json::Obj(_)) => j.clone(),
            _ => Json::obj(),
        };
        for k in ["mode", "max_gates", "beta", "train_fraction", "seed", "max_events", "min_gain", "trim", "intervals"] {
            if let Some(v) = input.get(k) {
                sj = sj.with(k, v.clone());
            }
        }
        let st = Settings::from_json(&sj)?;
        let r = run(&mut self.session, si, &parent, &target, &channels, &st)?;
        let mut out = r.describe(&|c| self.session.channel_label(c));
        if input.get("apply").and_then(Json::as_bool).unwrap_or(false) {
            let name = input.get("name").and_then(Json::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).unwrap_or_else(|| target.last().cloned().unwrap_or_default());
            let samples: Vec<usize> = if input.get("all_samples").and_then(Json::as_bool).unwrap_or(false) { (0..self.session.samples().len()).collect() } else { vec![si] };
            let made = apply(&mut self.session, &r, &name, &samples)?;
            out.push_str(&format!(
                "\nAdded HyFi-{} under {} in {} sample(s) (events: {}); the last gate keeps the search (hyperfinder rerun). One undo step per sample. They export to FlowJo (export_flowjo_workspace) as ordinary gates.",
                name.trim_start_matches(crate::hyperfinder_app::PREFIX),
                if parent.is_empty() { "All Events".to_string() } else { parent.join(" > ") },
                made.len(),
                made.iter().map(|m| format!("{}: {}", m.0, m.2)).collect::<Vec<_>>().join(", ")
            ));
            self.status = format!("AI agent added HyperFinder gates HyFi-{name}. Ctrl+Z to undo.");
        } else {
            out.push_str("\nNothing was changed: pass apply true to add these gates.");
        }
        Ok(out)
    }
}
