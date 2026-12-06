//! `virtual_fmo` for AI agents (plan C9): the end of one detector's negative in a fully stained sample, predicted
//! from the spillover spreading of the other dyes (measured from single-stain controls by compute_compensation),
//! instead of read from an FMO tube. See `sf_core::vfmo` for the model.

use super::assistant_tools::{fmt_val, path_arg, path_text};
use super::App;
use crate::assist::ToolOutput;
use crate::sample::COMP_PREFIX;
use sf_core::json::Json;

type R<T> = Result<T, String>;

impl App {
    pub(super) fn run_vfmo_tool(&mut self, name: &str, input: &Json) -> Option<ToolOutput> {
        let r = match name {
            "virtual_fmo" => self.vf_run(input),
            _ => return None,
        };
        Some(r.map(ToolOutput::ok).unwrap_or_else(ToolOutput::err))
    }

    /// Spreading coefficients into `target` (a detector name): from the input's `spreading` object
    /// ({"from detector": {"to detector": coefficient}}) or from the session's last measurement.
    fn vf_coeffs(&self, input: &Json, target: &str) -> R<(Vec<(String, f64)>, String)> {
        if let Some(Json::Obj(m)) = input.get("spreading") {
            let mut out = Vec::new();
            for (from, row) in m.iter() {
                let from = from.strip_prefix(COMP_PREFIX).unwrap_or(from);
                if let Some(c) = row.get(target).or_else(|| row.get(&format!("{COMP_PREFIX}{target}"))).and_then(Json::as_f64) {
                    if !c.is_finite() || c < 0.0 {
                        return Err(format!("the spreading of {from} into {target} must be a number of 0 or more"));
                    }
                    if c > 0.0 && from != target {
                        out.push((from.to_string(), c));
                    }
                }
            }
            return Ok((out, "the spreading given".into()));
        }
        let s = self.session.spread.as_ref().ok_or("no spillover spreading measured yet: run compute_compensation on single-stain controls first (it measures the spreading), or give 'spreading'")?;
        let d = s.detectors.len();
        let j = s.detectors.iter().position(|x| x == target).ok_or_else(|| format!("{target} was not among the controls' detectors ({}); give 'spreading' for it", s.detectors.join(", ")))?;
        Ok(((0..d).filter(|&k| k != j && s.values[k * d + j] > 0.0).map(|k| (s.detectors[k].clone(), s.values[k * d + j])).collect(), s.source.clone()))
    }

    fn vf_run(&mut self, input: &Json) -> R<String> {
        let si = self.sample_arg(input)?;
        let path = path_arg(input, "population")?;
        let node = self.node_at(si, &path)?;
        let asked = input.get("channel").and_then(Json::as_str).ok_or("'channel' is required: the detector whose FMO is wanted")?;
        let chan = self.channel_arg(si, asked)?;
        let target = chan.strip_prefix(COMP_PREFIX).unwrap_or(&chan).to_string();
        let percentile = input.get("percentile").and_then(Json::as_f64).unwrap_or(99.5);
        let (coeffs, source) = self.vf_coeffs(input, &target)?;
        let channels = self.session.sample(si).channels.clone();
        // compensated values when the sample has them: the spreading is measured after compensation
        let pick = |det: &str| -> Option<String> {
            let c = format!("{COMP_PREFIX}{det}");
            if channels.contains(&c) { Some(c) } else { channels.iter().find(|x| *x == det).cloned() }
        };
        let tchan = pick(&target).ok_or_else(|| format!("sample {si} has no channel {target}"))?;
        let mut notes = Vec::new();
        if !tchan.starts_with(COMP_PREFIX) {
            notes.push("this sample is not compensated: spreading coefficients describe compensated data, so compensate it first for a fair cut".to_string());
        }
        let t = self.session.population_values(si, node, &tchan)?;
        let mut used = Vec::new();
        let mut spill = Vec::new();
        let mut cs = Vec::new();
        for (det, c) in &coeffs {
            match pick(det) {
                Some(ch) => {
                    spill.push(self.session.population_values(si, node, &ch)?);
                    cs.push(*c);
                    used.push(det.clone());
                }
                None => notes.push(format!("{det} is not in this sample, so its spreading is left out")),
            }
        }
        // events with a value in every channel used
        let keep: Vec<usize> = (0..t.len()).filter(|&i| t[i].is_finite() && spill.iter().all(|s| s[i].is_finite())).collect();
        let t: Vec<f64> = keep.iter().map(|&i| t[i]).collect();
        let spill: Vec<Vec<f64>> = spill.iter().map(|s| keep.iter().map(|&i| s[i]).collect()).collect();
        let v = sf_core::vfmo::virtual_fmo(&t, &spill, &cs, percentile)?;
        let label = self.session.channel_label(&tchan);
        let pop = path_text(&path);
        let mut out = format!(
            "Virtual FMO for {label} in sample {si} ({}), {pop}, from {source} (Nguyen et al. 2013, doi:10.1002/cyto.a.22251):\n  negative centre {}, its own SD {} (from the {} least-spread events)\n  {percentile}th percentile with each event's spreading: {} -> {:.2}% of the population above\n  the same percentile without spreading: {} -> {:.2}% above",
            self.session.sample(si).name,
            fmt_val(v.centre),
            fmt_val(v.sd0),
            v.n_background,
            fmt_val(v.threshold),
            100.0 * v.above,
            fmt_val(v.threshold_no_spread),
            100.0 * v.above_no_spread
        );
        let mut share: Vec<(f64, &String)> = v.shares.iter().copied().zip(&used).filter(|(s, _)| *s >= 0.01).collect();
        share.sort_by(|a, b| b.0.total_cmp(&a.0));
        if share.is_empty() {
            out.push_str("\n  No measurable spreading into this detector: the cut is the detector's own noise.");
        } else {
            out.push_str(&format!("\n  Spreading comes from: {}.", share.iter().map(|(s, d)| format!("{d} {:.0}%", 100.0 * s)).collect::<Vec<_>>().join(", ")));
        }
        if input.get("set_threshold").and_then(Json::as_bool).unwrap_or(false) {
            self.session.set_fmo_level(&tchan, v.threshold, format!("virtual FMO · {} · {pop}", self.session.sample(si).name), t.len(), percentile);
            out.push_str(&format!("\nRecorded as the FMO level of {tchan} (used by cluster naming and shown on plots)."));
        }
        if !notes.is_empty() {
            out.push_str(&format!("\nNotes: {}.", notes.join("; ")));
        }
        out.push_str("\nA virtual FMO models spillover spreading only: a real FMO tube also catches nonspecific binding and tandem breakdown, so confirm a key cut with one.");
        self.status = format!("AI agent computed a virtual FMO for {tchan}.");
        Ok(out)
    }
}
