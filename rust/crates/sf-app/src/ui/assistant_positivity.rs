//! `compare_to_control` for AI agents: how much of a population is positive for a marker, judged against a control
//! (FMO, isotype, unstimulated) without drawing a gate: Overton cumulative subtraction, probability binning
//! (Roederer 2001) and the control's 99.5th percentile, side by side (`sf_core::positivity`). Changes nothing.

use super::App;
use crate::assist::ToolOutput;
use sf_core::json::Json;
use sf_core::positivity::{above_control, overton, probability_binning};

type R<T> = Result<T, String>;

fn path(input: &Json, key: &str) -> Option<Vec<String>> {
    input.get(key).and_then(Json::as_arr).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).filter(|s| s != "All Events").collect())
}

impl App {
    pub(super) fn run_positivity_tool(&mut self, name: &str, input: &Json) -> Option<ToolOutput> {
        let r = match name {
            "compare_to_control" => self.p_compare(input),
            _ => return None,
        };
        Some(r.map(ToolOutput::ok).unwrap_or_else(ToolOutput::err))
    }

    fn p_compare(&mut self, input: &Json) -> R<String> {
        self.need_samples()?;
        let n = self.session.samples().len();
        let control = input.get("control_sample").and_then(Json::as_f64).filter(|&v| v >= 0.0 && (v as usize) < n && v.fract() == 0.0).map(|v| v as usize).ok_or(format!("give the control tube as control_sample (0 to {})", n - 1))?;
        let pop = path(input, "population").unwrap_or_default();
        let cpop = path(input, "control_population").unwrap_or_else(|| pop.clone());
        let marker = input.get("channel").and_then(Json::as_str).ok_or("name the marker or channel to compare ('channel')")?;
        let chan = self.channel_arg(control, marker)?;
        let p = input.get("percentile").and_then(Json::as_f64).unwrap_or(99.5).clamp(50.0, 99.99);
        let tests: Vec<usize> = match input.get("samples").and_then(Json::as_arr) {
            Some(a) => a.iter().map(|v| v.as_f64().filter(|&i| i >= 0.0 && (i as usize) < n && i.fract() == 0.0).map(|i| i as usize).ok_or(format!("samples are numbered 0 to {}", n - 1))).collect::<R<Vec<_>>>()?,
            None => vec![self.sample_arg(input)?],
        };
        let cnode = self.node_at(control, &cpop)?;
        let cv: Vec<f64> = self.session.population_values(control, cnode, &chan)?;
        if cv.len() < 20 {
            return Err(format!("the control population has {} events; at least 20 are needed", cv.len()));
        }
        let label = |p: &[String]| if p.is_empty() { "All Events".to_string() } else { p.join(" > ") };
        let fmt = super::assistant_tools::fmt_val;
        let mut out = format!(
            "{} on {} of sample {control} ({}, control, {} events) against {}:\n",
            self.session.channel_label(&chan),
            label(&cpop),
            self.session.sample(control).name,
            cv.len(),
            label(&pop)
        );
        for &t in &tests {
            if t == control {
                out.push_str(&format!("  sample {t}: is the control itself, skipped\n"));
                continue;
            }
            let res = (|| -> R<String> {
                let node = self.node_at(t, &pop)?;
                let c = self.channel_arg(t, marker)?;
                let tv = self.session.population_values(t, node, &c)?;
                if tv.is_empty() {
                    return Err("the population is empty".into());
                }
                let o = overton(&cv, &tv)?;
                let pb = probability_binning(&cv, &tv, 256)?;
                let (thr, above) = above_control(&cv, &tv, p)?;
                Ok(format!(
                    "{} events: Overton {:.1}% positive (largest gap at {}); probability binning {:.1}% positive, T(chi2) = {:.1} over {} bins ({}); {:.1}% above the control's {p}th percentile ({})",
                    tv.len(),
                    o.percent_positive,
                    fmt(o.at),
                    pb.percent_positive,
                    pb.t,
                    pb.bins,
                    if pb.t >= 4.0 { "the distributions differ" } else { "not clearly different from the control" },
                    above,
                    fmt(thr)
                ))
            })();
            match res {
                Ok(s) => out.push_str(&format!("  sample {t} ({}): {s}\n", self.session.sample(t).name)),
                Err(e) => out.push_str(&format!("  sample {t}: {e}\n")),
            }
        }
        out.push_str("Overton (Overton 1988) counts only the test's excess where it clears the control, so it is a lower bound; probability binning (Roederer et al. 2001) sums the test's excess over bins that each hold an equal share of the control, and T(chi2) above about 4 means the two differ (p < 0.01 in the paper). The percentile threshold is the plain gate. When they disagree, look at the overlay with view_plot. Nothing was changed.");
        Ok(out)
    }
}
