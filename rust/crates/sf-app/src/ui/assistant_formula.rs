//! `create_formula_channel` for AI agents (plan F5): a derived channel computed per event from others (a ratio, a
//! difference of transformed markers, a scatter shape), added to every sample as `Fx-<name>` and kept with the
//! workspace; gates and statistics use it like any channel. See `crate::formula` for the grammar.

use super::App;
use crate::assist::ToolOutput;
use crate::formula::Formula;
use sf_core::json::Json;

type R<T> = Result<T, String>;

impl App {
    pub(super) fn run_formula_tool(&mut self, name: &str, input: &Json) -> Option<ToolOutput> {
        let r = match name {
            "create_formula_channel" => self.fx_run(input),
            _ => return None,
        };
        Some(r.map(ToolOutput::ok).unwrap_or_else(ToolOutput::err))
    }

    fn fx_run(&mut self, input: &Json) -> R<String> {
        self.need_samples()?;
        let name = input.get("name").and_then(Json::as_str).map(str::trim).filter(|s| !s.is_empty()).ok_or("'name' is required (the channel becomes Fx-<name>)")?;
        let bare = name.trim_start_matches(crate::formula::FX_PREFIX).to_string();
        let mut list = self.session.formulas.clone();
        if input.get("remove").and_then(Json::as_bool).unwrap_or(false) {
            let before = list.len();
            list.retain(|f| f.name != bare);
            if list.len() == before {
                return Err(format!("no formula channel Fx-{bare}; there are: {}", if list.is_empty() { "none".to_string() } else { list.iter().map(|f| f.channel()).collect::<Vec<_>>().join(", ") }));
            }
            // a later formula that reads this one goes with it
            let notes = self.session.set_formulas(list);
            return Ok(format!("Removed Fx-{bare} from every sample. Gates drawn on it now hold nothing.{}", if notes.is_empty() { String::new() } else { format!("\n{}", notes.join("\n")) }));
        }
        let expr = input.get("expression").and_then(Json::as_str).ok_or("'expression' is required, e.g. \"[CD4] / [CD8]\" or \"log10([FSC-A] / [FSC-H])\"")?;
        let f = Formula::parse(&bare, expr)?;
        let replaced = list.iter().position(|g| g.name == f.name);
        match replaced {
            Some(k) => list[k] = f.clone(),
            None => list.push(f.clone()),
        }
        let notes = self.session.set_formulas(list);
        let ch = f.channel();
        let made: Vec<usize> = (0..self.session.samples().len()).filter(|&i| self.session.sample(i).channel_index(&ch).is_some()).collect();
        if made.is_empty() {
            // nothing made anywhere: take it back rather than keep a formula no sample can compute
            let mut back = self.session.formulas.clone();
            back.retain(|g| g.name != f.name);
            self.session.set_formulas(back);
            return Err(format!("{ch} could not be made on any sample:\n{}", notes.join("\n")));
        }
        let mut out = format!("{} {ch} = {} on {} of {} sample(s). Use it like any channel (create_gate, population_stats, channel_summary); it is saved with the workspace and recomputed when compensation, unmixing or normalisation changes.\n", if replaced.is_some() { "Replaced" } else { "Made" }, f.expression, made.len(), self.session.samples().len());
        for &i in made.iter().take(6) {
            let s = self.session.sample(i);
            let c = s.channel_index(&ch).unwrap();
            let d = s.channels.len();
            let v: Vec<f64> = s.events.chunks_exact(d).map(|r| r[c] as f64).filter(|v| v.is_finite()).collect();
            let empty = s.n_events - v.len();
            if v.is_empty() {
                out.push_str(&format!("  {i} {}: every event empty (not a finite number)\n", s.name));
            } else {
                out.push_str(&format!("  {i} {}: median {:.4}, 5th-95th percentile {:.4} to {:.4}{}\n", s.name, sf_core::stats::median(&v), sf_core::stats::percentile(&v, 5.0), sf_core::stats::percentile(&v, 95.0), if empty > 0 { format!("; {empty} event(s) empty (division by 0, log of a value <= 0)") } else { String::new() }));
            }
        }
        if made.len() > 6 {
            out.push_str(&format!("  ... and {} more\n", made.len() - 6));
        }
        if !notes.is_empty() {
            out.push_str(&format!("Not made on:\n{}\n", notes.join("\n")));
        }
        Ok(out.trim_end().to_string())
    }
}
