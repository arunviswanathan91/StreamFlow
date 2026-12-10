//! Compensation commands for AI agents: read, find controls, compute, apply, fine-tune, remove, and check, with
//! before/after pictures so the agent sees what a matrix does. The same calls the Compensation screen makes; a matrix
//! an agent computes lands in that screen's editor, so the user sees it there too.

use super::App;
use crate::assist::ToolOutput;
use crate::comp_auto::{detector_from_name, detector_from_signal, spillover_from_controls_with, Estimator};
use crate::comp_check::{preview, residual, MAX_EVENTS, RESIDUAL_THRESHOLD};
use crate::density::{PlotKind, PlotStyle, Range};
use crate::figure::Figure;
use crate::plot_figure::{plot_figure, PlotSpec};
use crate::sample::{CompInfo, LoadedSample, COMP_PREFIX};
use sf_gating::GateTree;
use sf_core::compensation::Mode;
use sf_core::json::Json;

type R<T> = Result<T, String>;

/// The detectors a matrix can cover: area channels that are not scatter, time or already compensated.
fn detectors(channels: &[String]) -> Vec<String> {
    super::comp_view::fluor_detectors(channels)
}

/// A matrix as a percentage table: row = the dye's own detector, column = where it spills.
pub fn matrix_table(m: &CompInfo) -> String {
    let n = m.detectors.len();
    // columns as wide as the longest detector name ("Alexa Fluor 488" was cut to "Alexa Flu")
    let w = m.detectors.iter().map(|d| short(d).chars().count()).max().unwrap_or(0).max(9);
    let mut out = format!("spillover % (row spills into column), {n}×{n}:\n{:>w$}", "");
    for d in &m.detectors {
        out.push_str(&format!(" {:>w$}", short(d)));
    }
    out.push('\n');
    for i in 0..n {
        out.push_str(&format!("{:>w$}", short(&m.detectors[i])));
        for j in 0..n {
            let v = 100.0 * m.spill[i * n + j];
            out.push_str(&if i == j { format!(" {:>w$}", "-") } else { format!(" {v:>w$.2}") });
        }
        out.push('\n');
    }
    out
}

/// The matrix's condition number and its most similar signature pairs (cosine of the spillover rows, 0.8 or more,
/// most similar first). The Compensation screen and compute_compensation both read this.
#[derive(Debug, Clone)]
pub struct Quality {
    pub condition: f64,
    pub similar: Vec<(String, String, f64)>,
}

pub fn quality(spill: &[f64], d: usize, dets: &[String]) -> Quality {
    let condition = match sf_core::linalg::singular_values(spill, d, d) {
        Ok(sv) if !sv.is_empty() => {
            let (mx, mn) = (sv.iter().cloned().fold(f64::MIN, f64::max), sv.iter().cloned().fold(f64::MAX, f64::min));
            if mn > 0.0 { mx / mn } else { f64::INFINITY }
        }
        _ => f64::NAN,
    };
    let cos = crate::comp_wizard::cosine_matrix(spill, d);
    let mut pairs: Vec<(f64, usize, usize)> = (0..d).flat_map(|i| ((i + 1)..d).map(move |j| (i, j))).map(|(i, j)| (cos[i * d + j], i, j)).collect();
    pairs.sort_by(|a, b| b.0.total_cmp(&a.0));
    let similar = pairs.iter().take_while(|p| p.0 >= 0.8).map(|(c, i, j)| (short(&dets[*i]), short(&dets[*j]), *c)).collect();
    Quality { condition, similar }
}

/// How a condition number reads: under 10 stable, under 30 acceptable, else poorly conditioned.
pub fn condition_word(c: f64) -> &'static str {
    if c < 10.0 { "stable" } else if c < 30.0 { "acceptable" } else { "poorly conditioned: compensation will amplify noise" }
}

fn quality_lines(spill: &[f64], d: usize, dets: &[String]) -> String {
    let q = quality(spill, d, dets);
    let similar: Vec<String> = q.similar.iter().map(|(a, b, c)| format!("{a} and {b} {c:.2}")).collect();
    format!(
        "Condition number {:.1} ({}). {}",
        q.condition,
        condition_word(q.condition),
        if similar.is_empty() { "No two signatures are similar (all cosines below 0.8).".to_string() } else { format!("Similar signatures (cosine >= 0.8; hard to tell apart): {}.", similar.join(", ")) }
    )
}

/// What the last compute_compensation measured, kept for the Compensation screen (its panels read these numbers and
/// never compute their own).
#[derive(Debug, Clone, Default)]
pub struct CompReport {
    /// The method key compute_compensation was given (refined, huber, ols, medians, slope) and its label.
    pub method: String,
    pub method_label: String,
    pub population: String,
    /// One row per control; empty for medians and slope, which do not report per control.
    pub controls: Vec<ControlRow>,
    pub rounds: usize,
    pub residual_slope: f64,
    /// Spillover spreading, from → into and the value, largest first; None when the method does not measure it.
    pub spreading: Option<Vec<(String, String, f64)>>,
}

#[derive(Debug, Clone)]
pub struct ControlRow {
    pub sample: usize,
    pub name: String,
    pub detector: String,
    pub n_events: usize,
    pub n_clean: usize,
    pub n_pos: usize,
    pub pos_min: f64,
    pub stain_index: f64,
    /// Badge labels, and whether one makes the control unusable.
    pub warnings: Vec<String>,
    pub blocks: bool,
}

fn short(d: &str) -> String {
    d.trim_end_matches("-A").to_string()
}

fn population_note(input: &Json) -> String {
    match input.get("population").and_then(Json::as_arr) {
        Some(a) if !a.is_empty() => format!("on {}", a.iter().filter_map(Json::as_str).collect::<Vec<_>>().join(" > ")),
        _ => "on all events (gate the cells first and pass 'population' for a cleaner estimate)".into(),
    }
}

fn samples_arg(app: &App, input: &Json) -> R<Vec<usize>> {
    let n = app.session.samples().len();
    match input.get("samples").and_then(Json::as_arr) {
        Some(a) if !a.is_empty() => a.iter().map(|v| v.as_f64().filter(|&x| x >= 0.0 && (x as usize) < n && x.fract() == 0.0).map(|x| x as usize).ok_or(format!("samples are numbered 0 to {}", n.saturating_sub(1)))).collect(),
        _ => Ok((0..n).collect()),
    }
}

impl App {
    pub(super) fn run_comp_tool(&mut self, name: &str, input: &Json) -> Option<ToolOutput> {
        let r = match name {
            "get_compensation" => self.c_get(input).map(ToolOutput::ok),
            "find_single_stain_controls" => self.c_find().map(ToolOutput::ok),
            "compute_compensation" => self.c_compute(input).map(ToolOutput::ok),
            "apply_compensation" => self.c_apply(input).map(ToolOutput::ok),
            "set_spillover" => self.c_set(input).map(ToolOutput::ok),
            "estimate_spillover" => self.c_estimate(input).map(ToolOutput::ok),
            "remove_compensation" => self.c_remove(input).map(ToolOutput::ok),
            "check_compensation" => self.c_check(input),
            _ => return None,
        };
        Some(r.unwrap_or_else(ToolOutput::err))
    }

    /// The sample's raw detector values for the events of `input.population`, as a sample of its own
    /// (`None` when no population is given, or it is All Events).
    pub(super) fn gated_copy(&mut self, si: usize, input: &Json) -> R<Option<LoadedSample>> {
        let path: Vec<String> = match input.get("population").and_then(Json::as_arr) {
            Some(a) if !a.is_empty() => a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect(),
            _ => return Ok(None),
        };
        self.population_copy(si, &path)
    }

    /// The unstained tube that sets the positive cut: `unstained` (a sample number, or -1 for none), else the first
    /// sample named unstained with the same detectors as `like`. Gated to the same population as the controls.
    pub(super) fn unstained_for(&mut self, input: &Json, like: usize) -> R<Option<(usize, LoadedSample)>> {
        let n = self.session.samples().len();
        let si = match input.get("unstained").and_then(Json::as_f64) {
            Some(v) if v < 0.0 => return Ok(None),
            Some(v) if (v as usize) < n && v.fract() == 0.0 => v as usize,
            Some(_) => return Err(format!("unstained: samples are numbered 0 to {}", n - 1)),
            None => {
                let want = detectors(self.session.sample(like).base_channels());
                match (0..n).find(|&i| { let s = self.session.sample(i); s.name.to_ascii_lowercase().contains("unstain") && detectors(s.base_channels()) == want }) {
                    Some(i) => i,
                    None => return Ok(None),
                }
            }
        };
        let g = match self.gated_copy(si, input) {
            Ok(Some(g)) => g,
            Ok(None) => self.session.sample(si).clone(),
            // the unstained tube may not carry the controls' population; then its events are used as they are
            Err(_) => self.session.sample(si).clone(),
        };
        Ok(Some((si, g)))
    }

    /// A sample's raw detector values for the events of one population, as a sample of its own (`None` for an
    /// empty path, i.e. All Events). Used to compute and check compensation on the cells, without the debris.
    pub(super) fn population_copy(&mut self, si: usize, path: &[String]) -> R<Option<LoadedSample>> {
        if path.is_empty() {
            return Ok(None);
        }
        let refs: Vec<&str> = path.iter().map(String::as_str).collect();
        let node = self.session.tree(si).find(&refs).ok_or_else(|| format!("sample {si} ({}) has no population {}", self.session.sample(si).name, path.join(" > ")))?;
        let rows = self.session.evaluation(si)?.masks.get(node).and_then(|m| m.as_ref()).ok_or("that population has no events")?.indices();
        let s = self.session.sample(si);
        let (d, nb) = (s.channels.len(), s.n_base);
        let names: Vec<&str> = s.channels[..nb].iter().map(String::as_str).collect();
        let ev: Vec<f32> = rows.iter().flat_map(|&r| s.events[r * d..r * d + nb].iter().copied()).collect();
        let mut g = LoadedSample::synthetic(&s.name, &names, s.ranges[..nb].to_vec(), ev);
        g.labels = s.labels[..nb].to_vec();
        Ok(Some(g))
    }

    fn comp_sample(&self, input: &Json) -> R<usize> {
        if self.session.samples().is_empty() {
            return Err("No samples are loaded.".into());
        }
        let n = self.session.samples().len();
        match input.get("sample").and_then(Json::as_f64) {
            Some(v) if v >= 0.0 && (v as usize) < n && v.fract() == 0.0 => Ok(v as usize),
            Some(v) => Err(format!("sample {v} does not exist; samples are numbered 0 to {}", n - 1)),
            None => Ok((0..n).find(|&i| self.session.sample(i).comp.is_some()).unwrap_or(0)),
        }
    }

    fn c_get(&mut self, input: &Json) -> R<String> {
        let si = self.comp_sample(input)?;
        let mut out = String::from("Per sample:\n");
        for i in 0..self.session.samples().len() {
            let s = self.session.sample(i);
            let embedded = match s.embedded_spillover() {
                Some(Ok(m)) => format!("file has a {0}×{0} matrix", m.detectors.len()),
                Some(Err(e)) => format!("file matrix unreadable ({e})"),
                None => "no matrix in the file".into(),
            };
            let pre = s.precompensated();
            let applied = match &s.comp {
                Some(c) => format!("compensated ({}, {} detectors)", c.source, c.detectors.len()),
                None if !pre.is_empty() => format!("already compensated in the file ({} channel(s) such as {}; do not compensate again)", pre.len(), pre[0]),
                None => "not compensated".to_string(),
            };
            out.push_str(&format!("  {i}: {} - {applied}; {embedded}\n", s.name));
        }
        let s = self.session.sample(si);
        let (what, m) = match (&s.comp, s.embedded_spillover()) {
            (Some(c), _) => ("applied", Some(c.clone())),
            (None, Some(Ok(e))) => ("embedded in the file (not applied)", Some(e)),
            _ => ("none", None),
        };
        match m {
            Some(m) => out.push_str(&format!("Sample {si} matrix, {what}:\n{}", matrix_table(&m))),
            None => {
                let pre = s.precompensated();
                let raw = detectors(s.base_channels());
                if !pre.is_empty() {
                    out.push_str(&format!("Sample {si} has no matrix, and its file already holds {} compensated or unmixed channel(s) ({}): gate on them, do not compensate them again; check_compensation judges them as they are.\n", pre.len(), pre.join(", ")));
                }
                if !raw.is_empty() {
                    out.push_str(&format!("Sample {si}{} raw detectors that can be compensated: {}\n", if pre.is_empty() { " has no matrix;" } else { "'s" }, raw.join(", ")));
                }
            }
        }
        if let Some(e) = &self.comp.matrix {
            if s.comp.as_ref() != Some(e) {
                out.push_str(&format!("The Compensation editor holds a different, unapplied {0}×{0} matrix ({1}).\n", e.detectors.len(), e.source));
            }
        }
        out.push_str(&format!("Compensated values are the {COMP_PREFIX}<detector> channels."));
        Ok(out)
    }

    fn c_find(&mut self) -> R<String> {
        if self.session.samples().is_empty() {
            return Err("No samples are loaded.".into());
        }
        // each sample is judged on its own detectors: a workspace can hold files of different panels or cytometers
        let mut panels: Vec<Vec<String>> = Vec::new();
        for i in 0..self.session.samples().len() {
            let d = detectors(self.session.sample(i).base_channels());
            if !panels.contains(&d) {
                panels.push(d);
            }
        }
        let mut out = match panels.as_slice() {
            [one] => format!("Detectors: {}\n", one.join(", ")),
            many => format!("The samples have {} different detector sets (panels):\n{}\n", many.len(), many.iter().map(|d| format!("  {}", d.join(", "))).collect::<Vec<_>>().join("\n")),
        };
        let mut stained_samples: Vec<(usize, String, String)> = Vec::new();
        for i in 0..self.session.samples().len() {
            let s = self.session.sample(i);
            let dets = detectors(s.base_channels());
            let by_name = detector_from_name(&s.name, &dets);
            let by_signal = detector_from_signal(s, &dets);
            let looks_unstained = { let n = s.name.to_ascii_lowercase(); n.contains("unstain") || n.contains("blank") || n.contains("neg") };
            // an FMO (fluorescence minus one) is a control too, not a sample: it is stained with every dye but one
            if crate::positivity::is_fmo_name(&s.name) {
                // the marker it leaves out, as the name says, matched to the panel's own marker names: "TREG_CD4 FMO_012"
                // -> CD4, "TREG_CD197FMO_011" -> CD197, "FMO CD25_Unmixed" -> CD25, "FMO live dead_Unmixed" -> live dead
                let panel: Vec<String> = s.labels.iter().zip(&s.channels).filter(|(l, c)| !l.trim().is_empty() && !l.eq_ignore_ascii_case(c)).map(|(l, _)| l.trim().to_string()).collect();
                let marker = crate::positivity::fmo_marker(&s.name, &panel).unwrap_or_default();
                out.push_str(&format!("  {i}: {} - FMO control{} (every dye but one: a threshold control for that marker, not a single stain or a sample)\n", s.name, if marker.is_empty() { String::new() } else { format!(", by its name for {marker}") }));
                continue;
            }
            if crate::positivity::is_fmo_reference_name(&s.name) {
                // "PBMC multicolor for FMOs": the full stain the FMO tubes are compared with (validation B-1)
                out.push_str(&format!("  {i}: {} - fully stained sample, named as the reference for the FMO tubes (not a control)\n", s.name));
                continue;
            }
            let verdict = match (&by_name, &by_signal) {
                (Some(a), Some(b)) if a == b => format!("control for {a} (name and signal agree)"),
                (Some(a), Some(b)) => format!("named for {a}, but its brightest detector is {b}: check"),
                (Some(a), None) => format!("named for {a}"),
                (None, _) if looks_unstained => "unstained control".to_string(),
                (None, Some(b)) => {
                    stained_samples.push((i, s.name.clone(), b.clone()));
                    continue;
                }
                (None, None) => "no fluorescence detectors".into(),
            };
            out.push_str(&format!("  {i}: {} - {verdict}\n", s.name));
        }
        // the stained samples: listed when few, summed up when many (ALTRA-10: 90 lines for an experiment of samples)
        match stained_samples.len() {
            0 => {}
            k if k <= 6 => {
                for (i, name, b) in &stained_samples {
                    out.push_str(&format!("  {i}: {name} - not named as a control (brightest detector {b}); probably a stained sample\n"));
                }
            }
            k => out.push_str(&format!(
                "  {k} samples are not named as controls and look like stained samples ({}{}).\n",
                stained_samples.iter().take(5).map(|(i, n, _)| format!("{i} {n}")).collect::<Vec<_>>().join(", "),
                if k > 5 { ", ..." } else { "" }
            )),
        }
        if !stained_samples.is_empty() && stained_samples.len() == self.session.samples().len() {
            out.push_str("No single-stain, FMO or unstained tube is among the samples: compensation cannot be computed from controls here (use the files' own matrices, or estimate_spillover from tube pairs).\n");
        }
        Ok(out.trim_end().to_string())
    }

    /// Spillover of one dye from pairs of tubes that differ only by that dye (the same donor with and without it):
    /// for a population, (median in the receiving detector, with − without) / (median in the dye's detector, with −
    /// without), raw values, per pair and the median of the pairs. For data without single-stain controls; it needs
    /// the other detectors' voltages to match within each pair (fcs_diagnostics says when they do not).
    fn c_estimate(&mut self, input: &Json) -> R<String> {
        let n = self.session.samples().len();
        let pairs: Vec<(usize, usize)> = input
            .get("pairs")
            .and_then(Json::as_arr)
            .ok_or("'pairs' is required: [{\"stained\": sample, \"unstained\": sample}, ...] (the same cells with and without the dye)")?
            .iter()
            .map(|p| {
                let get = |k: &str| p.get(k).and_then(Json::as_f64).filter(|&v| v >= 0.0 && (v as usize) < n).map(|v| v as usize).ok_or(format!("each pair needs '{k}', a sample number 0 to {}", n.saturating_sub(1)));
                Ok((get("stained")?, get("unstained")?))
            })
            .collect::<R<_>>()?;
        if pairs.is_empty() {
            return Err("give at least one pair".into());
        }
        let from = self.channel_arg(pairs[0].0, input.get("from").and_then(Json::as_str).ok_or("'from' is required: the dye's own detector")?)?;
        let into: Vec<String> = match input.get("into").and_then(Json::as_arr) {
            Some(a) if !a.is_empty() => a.iter().filter_map(Json::as_str).map(|c| self.channel_arg(pairs[0].0, c)).collect::<R<_>>()?,
            _ => detectors(self.session.sample(pairs[0].0).base_channels()).into_iter().filter(|d| *d != from).collect(),
        };
        let path: Vec<String> = input.get("population").and_then(Json::as_arr).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect()).unwrap_or_default();
        let refs: Vec<&str> = path.iter().map(String::as_str).collect();
        let median_of = |app: &mut Self, si: usize, ch: &str| -> R<f64> {
            let node = if refs.is_empty() { GateTree::ROOT } else { app.session.tree(si).find(&refs).ok_or(format!("sample {si} has no population {}", path.join(" ▸ ")))? };
            let v = app.session.population_values(si, node, ch)?;
            if v.is_empty() {
                return Err(format!("sample {si}: the population is empty"));
            }
            Ok(sf_core::stats::median(&v))
        };
        let mut t = format!("Spillover of {from} estimated from {} tube pair(s) on {} (raw medians; (into with − into without) / ({from} with − {from} without)):\npair\t{from} rise", pairs.len(), if path.is_empty() { "All Events".to_string() } else { path.join(" ▸ ") });
        for d in &into {
            t.push_str(&format!("\t{d} %"));
        }
        t.push('\n');
        let mut per: Vec<Vec<f64>> = vec![Vec::new(); into.len()];
        let mut weak = Vec::new();
        for &(st, un) in &pairs {
            let rise = median_of(self, st, &from)? - median_of(self, un, &from)?;
            t.push_str(&format!("{} − {}\t{rise:.1}", self.session.sample(st).name.trim_end_matches(".fcs"), self.session.sample(un).name.trim_end_matches(".fcs")));
            if rise <= 0.0 {
                weak.push(self.session.sample(st).name.clone());
            }
            for (k, d) in into.iter().enumerate() {
                let s = (median_of(self, st, d)? - median_of(self, un, d)?) / rise;
                per[k].push(s);
                t.push_str(&format!("\t{:.2}", 100.0 * s));
            }
            t.push('\n');
        }
        t.push_str("median of the pairs");
        // only a POSITIVE estimate the pairs agree on is spillover: a negative median is noise or a difference between
        // the tubes, and pairs that disagree in sign or spread more than the median itself make an estimate unreliable
        let (mut suggested, mut unreliable, mut negative) = (Vec::new(), Vec::new(), Vec::new());
        for (k, d) in into.iter().enumerate() {
            let m = sf_core::stats::median(&per[k]);
            t.push_str(&format!("\t{:.2}", 100.0 * m));
            let (lo, hi) = (per[k].iter().copied().fold(f64::INFINITY, f64::min), per[k].iter().copied().fold(f64::NEG_INFINITY, f64::max));
            let agree = per[k].len() < 2 || (per[k].iter().all(|v| v.signum() == m.signum()) && hi - lo <= m.abs());
            if m < -0.005 {
                negative.push(format!("{d} {:.2} %", 100.0 * m));
            } else if m >= 0.005 && agree {
                suggested.push(format!("{from} into {d} = {:.2} %", 100.0 * m));
            } else if m >= 0.005 {
                unreliable.push(format!("{d} {:.2} % (pairs from {:.2} to {:.2} %)", 100.0 * m, 100.0 * lo, 100.0 * hi));
            }
        }
        t.push('\n');
        if !weak.is_empty() {
            t.push_str(&format!("Warning: the dye does not raise {from} in {} — those pairs say nothing; check which tube is stained.\n", weak.join(", ")));
        }
        if !unreliable.is_empty() {
            t.push_str(&format!("Unreliable (the pairs disagree in sign or spread more than the estimate): {}. Do not apply these without a control.\n", unreliable.join(", ")));
        }
        if !negative.is_empty() {
            t.push_str(&format!("Negative (no spillover: noise or a difference between the tubes, not applied): {}.\n", negative.join(", ")));
        }
        // the dye's own detector at another voltage within a pair changes the scale of the estimate (on the WGA blood data
        // FITC ran at 225 V with the dye and 412 V without): the estimate then holds only for the stained tubes' setting
        let volts = |s: &crate::sample::LoadedSample, ch: &str| -> Option<String> {
            let n = s.keywords.iter().find(|(k, v)| k.to_ascii_uppercase().starts_with("$P") && k.to_ascii_uppercase().ends_with('N') && v.trim() == ch).map(|(k, _)| k[2..k.len() - 1].to_string())?;
            s.keywords.iter().find(|(k, _)| k.eq_ignore_ascii_case(&format!("$P{n}V"))).map(|(_, v)| v.trim().to_string())
        };
        let differ: Vec<String> = pairs.iter().filter_map(|&(st, un)| match (volts(self.session.sample(st), &from), volts(self.session.sample(un), &from)) {
            (Some(a), Some(b)) if a != b => Some(format!("{} at {a} V vs {} at {b} V", self.session.sample(st).name.trim_end_matches(".fcs"), self.session.sample(un).name.trim_end_matches(".fcs"))),
            _ => None,
        }).collect();
        if !differ.is_empty() {
            t.push_str(&format!("Note: {from} ran at different voltages within a pair ({}): the estimate holds for the stained tubes' setting, and can exceed 100 %.\n", differ.join("; ")));
        }
        t.push_str(&if suggested.is_empty() { "No spillover of 0.5 % or more.\n".to_string() } else { format!("Above 0.5 %: {}. Apply with apply_compensation (matrix custom) or set_spillover, then check: the population's compensated medians should match between the tubes of each pair.\n", suggested.join(", ")) });
        Ok(t)
    }

    fn c_compute(&mut self, input: &Json) -> R<String> {
        if self.session.samples().is_empty() {
            return Err("No samples are loaded.".into());
        }
        let n = self.session.samples().len();
        // each control is checked against its own detectors (a workspace can hold several panels); the matrix takes
        // the first control's detectors
        let dets_of = |i: usize| detectors(self.session.sample(i).base_channels());
        let controls: Vec<(usize, String)> = match input.get("controls").and_then(Json::as_arr) {
            Some(a) if !a.is_empty() => a
                .iter()
                .map(|c| {
                    let s = c.get("sample").and_then(Json::as_f64).filter(|&v| v >= 0.0 && (v as usize) < n).ok_or("each control needs a valid 'sample'")? as usize;
                    let d = c.get("detector").and_then(Json::as_str).ok_or("each control needs a 'detector'")?;
                    let dets = dets_of(s);
                    let d = dets.iter().find(|x| x.eq_ignore_ascii_case(d)).cloned().ok_or_else(|| format!("'{d}' is not a detector of sample {s}; its detectors: {}", dets.join(", ")))?;
                    Ok((s, d))
                })
                .collect::<R<_>>()?,
            _ => (0..n).filter_map(|i| detector_from_name(&self.session.sample(i).name, &dets_of(i)).map(|d| (i, d))).collect(),
        };
        if controls.is_empty() {
            return Err("no single-stain controls given or recognised by file name; use find_single_stain_controls and pass 'controls'".into());
        }
        let dets = dets_of(controls[0].0);
        let est = match input.get("method").and_then(Json::as_str).unwrap_or("medians") {
            "slope" => Estimator::Slope,
            "medians" => Estimator::Medians,
            "refined" => return self.c_compute_wizard(input, &controls, crate::comp_wizard::Method::Refined),
            "huber" => return self.c_compute_wizard(input, &controls, crate::comp_wizard::Method::Huber),
            "ols" | "least_squares" => return self.c_compute_wizard(input, &controls, crate::comp_wizard::Method::LeastSquares),
            m => return Err(format!("unknown method '{m}' (medians, slope, refined, huber or ols)")),
        };
        // only the detectors that have a control are compensated
        let used: Vec<String> = dets.iter().filter(|d| controls.iter().any(|(_, c)| c == *d)).cloned().collect();
        // with a population, each control is cut to those events first (stained and unstained cells of the same kind)
        let gated: Vec<Option<LoadedSample>> = (0..n).map(|i| if controls.iter().any(|(c, _)| *c == i) { self.gated_copy(i, input) } else { Ok(None) }).collect::<R<_>>()?;
        let unst = self.unstained_for(input, controls[0].0)?;
        let refs: Vec<&LoadedSample> = (0..n).map(|i| gated[i].as_ref().unwrap_or_else(|| self.session.sample(i))).collect();
        let r = spillover_from_controls_with(&refs, &controls, &used, est, unst.as_ref().map(|(_, g)| g))?;
        let mut out = format!("Computed from {} control(s) with the {} method, {}{}:\n{}", controls.len(), if est == Estimator::Slope { "slope" } else { "medians" }, population_note(input), match &unst {
            Some((u, _)) => format!(", positives above unstained sample {u} ({})", self.session.sample(*u).name),
            None => ", positives from each control's own split (no unstained tube: give 'unstained' for a firmer cut)".to_string(),
        }, matrix_table(&r.matrix));
        if !r.notes.is_empty() {
            out.push_str(&format!("Notes: {}\n", r.notes.join("; ")));
        }
        self.comp.use_matrix(r.matrix.clone(), r.notes.clone());
        self.comp.for_sample = Some(controls[0].0);
        self.comp.report = Some(CompReport { method: if est == Estimator::Slope { "slope" } else { "medians" }.into(), method_label: est.label().into(), population: population_note(input), ..CompReport::default() });
        match input.get("apply_to").and_then(Json::as_str).unwrap_or("none") {
            "none" => out.push_str("It is in the Compensation editor, not applied. Check it with check_compensation (matrix \"editor\") on the controls, then apply_compensation."),
            target => {
                let samples: Vec<usize> = if target == "all_samples" || target == "all" { (0..n).collect() } else { self.session.member_indices(target) };
                if samples.is_empty() {
                    return Err(format!("no sample group \"{target}\""));
                }
                out.push_str(&self.apply_matrix(&r.matrix, &samples, Mode::Standard));
            }
        }
        out.push_str(&format!("\n{}", quality_lines(&r.matrix.spill, r.matrix.detectors.len(), &r.matrix.detectors)));
        out.push_str(&self.physics_note(&r.matrix));
        out.push_str(&self.refcheck_line(input, &controls, &r.matrix));
        out.push_str(" Spillover spreading is measured by methods refined, huber and ols (or see check_compensation).");
        self.status = format!("AI agent computed a {0}×{0} compensation matrix from {1} control(s).", used.len(), controls.len());
        Ok(out)
    }

    /// compute_compensation with the wizard's regression methods: robust regression with refinement (AutoSpill-style),
    /// Huber, or least squares; per-control negative/positive limits; and the quality the wizard measures (per-control
    /// report, spillover spreading, signature similarity, condition number).
    fn c_compute_wizard(&mut self, input: &Json, controls: &[(usize, String)], method: crate::comp_wizard::Method) -> R<String> {
        use crate::comp_wizard::{compute, CleanMode, ControlSetup, NegSource, Options, SplitMethod};
        let n = self.session.samples().len();
        let dets = detectors(self.session.sample(controls[0].0).base_channels());
        let used: Vec<String> = dets.iter().filter(|d| controls.iter().any(|(_, c)| c == *d)).cloned().collect();
        let gated_input = input.get("population").and_then(Json::as_arr).is_some_and(|a| !a.is_empty());
        // per-control limits set by hand: [{"sample", "detector", "negative_max", "positive_min"}]
        let manual = |s: usize| -> Option<(f64, f64)> {
            let c = input.get("controls")?.as_arr()?.iter().find(|c| c.get("sample").and_then(Json::as_f64) == Some(s as f64))?;
            let (nm, pm) = (c.get("negative_max").and_then(Json::as_f64), c.get("positive_min").and_then(Json::as_f64));
            match (nm, pm) {
                (Some(a), Some(b)) => Some((a, b)),
                (Some(a), None) => Some((a, a)),
                (None, Some(b)) => Some((b, b)),
                _ => None,
            }
        };
        let setups: Vec<ControlSetup> = controls.iter().map(|(s, d)| ControlSetup { sample: *s, detector: d.clone(), manual: manual(*s), neg: None, scatter: None }).collect();
        let mut owned: Vec<Option<LoadedSample>> = (0..n).map(|i| if controls.iter().any(|(c, _)| *c == i) { self.gated_copy(i, input) } else { Ok(None) }).collect::<R<_>>()?;
        let unst = self.unstained_for(input, controls[0].0)?;
        if let Some((u, g)) = &unst {
            owned[*u] = Some(g.clone());
        }
        let refs: Vec<&LoadedSample> = (0..n).map(|i| owned[i].as_ref().unwrap_or_else(|| self.session.sample(i))).collect();
        let opt = Options {
            method,
            split: SplitMethod::Auto,
            // a population given by the agent is already the clean cells; otherwise the wizard keeps the dominant scatter population
            clean: if gated_input { CleanMode::Off } else { CleanMode::Dominant(0.12) },
            negative: unst.as_ref().map_or(NegSource::Own, |(u, _)| NegSource::Unstained(*u)),
            scatter_axes: None,
        };
        let r = compute(&refs, &setups, &used, &opt)?;
        let mut out = format!("Computed from {} control(s) with {}, {}:\n{}", controls.len(), method.label(), population_note(input), matrix_table(&r.matrix));
        out.push_str("Controls:\n");
        for c in &r.reports {
            let badges: Vec<&str> = c.badges.iter().filter(|b| !(gated_input && **b == crate::comp_wizard::Badge::NoScatterCleanup)).map(|b| b.label()).collect();
            out.push_str(&format!(
                "  sample {} ({}) on {}: {} of {} events used, {} positive above {}, {} negative up to {}, stain index {:.1}{}\n",
                c.sample,
                self.session.sample(c.sample).name,
                short(&c.detector),
                c.n_clean,
                c.n_events,
                c.n_pos,
                super::assistant_tools::fmt_val(c.pos_min),
                c.n_neg,
                super::assistant_tools::fmt_val(c.neg_max),
                c.stain_index,
                if badges.is_empty() { String::new() } else { format!(" — {}", badges.join("; ")) }
            ));
        }
        if r.rounds > 0 {
            out.push_str(&format!("Refinement: {} round(s); largest slope left on a compensated control {:.4}.\n", r.rounds, r.residual_slope));
        }
        out.push_str(&quality_lines(&r.matrix.spill, used.len(), &used));
        out.push_str(&self.physics_note(&r.matrix));
        // spillover spreading: the noise each stained detector adds to the others once compensated
        let d = used.len();
        let mut top: Vec<(f64, usize, usize)> = (0..d * d).filter(|k| k / d != k % d).map(|k| (r.spread[k], k / d, k % d)).filter(|t| t.0 > 0.0).collect();
        top.sort_by(|a, b| b.0.total_cmp(&a.0));
        let rows: Vec<ControlRow> = r
            .reports
            .iter()
            .map(|c| {
                let badges: Vec<crate::comp_wizard::Badge> = c.badges.iter().copied().filter(|b| !(gated_input && *b == crate::comp_wizard::Badge::NoScatterCleanup)).collect();
                ControlRow { sample: c.sample, name: self.session.sample(c.sample).name.clone(), detector: short(&c.detector), n_events: c.n_events, n_clean: c.n_clean, n_pos: c.n_pos, pos_min: c.pos_min, stain_index: c.stain_index, warnings: badges.iter().map(|b| b.label().to_string()).collect(), blocks: badges.iter().any(|b| b.blocks()) }
            })
            .collect();
        let key = match method { crate::comp_wizard::Method::Huber => "huber", crate::comp_wizard::Method::LeastSquares => "ols", _ => "refined" };
        self.comp.report = Some(CompReport { method: key.into(), method_label: method.label().into(), population: population_note(input), controls: rows, rounds: r.rounds, residual_slope: r.residual_slope, spreading: Some(top.iter().map(|(v, i, j)| (short(&used[*i]), short(&used[*j]), *v)).collect()) });
        if !top.is_empty() {
            out.push_str(&format!(
                " Spillover spreading (noise SD added per sqrt of intensity; above about 1 hides dim populations in that detector), largest: {}.",
                top.iter().take(6).map(|(v, i, j)| format!("{} into {} {v:.2}", short(&used[*i]), short(&used[*j]))).collect::<Vec<_>>().join(", ")
            ));
        } else {
            out.push_str(" Spillover spreading: none measurable (no control adds intensity-dependent noise to another detector).");
        }
        if !r.notes.is_empty() {
            out.push_str(&format!("\nNotes: {}", r.notes.join("; ")));
        }
        out.push_str(&self.refcheck_line(input, controls, &r.matrix));
        self.comp.use_matrix(r.matrix.clone(), r.notes.clone());
        self.comp.for_sample = Some(controls[0].0);
        self.session.spread = Some(crate::session::Spread { detectors: used.clone(), values: r.spread.clone(), source: format!("compute_compensation, {} control(s)", controls.len()) });
        match input.get("apply_to").and_then(Json::as_str).unwrap_or("none") {
            "none" => out.push_str("\nIt is in the Compensation editor, not applied. Check it with check_compensation (matrix \"editor\") on the controls, then apply_compensation."),
            target => {
                let samples: Vec<usize> = if target == "all_samples" || target == "all" { (0..n).collect() } else { self.session.member_indices(target) };
                if samples.is_empty() {
                    return Err(format!("no sample group \"{target}\""));
                }
                out.push('\n');
                out.push_str(&self.apply_matrix(&r.matrix, &samples, Mode::Standard));
            }
        }
        self.status = format!("AI agent computed a {0}×{0} compensation matrix from {1} control(s) ({2}).", used.len(), controls.len(), method.label());
        Ok(out)
    }

    /// compute_compensation's line on the controls themselves (CompensAID-style reference check).
    fn refcheck_line(&mut self, input: &Json, controls: &[(usize, String)], m: &CompInfo) -> String {
        let bad = self.refcheck_summary(input, controls, Some(m));
        if bad.is_empty() {
            "\nReference check (CompensAID-style segments): every control's spillover is the same from dim to bright and its negatives match its positives' background.".to_string()
        } else {
            format!("\nReference check (CompensAID-style segments) finds {} control(s) that are not good references: {}. Details and pictures: check_compensation_references.", bad.len(), bad.join("; "))
        }
    }

    fn apply_matrix(&mut self, m: &CompInfo, samples: &[usize], mode: Mode) -> String {
        let mut failed = Vec::new();
        for &i in samples {
            if let Err(e) = self.session.set_compensation(i, m, mode) {
                failed.push(format!("{}: {e}", self.session.sample(i).name));
            }
        }
        self.comp.matrix = Some(m.clone());
        let ok = samples.len() - failed.len();
        self.status = format!("AI agent applied a {0}×{0} compensation matrix to {ok} sample(s). Ctrl+Z does not undo compensation; apply another matrix or remove it.", m.detectors.len());
        format!("Applied to {ok} sample(s){}.", if failed.is_empty() { String::new() } else { format!("; not applied to {}", failed.join("; ")) })
    }

    fn c_apply(&mut self, input: &Json) -> R<String> {
        let samples = samples_arg(self, input)?;
        if samples.is_empty() {
            return Err("No samples are loaded.".into());
        }
        let mode = if input.get("non_negative").and_then(Json::as_bool).unwrap_or(false) { Mode::NonNegative } else { Mode::Standard };
        match input.get("matrix").and_then(Json::as_str).unwrap_or("") {
            "editor" => {
                let m = self.comp.matrix.clone().ok_or("the Compensation editor holds no matrix; use compute_compensation or matrix \"custom\"")?;
                Ok(self.apply_matrix(&m, &samples, mode))
            }
            "embedded" => {
                let (mut ok, mut failed) = (0, Vec::new());
                for &i in &samples {
                    match self.session.sample(i).embedded_spillover() {
                        Some(Ok(m)) => match self.session.set_compensation(i, &m, mode) {
                            Ok(()) => ok += 1,
                            Err(e) => failed.push(format!("{}: {e}", self.session.sample(i).name)),
                        },
                        Some(Err(e)) => failed.push(format!("{}: {e}", self.session.sample(i).name)),
                        None => failed.push(format!("{}: no matrix in the file", self.session.sample(i).name)),
                    }
                }
                self.status = format!("AI agent applied each file's own matrix to {ok} sample(s).");
                Ok(format!("Applied each file's own matrix to {ok} sample(s){}.", if failed.is_empty() { String::new() } else { format!("; not to {}", failed.join("; ")) }))
            }
            "custom" => {
                let dets: Vec<String> = input.get("detectors").and_then(Json::as_arr).ok_or("a custom matrix needs 'detectors'")?.iter().filter_map(|d| d.as_str().map(str::to_string)).collect();
                let rows = input.get("spillover").and_then(Json::as_arr).ok_or("a custom matrix needs 'spillover' (rows of fractions)")?;
                let n = dets.len();
                if n == 0 || rows.len() != n {
                    return Err(format!("'spillover' needs {n} rows, one per detector"));
                }
                let mut spill = Vec::with_capacity(n * n);
                for (i, row) in rows.iter().enumerate() {
                    let r = row.as_arr().filter(|r| r.len() == n).ok_or(format!("row {i} needs {n} numbers"))?;
                    for (j, v) in r.iter().enumerate() {
                        let v = v.as_f64().filter(|v| v.is_finite()).ok_or(format!("row {i} column {j} is not a number"))?;
                        spill.push(if i == j { 1.0 } else { v });
                    }
                }
                if spill.iter().any(|v| v.abs() > 5.0) {
                    return Err("spillover values are fractions (0.12 = 12 %); a value above 5 looks like a percentage".into());
                }
                let m = CompInfo { detectors: dets, spill, source: "set by an agent".into() };
                Ok(self.apply_matrix(&m, &samples, mode))
            }
            other => Err(format!("matrix must be \"editor\", \"embedded\" or \"custom\", not \"{other}\"")),
        }
    }

    fn c_set(&mut self, input: &Json) -> R<String> {
        let si = self.comp_sample(input)?;
        let mut m = self.session.sample(si).comp.clone().ok_or(format!("sample {si} is not compensated; apply a matrix first"))?;
        let find = |k: &str| -> R<usize> {
            let d = input.get(k).and_then(Json::as_str).ok_or(format!("'{k}' is required"))?;
            m.detectors.iter().position(|x| x.eq_ignore_ascii_case(d)).ok_or_else(|| format!("'{d}' is not in the matrix ({})", m.detectors.join(", ")))
        };
        let (i, j) = (find("from")?, find("into")?);
        if i == j {
            return Err("a detector's spill into itself is always 100 %".into());
        }
        let pct = input.get("percent").and_then(Json::as_f64).filter(|v| v.is_finite() && v.abs() <= 500.0).ok_or("'percent' is required (e.g. 12.5)")?;
        let n = m.detectors.len();
        let old = 100.0 * m.spill[i * n + j];
        let same: Vec<usize> = (0..self.session.samples().len()).filter(|&k| self.session.sample(k).comp.as_ref() == Some(&m)).collect();
        let before = m.clone();
        m.spill[i * n + j] = pct / 100.0;
        m.source = "edited".into();
        // the compensation editor follows when it holds the same matrix (FR-4: the edit reached the samples only)
        let editor = match &self.comp.matrix {
            Some(e) if e.detectors == before.detectors && e.spill == before.spill => {
                self.comp.matrix = Some(m.clone());
                " The compensation editor's matrix was changed the same way."
            }
            Some(_) => " The compensation editor holds a different matrix and was left as it is.",
            None => "",
        };
        // each sample is re-applied in the mode it was compensated with (a non-negative compensation stays one)
        let modes: Vec<Mode> = same.iter().map(|&k| self.session.sample(k).comp_mode).collect();
        let mut applied = Vec::new();
        for mode in [Mode::Standard, Mode::NonNegative] {
            let these: Vec<usize> = same.iter().zip(&modes).filter(|(_, m)| **m == mode).map(|(k, _)| *k).collect();
            if !these.is_empty() {
                applied.push(format!("{}{}", self.apply_matrix(&m, &these, mode), if mode == Mode::NonNegative { " (negative values set to zero, as before)" } else { "" }));
            }
        }
        let applied = applied.join(" ");
        Ok(format!("{} into {}: {old:.2} % → {pct:.2} %. {applied}{editor}", m.detectors[i], m.detectors[j]))
    }

    fn c_remove(&mut self, input: &Json) -> R<String> {
        let samples = samples_arg(self, input)?;
        let mut n = 0;
        for &i in &samples {
            if self.session.sample(i).comp.is_some() {
                self.session.clear_compensation(i);
                n += 1;
            }
        }
        self.status = format!("AI agent removed compensation from {n} sample(s).");
        Ok(format!("Removed compensation from {n} sample(s)."))
    }

    /// Coefficients of 5 % or more that the two detectors' dyes cannot produce (ALTRA-8), as a line to append; empty
    /// when every coefficient is possible or the dyes are not known.
    pub(super) fn physics_note(&self, m: &CompInfo) -> String {
        let chans: Vec<(String, Option<String>)> = m.detectors.iter().map(|d| (d.clone(), self.session.marker(d))).collect();
        let lib = crate::dye_library::loaded();
        let (matched, _) = crate::panel_check::conflicts(&chans, 30, lib.as_deref());
        let bad = crate::panel_check::implausible(m, &matched, 0.05);
        if bad.is_empty() {
            return String::new();
        }
        format!(
            "
Physically impossible coefficient(s), likely a control on the wrong detector, a mislabelled or autofluorescent control, or a matrix from another panel: {}.",
            bad.iter().take(8).map(|x| format!("{} into {} {:.1} % ({})", x.from, x.into, 100.0 * x.value, x.reason)).collect::<Vec<_>>().join("; ")
        )
    }

    /// check_compensation without a matrix, on already compensated / unmixed data (ALTRA-5, ALTRA-14).
    fn c_check_unmixed(&mut self, si: usize, input: &Json) -> R<ToolOutput> {
        let gated = self.gated_copy(si, input)?;
        let s: &LoadedSample = gated.as_ref().unwrap_or_else(|| self.session.sample(si));
        let mut chans = s.precompensated();
        if chans.is_empty() {
            chans = s.channels.iter().filter(|c| c.starts_with(crate::sample::UNMIX_PREFIX)).cloned().collect();
        }
        // spectral data spread their negatives over thousands: a cut on asinh(x/150) splits the negatives themselves
        let (cof, cof_note) = match crate::embed::suggest_cofactor(&[s], &chans) {
            Some((c, why)) => (c, format!("asinh(x/{c}), the spectral cofactor ({why})")),
            None => (150.0, "asinh(x/150)".to_string()),
        };
        // a single-stain control judges the unmixing only through its own dye's channel: the others carry no stain
        let stained = input.get("control_detector").and_then(Json::as_str).and_then(|d| chans.iter().find(|x| x.eq_ignore_ascii_case(d)).cloned()).or_else(|| detector_from_name(&s.name, &chans));
        let r = crate::comp_check::unmixed_check(s, &chans, cof, stained.as_deref())?;
        // the extracted autofluorescence parameter (AF-A, Unmix-AF, AF1-A), not an Alexa Fluor dye (AF647-A)
        let is_af = |c: &str| {
            let u = c.to_ascii_uppercase();
            let base = u.trim_start_matches("UNMIX-").trim_end_matches("-A").trim_end_matches("-H");
            base == "AF" || base.ends_with("-AF") || (base.len() == 3 && base.starts_with("AF") && base.as_bytes()[2].is_ascii_digit())
        };
        let label = |c: &str| {
            let af = if is_af(c) { " (autofluorescence)" } else { "" };
            self.session.marker(c).map(|m| format!("{c} ({m}){af}")).unwrap_or_else(|| format!("{c}{af}"))
        };
        let mut t = format!(
            "Sample {si} ({}), {}, {} events: no matrix; the {} channel(s) are already compensated or unmixed, so they are judged as they are. Cuts between negative and positive: Otsu on {cof_note}.\n",
            s.name,
            population_note(input),
            r.n,
            chans.len()
        );
        if let Some(d) = &stained {
            t.push_str(&format!("This is a single-stain control for {d}: only pairs with {d} as A judge the unmixing (pass control_detector to name another).\n"));
        }
        let off: Vec<&crate::comp_check::NegativeLevel> = r.levels.iter().filter(|l| l.offset).collect();
        if off.is_empty() {
            t.push_str("Every negative population sits near 0 (within twice its own spread, or under 500).\n");
        } else {
            t.push_str(&format!("Negative populations far from 0 ({}): on unmixed data a negative population should centre near 0; an offset usually means autofluorescence not extracted or an unmixing residual, and it moves every positive / negative cut on that channel:\n", off.len()));
            for l in &off {
                t.push_str(&format!("  {}: negatives centre at {:.0} (spread {:.0}, {} events)\n", label(&l.channel), l.centre, l.spread, l.n_negative));
            }
        }
        if r.drifts.is_empty() {
            t.push_str("No marker's negatives drift as another marker rises (drift under half their spread, or under 50): no sign of an unmixing error between any pair.\n");
        } else {
            t.push_str(&format!("{} pair(s) where B's NEGATIVE events move as A rises (A-bright against A-negative events; co-expression changes how many B cells are positive, not where B's negatives sit). Up = A's signal left in B, down = too much taken out. Judge each on the picture (view_plot A against B):\n", r.drifts.len()));
            for x in r.drifts.iter().take(15) {
                t.push_str(&format!("  {} -> {}: B's negatives {} by {:.0} (their spread {:.0}; {} A-bright events)\n", label(&x.a), label(&x.b), if x.drift > 0.0 { "rise" } else { "fall" }, x.drift.abs(), x.spread, x.n_bright));
            }
        }
        t.push_str("All levels per channel: ");
        t.push_str(&r.levels.iter().map(|l| format!("{} {:.0}±{:.0}", l.channel, l.centre, l.spread)).collect::<Vec<_>>().join(", "));
        self.status = format!("AI agent checked the unmixing of sample {si} (no matrix).");
        Ok(ToolOutput::ok(t))
    }

    fn c_check(&mut self, input: &Json) -> R<ToolOutput> {
        let si = self.comp_sample(input)?;
        let s = self.session.sample(si);
        let which = input.get("matrix").and_then(Json::as_str);
        let m = match which {
            Some("applied") => s.comp.clone().ok_or(format!("sample {si} has no applied matrix"))?,
            Some("editor") => self.comp.matrix.clone().ok_or("the Compensation editor holds no matrix")?,
            Some("embedded") => s.embedded_spillover().ok_or(format!("sample {si}'s file has no matrix"))??,
            Some(o) => return Err(format!("matrix must be applied, editor or embedded, not '{o}'")),
            // an identity matrix in an unmixed file (SpectroFlo writes one) is no matrix to check
            None => match s.comp.clone().or_else(|| self.comp.matrix.clone()).or_else(|| s.embedded_spillover().and_then(Result::ok).filter(|m| !m.is_identity())) {
                Some(m) => m,
                // already compensated or unmixed data: judged as they are (ALTRA-5)
                None if !s.precompensated().is_empty() || s.unmixed => return self.c_check_unmixed(si, input),
                None => return Err(format!("sample {si} has no matrix to check, and its channels are not marked as already compensated (FJComp-, Comp-, Unmix-)")),
            },
        };
        let threshold = input.get("threshold").and_then(Json::as_f64).unwrap_or(RESIDUAL_THRESHOLD);
        // the unstained tube's cut on each detector: the bright events are judged above it
        let unstained_cut: std::collections::BTreeMap<String, f64> = match self.unstained_for(input, si)? {
            Some((_, u)) => m
                .detectors
                .iter()
                .filter_map(|d| {
                    let c = u.channel_index(d)?;
                    let v: Vec<f64> = crate::comp_auto::unsaturated_rows(&u, &[c]).iter().map(|&r| u.events[r * u.channels.len() + c] as f64).collect();
                    (v.len() >= 100).then(|| (d.clone(), sf_core::stats::percentile(&v, crate::comp_auto::UNSTAINED_PERCENTILE)))
                })
                .collect(),
            None => Default::default(),
        };
        let gated = self.gated_copy(si, input)?;
        let s: &LoadedSample = gated.as_ref().unwrap_or_else(|| self.session.sample(si));
        let res = residual(s, &m, Mode::Standard, threshold)?;
        let mut text = format!("Sample {si} ({}), {}, {} events, matrix: {}.\n", s.name, population_note(input), res.n, m.source);
        let physics = self.physics_note(&m);
        if !physics.is_empty() {
            text.push_str(physics.trim_start());
            text.push('\n');
        }
        // a single-stain control judges the matrix only through pairs with ITS dye's detector: correlation between two
        // unstained detectors comes from dead or autofluorescent events bright in both, not from the matrix
        let stained = input.get("control_detector").and_then(Json::as_str).and_then(|d| m.detectors.iter().find(|x| x.eq_ignore_ascii_case(d)).cloned()).or_else(|| detector_from_name(&s.name, &m.detectors));
        let line = |f: &crate::comp_check::Flag| format!("  {} vs {}: r = {:+.2} ({})\n", res.detectors[f.a], res.detectors[f.b], f.r, f.verdict());
        let (own, other): (Vec<_>, Vec<_>) = res.flagged.iter().partition(|f| stained.as_ref().map_or(true, |d| res.detectors[f.a] == *d || res.detectors[f.b] == *d));
        match &stained {
            Some(d) => {
                text.push_str(&format!("This is a single-stain control for {d}: only pairs with {d} judge the matrix.\n"));
                // told it is a control, but its name says otherwise: a stained tube's correlations are often biology
                if detector_from_name(&s.name, &m.detectors).is_none() {
                    text.push_str(&format!("Caution: the file name does not mark this sample as a single-stain control for {d}. If it carries other stains, a correlation with {d} can be co-expression (e.g. bright cells dim for another marker) rather than spillover; judge on true single-stain controls where they exist.\n"));
                }
                // the bright events decide, as on the picture: a correlation over every event misses a small stained
                // population's tilt (CD8 bright cells pulled to -300 in AF700 while |r| stayed under 0.2)
                let bright = crate::comp_check::bright_residuals(s, &m, Mode::Standard, d, unstained_cut.get(d.as_str()).copied());
                let mut off: Vec<(String, f64, f64)> = Vec::new();
                // flat but raised: the positives sit above the negatives by 0.4 % of the stain's rise or more
                let mut raised: Vec<(String, f64)> = Vec::new();
                if let Ok((_, rows)) = &bright {
                    for (det, res, shift, noise, offset) in rows {
                        // a tilt of 1 % or more that moves the population by more than half its own spread
                        if res.abs() >= 0.01 && shift.abs() > 0.5 * noise.max(1.0) {
                            off.push((det.clone(), *res, *shift));
                        } else if *offset >= 0.004 {
                            raised.push((det.clone(), *offset));
                        }
                    }
                }
                match &bright {
                    Ok((nb, _)) if off.is_empty() => text.push_str(&format!("The {nb} positive {d} events lie flat in every other detector after compensation (tilt under 1 %, or a drift within half their own spread). A bright end that only looks WIDER after compensation, reaching further below zero on the logicle axis, is spreading error, not a tilt: judge the middle of the population, not its edge.\n")),
                    Ok((nb, rows)) => {
                        let n = m.detectors.len();
                        let i = m.detectors.iter().position(|x| x == d).unwrap_or(0);
                        // the stain's true row is its current row plus the residual vector worked back through the
                        // matrix (compensated = raw x S^-1, so a row error delta shows as delta x S^-1): the value to try
                        // for d into det is s[d][det] + sum over k of residual[k] x S[k][det]. Adding the pair's own
                        // residual alone suggested "0.00 %, try 0.00 %" when the tilt came through another row (ALTRA-7)
                        let r: Vec<f64> = m.detectors.iter().map(|x| rows.iter().find(|row| &row.0 == x).map_or(0.0, |row| row.1)).collect();
                        text.push_str(&format!("The {nb} positive {d} events are NOT flat after compensation (their tilt from dim-positive to bright, as on the picture):\n"));
                        for (det, res, shift) in &off {
                            let jj = m.detectors.iter().position(|x| x == det).unwrap_or(0);
                            let now = 100.0 * m.spill[i * n + jj];
                            let worked = now + 100.0 * (0..n).filter(|&k| k != i).map(|k| r[k] * m.spill[k * n + jj]).sum::<f64>();
                            let advice = if now < 0.005 && worked < 0.005 {
                                format!("{d} into {det} is already 0.00 %, so a downward tilt cannot be spillover the matrix adds: look for an unmixing or autofluorescence error, or a control whose cells differ from the negatives")
                            } else if (worked - now).abs() < 0.01 {
                                format!("{d} into {det} is {now:.2} %, and changing it would not remove the tilt: it is carried through other rows of the matrix (the spillover of the detectors {d} spills into); correct those first")
                            } else {
                                format!("{d} into {det} is {now:.2} %, try about {:.2} %", worked.max(0.0))
                            };
                            text.push_str(&format!("  {det}: tilted {} by {:+.1} % (drifts {shift:+.0} across the population): {}; {advice}\n", if *res > 0.0 { "up" } else { "down" }, 100.0 * res, if *res > 0.0 { "under-compensated" } else { "over-compensated" }));
                        }
                    }
                    Err(e) => text.push_str(&format!("(The bright population could not be judged: {e}.)\n")),
                }
                if raised.len() >= 3 {
                    raised.sort_by(|a, b| b.1.total_cmp(&a.1));
                    text.push_str(&format!(
                        "Autofluorescent positives: the positive {d} events lie flat but sit above the negatives in {} detectors ({}; as % of {d}'s own rise). A level offset without a tilt is the stained cells' own autofluorescence (often activated or larger cells, or another cell type than the negatives), not spillover: do not change the matrix for it. Use negatives of the same cells (an unstained tube of them, or a negative gate matched to the positives) when computing.\n",
                        raised.len(),
                        raised.iter().take(6).map(|(det, o)| format!("{det} {:.1} %", 100.0 * o)).collect::<Vec<_>>().join(", ")
                    ));
                }
                if own.is_empty() && off.is_empty() {
                    text.push_str(&format!("No pair with {d} correlates beyond |r| = {threshold}: its spillover is removed.\n"));
                } else if own.is_empty() {
                    text.push_str(&format!("(No pair with {d} correlates beyond |r| = {threshold} over all events, but the stained population is small; trust the bright-event check and the picture.)\n"));
                } else {
                    text.push_str(&format!("Pairs with {d} beyond |r| = {threshold} over all events (r > 0: spill left, raise that spillover value; r < 0: too much removed, lower it){}:\n", if bright.is_ok() && off.is_empty() { " - the positive events are flat, so these come from dim or autofluorescent events, not from the matrix" } else { "" }));
                    own.iter().take(15).for_each(|f| text.push_str(&line(f)));
                }
                if !other.is_empty() {
                    text.push_str(&format!("{} pair(s) of unstained detectors also correlate (strongest {} vs {}, r = {:+.2}); in a single-stain control that comes from dead or autofluorescent events, not from the matrix.\n", other.len(), res.detectors[other[0].a], res.detectors[other[0].b], other[0].r));
                }
            }
            None if res.flagged.is_empty() => text.push_str(&format!("No pair of detectors correlates beyond |r| = {threshold} after compensation.\n")),
            None => {
                text.push_str(&format!("Pairs beyond |r| = {threshold} after compensation (strongest first). This is not a single-stain control, so co-expressed markers and autofluorescent events correlate too: judge each pair on the picture, and prefer checking on the single-stain controls.\n"));
                res.flagged.iter().take(15).for_each(|f| text.push_str(&line(f)));
            }
        }
        // the picture: the pair asked for, else the worst flag (with the stained detector on x), else the largest spillover
        let n = m.detectors.len();
        let pick = |k: &str| input.get(k).and_then(Json::as_str).map(|d| m.detectors.iter().find(|x| x.eq_ignore_ascii_case(d) || format!("{COMP_PREFIX}{x}").eq_ignore_ascii_case(d)).cloned().ok_or_else(|| format!("'{d}' is not in the matrix ({})", m.detectors.join(", "))));
        let (x, y) = match (pick("x_channel"), pick("y_channel")) {
            (Some(x), Some(y)) => (x?, y?),
            _ => match own.first() {
                Some(f) => {
                    let (a, b) = (res.detectors[f.a].clone(), res.detectors[f.b].clone());
                    if stained.as_ref() == Some(&b) { (b, a) } else { (a, b) }
                }
                None if stained.is_some() => {
                    // the stained detector against where it spills most
                    let i = m.detectors.iter().position(|d| Some(d) == stained.as_ref()).unwrap();
                    let j = (0..n).filter(|&j| j != i).max_by(|&a, &b| m.spill[i * n + a].abs().total_cmp(&m.spill[i * n + b].abs())).unwrap_or(i);
                    (m.detectors[i].clone(), m.detectors[j].clone())
                }
                None => {
                    let (mut best, mut at) = (-1.0, (0, 1.min(n - 1)));
                    for i in 0..n {
                        for j in 0..n {
                            if i != j && m.spill[i * n + j].abs() > best {
                                best = m.spill[i * n + j].abs();
                                at = (i, j);
                            }
                        }
                    }
                    (m.detectors[at.0].clone(), m.detectors[at.1].clone())
                }
            },
        };
        let png = if x != y { Some(self.before_after_png(si, s, &m, &x, &y)?) } else { None };
        if png.is_some() {
            let xi = m.detectors.iter().position(|d| *d == x).unwrap();
            let yi = m.detectors.iter().position(|d| *d == y).unwrap();
            text.push_str(&format!("Picture: {x} (x) against {y} (y), left uncompensated, right compensated. Spillover {x} into {y} = {:.2} %, {y} into {x} = {:.2} %. After good compensation the single-stained population lies flat (horizontal), not tilted up (under) or down (over).", 100.0 * m.spill[xi * n + yi], 100.0 * m.spill[yi * n + xi]));
        }
        // is the control itself a good reference? (CompensAID-style, see check_compensation_references)
        if let Some(d) = &stained {
            let refs = self.refcheck_summary(input, &[(si, d.clone())], Some(&m));
            if let Some(r) = refs.first() {
                text.push_str(&format!("\nReference check of this control: {r}. A flat picture cannot fix a bad reference: see check_compensation_references."));
            }
        }
        self.status = format!("AI agent checked the compensation of sample {si}.");
        Ok(ToolOutput { text, png, is_error: false, data: None })
    }

    /// Two plots side by side on the same logicle axes: raw and compensated.
    fn before_after_png(&self, si: usize, s: &LoadedSample, m: &CompInfo, x: &str, y: &str) -> R<Vec<u8>> {
        let (raw, comp) = preview(s, m, Mode::Standard, x, y, MAX_EVENTS)?;
        let range_of = |c: &str| s.channel_index(c).map_or(262_144.0, |i| s.ranges[i]);
        let (xs, ys) = (crate::session::default_scale(&format!("{COMP_PREFIX}{x}"), range_of(x)), crate::session::default_scale(&format!("{COMP_PREFIX}{y}"), range_of(y)));
        let (tx, ty) = (xs.build()?, ys.build()?);
        let disp = |p: &[(f64, f64)]| -> Vec<(f64, f64)> { p.iter().map(|&(a, b)| (tx.forward(a), ty.forward(b))).filter(|p| p.0.is_finite() && p.1.is_finite()).collect() };
        let (a, b) = (disp(&raw), disp(&comp));
        let both: Vec<&(f64, f64)> = a.iter().chain(b.iter()).collect();
        let xs_v: Vec<f64> = both.iter().map(|p| p.0).collect();
        let ys_v: Vec<f64> = both.iter().map(|p| p.1).collect();
        let pad = |lo: f64, hi: f64| {
            let d = (hi - lo).max(1e-6) * 0.04;
            (lo - d, hi + d)
        };
        let (x0, x1) = pad(sf_core::stats::percentile(&xs_v, 0.1), sf_core::stats::percentile(&xs_v, 99.9));
        let (y0, y1) = pad(sf_core::stats::percentile(&ys_v, 0.1), sf_core::stats::percentile(&ys_v, 99.9));
        let range = Range { x0, x1, y0, y1 };
        let panel = |pts: &[(f64, f64)], title: &str| {
            plot_figure(&PlotSpec {
                width: 360.0,
                height: 340.0,
                captions: vec![format!("Sample {si}: {}", s.name.trim_end_matches(".fcs")), title.to_string()],
                points: pts,
                layers: vec![],
                legend: false,
                style: PlotStyle::default(),
                range,
                kind: PlotKind::Pseudocolor,
                x_chan: self.session.channel_label(x),
                y_chan: self.session.channel_label(y),
                x_scale: xs.clone(),
                y_scale: ys.clone(),
                gates: vec![],
                fmo: vec![],
                footer: None,
                text_scale: 1.0,
            })
        };
        let mut fig = Figure::new(730.0, 340.0);
        fig.place(panel(&a, "uncompensated"), 0.0, 0.0);
        fig.place(panel(&b, &format!("compensated ({})", m.source)), 370.0, 0.0);
        let dpi = 120.0;
        crate::raster::to_png(&crate::raster::rasterize(&fig, dpi, false)?, dpi)
    }
}
