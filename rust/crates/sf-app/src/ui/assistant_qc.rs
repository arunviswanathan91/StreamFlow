//! `run_qc` for AI agents: every acquisition scored 0-100 with its main cause (margin / saturated events, flow-rate
//! slices the generalized ESD test flags, signal drift; `crate::fcs_diag::qc_score`), and on request a "QC pass"
//! population under All Events holding the events that pass, for gating everything else below it.

use super::App;
use crate::assist::ToolOutput;
use sf_core::json::Json;
use sf_gating::GateTree;

type R<T> = Result<T, String>;

impl App {
    pub(super) fn run_qc_tool(&mut self, name: &str, input: &Json) -> Option<ToolOutput> {
        let r = match name {
            "run_qc" => self.q_run(input),
            _ => return None,
        };
        Some(r.map(ToolOutput::ok).unwrap_or_else(ToolOutput::err))
    }

    fn q_run(&mut self, input: &Json) -> R<String> {
        self.need_samples()?;
        let n = self.session.samples().len();
        let samples: Vec<usize> = match input.get("samples").and_then(Json::as_arr) {
            Some(a) => a.iter().map(|v| v.as_f64().filter(|&i| i >= 0.0 && (i as usize) < n && i.fract() == 0.0).map(|i| i as usize).ok_or(format!("samples are numbered 0 to {}", n - 1))).collect::<R<Vec<_>>>()?,
            None => (0..n).collect(),
        };
        let gate = input.get("create_gate").and_then(Json::as_bool).unwrap_or(false);
        let name = input.get("name").and_then(Json::as_str).map(str::trim).filter(|s| !s.is_empty()).unwrap_or("QC pass").to_string();
        let mut out = String::from("Acquisition QC, score 0-100 = 100 - % margin/saturated events - % events in flow-rate slices flagged by the generalized ESD test (Rosner 1983) - 5 per channel whose signal drifts 1.2-fold or more over the run (at most 20):\n");
        let mut made = 0;
        for &si in &samples {
            let q = crate::fcs_diag::qc_score(self.session.sample(si));
            let kept = q.keep.iter().filter(|&&k| k).count();
            let mut line = format!(
                "  sample {si} ({}): score {:.0}; margin {:.2}%, flow rate {:.2}%{}{}; main cause: {}",
                self.session.sample(si).name,
                q.score,
                100.0 * q.margin,
                100.0 * q.flow,
                if q.slow + q.fast > 0 { format!(" ({} slow / {} fast slices)", q.slow, q.fast) } else { String::new() },
                if q.drifting.is_empty() { String::new() } else { format!(", drift on {}", q.drifting.join(", ")) },
                q.cause
            );
            if q.no_time {
                line.push_str(" (no Time channel or too few events: the flow rate was not judged)");
            }
            if gate {
                let rows: Vec<u32> = q.keep.iter().enumerate().filter(|(_, &k)| k).map(|(i, _)| i as u32).collect();
                match self.session.set_index_population(si, GateTree::ROOT, &name, rows) {
                    Ok(_) => {
                        made += 1;
                        line.push_str(&format!(" -> '{name}' holds {kept} of {} events", self.session.sample(si).n_events));
                    }
                    Err(e) => line.push_str(&format!(" -> '{name}' not made: {e}")),
                }
            }
            out.push_str(&line);
            out.push('\n');
        }
        if gate {
            out.push_str(&format!("'{name}' was made (or updated in place, keeping the gates below it) in {made} sample(s), one undo step each; gate the cells under it.\n"));
        } else {
            out.push_str("Nothing was changed: call again with create_gate true to put the passing events in a population under All Events.\n");
        }
        out.push_str("The score is a summary, not a verdict: look at a low one with fcs_diagnostics and a Time plot before excluding a sample.");
        Ok(out)
    }
}
