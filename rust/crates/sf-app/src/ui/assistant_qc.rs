//! `run_qc` for AI agents: every acquisition scored 0-100 with its main cause (margin / saturated events, flow-rate
//! slices the generalized ESD test flags, signal drift; `crate::fcs_diag::qc_score`), and on request a "QC pass"
//! population under All Events holding the events that pass, for gating everything else below it.

use super::App;
use crate::assist::ToolOutput;
use sf_core::json::Json;
use sf_gating::GateTree;

type R<T> = Result<T, String>;

/// The channels PeacoQC cleans on, as (name, values in acquisition order): scatter as recorded, fluorescence through
/// arcsinh(x / 150) and, when the sample is compensated, its Comp- copy; Time and derived channels are left out.
pub(crate) fn peacoqc_channels(s: &crate::sample::LoadedSample) -> Vec<(String, Vec<f64>)> {
    let nc = s.channels.len();
    let col = |c: usize| -> Vec<f64> { (0..s.n_events).map(|i| s.events[i * nc + c] as f64).collect() };
    let mut out = Vec::new();
    for (c, name) in s.channels.iter().enumerate().take(s.n_base) {
        let u = name.to_ascii_uppercase();
        if u.contains("TIME") {
            continue;
        }
        if u.starts_with("FSC") || u.starts_with("SSC") {
            out.push((name.clone(), col(c)));
            continue;
        }
        let comp = format!("{}{name}", crate::sample::COMP_PREFIX);
        let (n, c) = s.channel_index(&comp).map_or((name.clone(), c), |k| (comp, k));
        out.push((n, col(c).into_iter().map(|x| (x / 150.0).asinh()).collect()));
    }
    out
}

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
        match input.get("method").and_then(Json::as_str).unwrap_or("score") {
            "score" => {}
            "peacoqc" => return self.q_peacoqc(input, &samples, gate, &name),
            m => return Err(format!("method '{m}': use 'score' (default) or 'peacoqc'")),
        }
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
                match self.put_qc_pass(si, &q.keep, &name) {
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

    /// The events `keep` marks as a population `name` under All Events (made, or updated in place keeping the gates
    /// below it): `run_qc` with create_gate, and the QC screen's "QC pass gate".
    pub(crate) fn put_qc_pass(&mut self, si: usize, keep: &[bool], name: &str) -> R<()> {
        let rows: Vec<u32> = keep.iter().enumerate().filter(|(_, &k)| k).map(|(i, _)| i as u32).collect();
        self.session.set_index_population(si, GateTree::ROOT, name, rows).map(|_| ())
    }

    /// PeacoQC-style signal-stability cleaning (`sf_core::peacoqc`), per sample.
    fn q_peacoqc(&mut self, input: &Json, samples: &[usize], gate: bool, name: &str) -> R<String> {
        let num = |k: &str| input.get(k).and_then(Json::as_f64);
        let opt = sf_core::peacoqc::Options {
            mad: num("mad").filter(|m| (2.0..=20.0).contains(m)).unwrap_or(6.0),
            consecutive_bins: num("consecutive_bins").filter(|c| (1.0..=50.0).contains(c)).map_or(5, |c| c as usize),
            events_per_bin: num("events_per_bin").filter(|e| *e >= 50.0).map(|e| e as usize),
            ..Default::default()
        };
        let mut out = format!(
            "Signal-stability cleaning, PeacoQC method (Emmaneel et al. 2022; MAD step, no isolation tree): events in acquisition order cut into half-overlapping bins; per channel each bin's density peaks traced over the run; bins more than {} MADs from a peak's median removed, and good stretches of fewer than {} bins between them. Scatter as recorded, fluorescence arcsinh(x/150).\n",
            opt.mad,
            opt.consecutive_bins
        );
        let mut made = 0;
        for &si in samples {
            let s = self.session.sample(si);
            let chans = peacoqc_channels(s);
            let label = format!("sample {si} ({})", s.name);
            let vals: Vec<Vec<f64>> = chans.iter().map(|c| c.1.clone()).collect();
            let r = match sf_core::peacoqc::clean(&vals, &opt) {
                Ok(r) => r,
                Err(e) => {
                    out.push_str(&format!("  {label}: not cleaned: {e}\n"));
                    continue;
                }
            };
            let kept = r.keep.iter().filter(|&&k| k).count();
            let mut worst: Vec<(usize, &str)> = r.flagged_per_channel.iter().zip(&chans).filter(|(f, _)| **f > 0).map(|(f, c)| (*f, c.0.as_str())).collect();
            worst.sort_by(|a, b| b.0.cmp(&a.0));
            let mut line = format!(
                "  {label}: {:.2} % removed ({} of {} events; bins of {}, {} of {} removed{}){}",
                r.removed_pct(),
                r.keep.len() - kept,
                r.keep.len(),
                r.events_per_bin,
                r.bad_bins.iter().filter(|&&b| b).count(),
                r.bad_bins.len(),
                if r.consecutive_removed > 0 { format!(", {} between flagged ones", r.consecutive_removed) } else { String::new() },
                if worst.is_empty() { String::new() } else { format!("; unstable: {}", worst.iter().take(5).map(|(f, c)| format!("{c} ({f} bins)")).collect::<Vec<_>>().join(", ")) }
            );
            if r.removed_pct() > 20.0 {
                line.push_str(" - more than 20 % removed: look at the Time plots before trusting this acquisition");
            }
            if gate {
                match self.put_qc_pass(si, &r.keep, name) {
                    Ok(_) => {
                        made += 1;
                        line.push_str(&format!(" -> '{name}' holds {kept} events"));
                    }
                    Err(e) => line.push_str(&format!(" -> '{name}' not made: {e}")),
                }
            }
            out.push_str(&line);
            out.push_str(&format!("\n"));
        }
        if gate {
            out.push_str(&format!("'{name}' was made (or updated in place, keeping the gates below it) in {made} sample(s), one undo step each; gate the cells under it.\n"));
        } else {
            out.push_str(&format!("Nothing was changed: call again with create_gate true to put the kept events in a population under All Events.\n"));
        }
        Ok(out.trim_end().to_string())
    }
}
