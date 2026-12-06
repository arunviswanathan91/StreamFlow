//! Bead QC tools for AI agents (plans C8, D9): `bead_qc` (peaks of a multi-intensity bead, the detector noise model
//! Q / B / CV floor, MEF calibration) and `levey_jennings` (a QC bead followed run by run, judged by Westgard rules).
//! The maths is in `sf_core::beadqc`.

use super::assistant_tools::{fmt_val, path_arg, path_text};
use super::App;
use crate::assist::ToolOutput;
use sf_core::beadqc::{bead_peaks, mef_fit, noise_model, rejects, westgard};
use sf_core::json::Json;

type R<T> = Result<T, String>;

fn is_scatter_or_time(c: &str) -> bool {
    let u = c.to_ascii_uppercase();
    ["FSC", "SSC", "TIME"].iter().any(|p| u.starts_with(p)) || u.contains("TIME")
}

impl App {
    pub(super) fn run_beadqc_tool(&mut self, name: &str, input: &Json) -> Option<ToolOutput> {
        let r = match name {
            "bead_qc" => self.bq_bead_qc(input),
            "levey_jennings" => self.bq_levey_jennings(input),
            _ => return None,
        };
        Some(r.map(ToolOutput::ok).unwrap_or_else(ToolOutput::err))
    }

    /// The channels asked for ('channels' names, or every fluorescence channel of the sample).
    fn bq_channels(&self, si: usize, input: &Json) -> R<Vec<String>> {
        match input.get("channels").and_then(Json::as_arr) {
            Some(a) if !a.is_empty() => a.iter().map(|c| self.channel_arg(si, c.as_str().ok_or("channels are names")?)).collect(),
            _ => Ok(self.session.sample(si).channels.iter().filter(|c| !is_scatter_or_time(c)).cloned().collect()),
        }
    }

    fn bq_bead_qc(&mut self, input: &Json) -> R<String> {
        let si = self.sample_arg(input)?;
        let path = path_arg(input, "population")?;
        let node = self.node_at(si, &path)?;
        let expected = input.get("peaks").and_then(Json::as_f64).map(|p| p as usize);
        let channels = self.bq_channels(si, input)?;
        let mef = input.get("mef");
        let mut out = format!(
            "Bead QC on sample {si} ({}), {}: peaks (median, robust CV), and the noise model variance = c0 + S/Q + (CV floor x S)^2 (Wood 1998, PMID 9773889).\n",
            self.session.sample(si).name,
            path_text(&path)
        );
        let mut done = 0;
        for ch in &channels {
            let v = self.session.population_values(si, node, ch)?;
            let label = self.session.channel_label(ch);
            let peaks = match bead_peaks(&v, expected) {
                Ok(p) => p,
                Err(e) => {
                    out.push_str(&format!("{label}: {e}\n"));
                    continue;
                }
            };
            done += 1;
            out.push_str(&format!("{label}: {} peak(s): {}\n", peaks.len(), peaks.iter().map(|p| if p.median.abs() > 3.0 * p.rsd { format!("{} ({:.1}%)", fmt_val(p.median), 100.0 * p.rcv) } else { format!("{} (SD {})", fmt_val(p.median), fmt_val(p.rsd)) }).collect::<Vec<_>>().join(", ")));
            match noise_model(&peaks.iter().map(|p| (p.median, p.rsd)).collect::<Vec<_>>()) {
                Ok(m) => out.push_str(&format!(
                    "  Q {} photoelectrons per unit, background {} units equivalent, background noise SD {}, CV floor {:.1}%\n",
                    m.q.map_or("not measurable".to_string(), |q| format!("{q:.3}")),
                    m.b.map_or("not measurable".to_string(), fmt_val),
                    fmt_val(m.noise_sd),
                    100.0 * m.cv_floor
                )),
                Err(e) => out.push_str(&format!("  noise model: {e}\n")),
            }
            // MEF values for this channel's peaks, dimmest first (0 for a blank bead)
            let known = mef.and_then(|m| m.get(ch).or_else(|| m.get(ch.strip_prefix(crate::sample::COMP_PREFIX).unwrap_or(ch)))).and_then(Json::as_arr);
            if let Some(k) = known {
                let vals: Vec<f64> = k.iter().map(|x| x.as_f64().unwrap_or(f64::NAN)).collect();
                match mef_fit(&peaks.iter().map(|p| p.median).collect::<Vec<_>>(), &vals) {
                    Ok(f) => out.push_str(&format!(
                        "  MEF = 10^{:.4} x MFI^{:.4} (R^2 {:.4}; peaks off by {}; Castillo-Hair et al. 2016, doi:10.1021/acssynbio.5b00284). To make an MEF channel: create_formula_channel with that expression.\n",
                        f.intercept,
                        f.slope,
                        f.r2,
                        f.residual_pct.iter().filter(|r| r.is_finite()).map(|r| format!("{r:+.1}%")).collect::<Vec<_>>().join(", ")
                    )),
                    Err(e) => out.push_str(&format!("  MEF: {e}\n")),
                }
            }
        }
        if done == 0 {
            return Err(format!("no bead peaks found on any channel:\n{out}"));
        }
        out.push_str("A higher Q and a lower background mean dimmer cells are resolved; compare detectors and days with the same bead lot.");
        Ok(out)
    }

    fn bq_levey_jennings(&mut self, input: &Json) -> R<String> {
        self.need_samples()?;
        let n = self.session.samples().len();
        let runs: Vec<usize> = match input.get("samples").and_then(Json::as_arr) {
            Some(a) => a
                .iter()
                .map(|x| match x {
                    Json::Num(f) if *f >= 0.0 && f.fract() == 0.0 && (*f as usize) < n => Ok(*f as usize),
                    Json::Str(s) => self.sample_by_name(s),
                    _ => Err(format!("samples are numbers 0 to {} or names", n - 1)),
                })
                .collect::<R<_>>()?,
            None => (0..n).collect(),
        };
        if runs.len() < 3 {
            return Err("a Levey-Jennings series needs three or more runs".into());
        }
        let path = path_arg(input, "population")?;
        let channels = self.bq_channels(runs[0], input)?;
        let metric = input.get("metric").and_then(Json::as_str).unwrap_or("median");
        if metric != "median" && metric != "rcv" {
            return Err("metric is \"median\" or \"rcv\"".into());
        }
        let baseline = input.get("baseline").and_then(Json::as_f64).map_or(runs.len(), |b| (b as usize).clamp(2, runs.len()));
        let mut out = format!(
            "Levey-Jennings, {} run(s), {}, {} of {}; mean and SD from the first {baseline} run(s){}; Westgard rules (Westgard et al. 1981, PMID 7471403): 1-2s warns, 1-3s / 2-2s / R-4s / 4-1s / 10x reject.\n",
            runs.len(),
            path_text(&path),
            if metric == "median" { "the median" } else { "the robust CV" },
            if channels.len() == 1 { channels[0].clone() } else { format!("{} channels", channels.len()) },
            if baseline == runs.len() { " (the whole series judges itself; set baseline to the runs that define the target, 20 or more)" } else { "" }
        );
        let mut rejected_any = Vec::new();
        for ch in &channels {
            let mut vals = Vec::with_capacity(runs.len());
            for &si in &runs {
                let node = self.node_at(si, &path)?;
                if !self.session.sample(si).channels.contains(ch) {
                    return Err(format!("sample {si} ({}) has no channel {ch}", self.session.sample(si).name));
                }
                let mut v: Vec<f64> = self.session.population_values(si, node, ch)?.into_iter().filter(|x| x.is_finite()).collect();
                if v.is_empty() {
                    return Err(format!("sample {si} has no events in {}", path_text(&path)));
                }
                v.sort_by(f64::total_cmp);
                let q = |p: f64| sf_core::stats::percentile(&v, p);
                let med = q(50.0);
                vals.push(if metric == "median" { med } else { 100.0 * 0.5 * (q(84.13) - q(15.87)) / med.abs().max(1e-12) });
            }
            let base = &vals[..baseline];
            let mean = base.iter().sum::<f64>() / base.len() as f64;
            let sd = (base.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / (base.len() - 1) as f64).sqrt();
            if sd <= 0.0 {
                out.push_str(&format!("{}: every baseline run gives {}; no spread to judge against.\n", self.session.channel_label(ch), fmt_val(mean)));
                continue;
            }
            let z: Vec<f64> = vals.iter().map(|v| (v - mean) / sd).collect();
            let rules = westgard(&z);
            let flagged: Vec<String> = (0..runs.len())
                .filter(|&i| !rules[i].is_empty())
                .map(|i| format!("{} {} (z {:+.1}: {}{})", runs[i], self.session.sample(runs[i]).name, z[i], rules[i].join(", "), if rejects(&rules[i]) { ", REJECT" } else { "" }))
                .collect();
            out.push_str(&format!(
                "{}: target {} +/- {} (CV {:.1}%); runs {}.\n  {}\n",
                self.session.channel_label(ch),
                fmt_val(mean),
                fmt_val(sd),
                100.0 * sd / mean.abs().max(1e-12),
                vals.iter().map(|v| fmt_val(*v)).collect::<Vec<_>>().join(", "),
                if flagged.is_empty() { "in control".to_string() } else { flagged.join("; ") }
            ));
            for i in (0..runs.len()).filter(|&i| rejects(&rules[i])) {
                if !rejected_any.contains(&runs[i]) {
                    rejected_any.push(runs[i]);
                }
            }
        }
        out.push_str(&if rejected_any.is_empty() {
            "No run is rejected.".to_string()
        } else {
            rejected_any.sort_unstable();
            format!("Rejected run(s): {}. Check the instrument (lasers, fluidics, bead lot) before using data acquired with them.", rejected_any.iter().map(|s| s.to_string()).collect::<Vec<_>>().join(", "))
        });
        Ok(out)
    }
}
