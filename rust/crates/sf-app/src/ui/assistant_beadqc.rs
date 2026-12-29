//! Bead QC tools for AI agents (plans C8, D9): `bead_qc` (peaks of a multi-intensity bead, the detector noise model
//! Q / B / CV floor, MEF calibration) and `levey_jennings` (a QC bead followed run by run, judged by Westgard rules).
//! The maths is in `sf_core::beadqc`.

use super::assistant_tools::{fmt_val, path_arg, path_text};
use super::App;
use crate::assist::ToolOutput;
use sf_core::beadqc::{bead_groups, bead_peaks, mef_fit, noise_model, rejects, westgard};
use sf_core::json::Json;

type R<T> = Result<T, String>;

pub(crate) fn is_scatter_or_time(c: &str) -> bool {
    let u = sf_core::paramclass::upper_name(c);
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
        let rows = self.bead_report(si, node, &channels, expected, input.get("mef"))?;
        let mut out = format!(
            "Bead QC on sample {si} ({}), {}: peaks (median, robust CV), and the noise model variance = c0 + S/Q + (CV floor x S)^2 (Wood 1998, PMID 9773889).\n",
            self.session.sample(si).name,
            path_text(&path)
        );
        for r in &rows {
            let peaks = match &r.peaks {
                Ok(p) => p,
                Err(e) => {
                    out.push_str(&format!("{}: {e}\n", r.label));
                    continue;
                }
            };
            out.push_str(&format!("{}: {} peak(s): {}\n", r.label, peaks.len(), peaks.iter().map(|p| if p.median.abs() > 3.0 * p.rsd { format!("{} ({:.1}%)", fmt_val(p.median), 100.0 * p.rcv) } else { format!("{} (SD {})", fmt_val(p.median), fmt_val(p.rsd)) }).collect::<Vec<_>>().join(", ")));
            let cut: Vec<String> = peaks.iter().zip(&r.used).filter(|x| !x.1).map(|(p, _)| fmt_val(p.median)).collect();
            if !cut.is_empty() {
                out.push_str(&format!("  Left out of the fits: {} (at an end of the detector's range, so its median is not to be trusted)\n", cut.join(", ")));
            }
            match r.model.as_ref().expect("a model for every channel with peaks") {
                Ok(m) => out.push_str(&format!(
                    "  Q {} photoelectrons per unit, background {} units equivalent, background noise SD {}, CV floor {:.1}%\n",
                    m.q.map_or("not measurable".to_string(), |q| format!("{q:.3}")),
                    m.b.map_or("not measurable".to_string(), fmt_val),
                    fmt_val(m.noise_sd),
                    100.0 * m.cv_floor
                )),
                Err(e) => out.push_str(&format!("  noise model: {e}\n")),
            }
            match &r.mef {
                Some(Ok(f)) => out.push_str(&format!(
                    "  MEF = 10^{:.4} x MFI^{:.4}; the beads' own light is {} MEF, which cells do not have (R^2 {:.4}; peaks off by {}; Castillo-Hair et al. 2016, doi:10.1021/acssynbio.5b00284). To make an MEF channel, create_formula_channel with: {}\n",
                    f.intercept,
                    f.slope,
                    fmt_val(f.autofluorescence),
                    f.r2,
                    f.residual_pct.iter().filter(|r| r.is_finite()).map(|r| format!("{r:+.1}%")).collect::<Vec<_>>().join(", "),
                    f.formula(&r.channel)
                )),
                Some(Err(e)) => out.push_str(&format!("  MEF: {e}\n")),
                None => {}
            }
        }
        if rows.iter().all(|r| r.peaks.is_err()) {
            return Err(format!("no bead peaks found on any channel:\n{out}"));
        }
        out.push_str("A higher Q and a lower background mean dimmer cells are resolved; compare detectors and days with the same bead lot.");
        Ok(out)
    }

    /// `bead_qc`'s numbers per channel: the peaks, the noise model fitted to them, and the MEF fit when `mef` gives
    /// the bead's known values for the channel.
    pub(crate) fn bead_report(&mut self, si: usize, node: sf_gating::NodeId, channels: &[String], expected: Option<usize>, mef: Option<&Json>) -> R<Vec<BeadChannel>> {
        let mut rows = Vec::new();
        for ch in channels {
            let v: Vec<f64> = self.session.population_values(si, node, ch)?.into_iter().filter(|x| x.is_finite()).collect();
            let label = self.session.channel_label(ch);
            // MEF values for this channel's peaks, dimmest first (0 for a blank bead)
            let known = mef.and_then(|m| m.get(ch).or_else(|| m.get(ch.strip_prefix(crate::sample::COMP_PREFIX).unwrap_or(ch)))).and_then(Json::as_arr);
            // with the lot's values the number of groups is known, and they are found as FlowCal finds them
            let (peaks, used, fit) = match known {
                Some(k) => {
                    let vals: Vec<f64> = k.iter().map(|x| x.as_f64().unwrap_or(f64::NAN)).collect();
                    if expected.is_some_and(|e| e != vals.len()) {
                        return Err(format!("{label}: {} MEF values for {} peaks; give one per peak, dimmest first, 0 for a blank bead", vals.len(), expected.unwrap_or(0)));
                    }
                    match bead_groups(&v, vals.len(), self.session.sample(si).ends_of(ch), 1) {
                        Ok(g) => {
                            let vals: Vec<f64> = vals.iter().zip(&g.used).map(|(v, u)| if *u { *v } else { f64::NAN }).collect();
                            let fit = mef_fit(&g.peaks.iter().map(|p| p.median).collect::<Vec<_>>(), &vals);
                            (Ok(g.peaks), g.used, Some(fit))
                        }
                        Err(e) => (Err(e), Vec::new(), None),
                    }
                }
                None => {
                    let p = bead_peaks(&v, expected);
                    let used = vec![true; p.as_ref().map_or(0, Vec::len)];
                    (p, used, None)
                }
            };
            let model = peaks.as_ref().ok().map(|p| noise_model(&p.iter().zip(&used).filter(|x| *x.1).map(|(p, _)| (p.median, p.rsd)).collect::<Vec<_>>()));
            rows.push(BeadChannel { channel: ch.clone(), label, peaks, used, model, mef: fit });
        }
        Ok(rows)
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
        let rep = self.lj_report(&runs, &path, &channels, metric == "rcv", baseline)?;
        let mut out = format!(
            "Levey-Jennings, {} run(s), {}, {} of {}; mean and SD from the first {baseline} run(s){}; Westgard rules (Westgard et al. 1981, PMID 7471403): 1-2s warns, 1-3s / 2-2s / R-4s / 4-1s / 10x reject.\n",
            runs.len(),
            path_text(&path),
            if metric == "median" { "the median" } else { "the robust CV" },
            if channels.len() == 1 { channels[0].clone() } else { format!("{} channels", channels.len()) },
            if baseline == runs.len() { " (the whole series judges itself; set baseline to the runs that define the target, 20 or more)" } else { "" }
        );
        for c in &rep.channels {
            if c.sd <= 0.0 {
                out.push_str(&format!("{}: every baseline run gives {}; no spread to judge against.\n", c.label, fmt_val(c.mean)));
                continue;
            }
            let flagged: Vec<String> = (0..runs.len())
                .filter(|&i| !c.rules[i].is_empty())
                .map(|i| format!("{} {} (z {:+.1}: {}{})", runs[i], self.session.sample(runs[i]).name, c.z[i], c.rules[i].join(", "), if rejects(&c.rules[i]) { ", REJECT" } else { "" }))
                .collect();
            out.push_str(&format!(
                "{}: target {} +/- {} (CV {:.1}%); runs {}.\n  {}\n",
                c.label,
                fmt_val(c.mean),
                fmt_val(c.sd),
                100.0 * c.sd / c.mean.abs().max(1e-12),
                c.vals.iter().map(|v| fmt_val(*v)).collect::<Vec<_>>().join(", "),
                if flagged.is_empty() { "in control".to_string() } else { flagged.join("; ") }
            ));
        }
        out.push_str(&if rep.rejected.is_empty() {
            "No run is rejected.".to_string()
        } else {
            format!("Rejected run(s): {}. Check the instrument (lasers, fluidics, bead lot) before using data acquired with them.", rep.rejected.iter().map(|s| s.to_string()).collect::<Vec<_>>().join(", "))
        });
        Ok(out)
    }

    /// `levey_jennings`'s numbers: per channel the runs' medians (or robust CVs, `rcv`), the target and SD from the
    /// first `baseline` runs, each run's z and the Westgard rules it breaks, and the runs rejected on any channel.
    pub(crate) fn lj_report(&mut self, runs: &[usize], path: &[String], channels: &[String], rcv: bool, baseline: usize) -> R<LjReport> {
        let mut rep = LjReport { channels: Vec::new(), rejected: Vec::new() };
        for ch in channels {
            let mut vals = Vec::with_capacity(runs.len());
            for &si in runs {
                let node = self.node_at(si, path)?;
                if !self.session.sample(si).channels.contains(ch) {
                    return Err(format!("sample {si} ({}) has no channel {ch}", self.session.sample(si).name));
                }
                let mut v: Vec<f64> = self.session.population_values(si, node, ch)?.into_iter().filter(|x| x.is_finite()).collect();
                if v.is_empty() {
                    return Err(format!("sample {si} has no events in {}", path_text(path)));
                }
                v.sort_by(f64::total_cmp);
                let q = |p: f64| sf_core::stats::percentile(&v, p);
                let med = q(50.0);
                vals.push(if !rcv { med } else { 100.0 * 0.5 * (q(84.13) - q(15.87)) / med.abs().max(1e-12) });
            }
            let base = &vals[..baseline];
            let mean = base.iter().sum::<f64>() / base.len() as f64;
            let sd = (base.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / (base.len() - 1) as f64).sqrt();
            let label = self.session.channel_label(ch);
            if sd <= 0.0 {
                rep.channels.push(LjChannel { channel: ch.clone(), label, mean, sd, vals, z: vec![], rules: vec![] });
                continue;
            }
            let z: Vec<f64> = vals.iter().map(|v| (v - mean) / sd).collect();
            let rules = westgard(&z);
            for i in (0..runs.len()).filter(|&i| rejects(&rules[i])) {
                if !rep.rejected.contains(&runs[i]) {
                    rep.rejected.push(runs[i]);
                }
            }
            rep.channels.push(LjChannel { channel: ch.clone(), label, mean, sd, vals, z, rules });
        }
        rep.rejected.sort_unstable();
        Ok(rep)
    }
}

/// One channel of `bead_qc`.
#[derive(Debug, Clone)]
pub(crate) struct BeadChannel {
    pub channel: String,
    pub label: String,
    pub peaks: R<Vec<sf_core::beadqc::BeadPeak>>,
    /// Not touching an end of the detector's range, so counted in the fits.
    pub used: Vec<bool>,
    /// Fitted when peaks were found.
    pub model: Option<R<sf_core::beadqc::NoiseModel>>,
    /// Fitted when the bead's MEF values for this channel were given.
    pub mef: Option<R<sf_core::beadqc::MefFit>>,
}

/// One channel of `levey_jennings`; `z` and `rules` are empty when the baseline has no spread (`sd` 0).
#[derive(Debug, Clone)]
pub(crate) struct LjChannel {
    pub channel: String,
    pub label: String,
    pub mean: f64,
    pub sd: f64,
    pub vals: Vec<f64>,
    pub z: Vec<f64>,
    pub rules: Vec<Vec<&'static str>>,
}

#[derive(Debug, Clone)]
pub(crate) struct LjReport {
    pub channels: Vec<LjChannel>,
    /// Runs (sample numbers) a rejecting rule flags on any channel, ascending.
    pub rejected: Vec<usize>,
}
