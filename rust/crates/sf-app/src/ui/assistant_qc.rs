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
        let u = sf_core::paramclass::upper_name(name);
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

/// The fluorescence channels the flowAI / flowCut / flowClean checks judge, as (name, arcsinh(x / 150) values, raw
/// values, top-of-range level of the stored channel); the Comp- copy when the sample is compensated; scatter, Time
/// and derived channels left out.
pub(crate) fn qc_fluor(s: &crate::sample::LoadedSample) -> Vec<(String, Vec<f64>, Vec<f64>, f64)> {
    let nc = s.channels.len();
    (0..s.n_base)
        .filter(|&c| {
            let u = sf_core::paramclass::upper_name(&s.channels[c]);
            !u.contains("TIME") && !u.starts_with("FSC") && !u.starts_with("SSC")
        })
        .map(|c| {
            let comp = format!("{}{}", crate::sample::COMP_PREFIX, s.channels[c]);
            let (nm, k) = s.channel_index(&comp).map_or((s.channels[c].clone(), c), |k| (comp, k));
            let raw: Vec<f64> = (0..s.n_events).map(|i| s.events[i * nc + k] as f64).collect();
            (nm, raw.iter().map(|x| (x / 150.0).asinh()).collect(), raw, s.saturation_level(c, 0.999))
        })
        .collect()
}

/// The cleaning methods `run_qc` offers besides the score, as (method, label).
pub(crate) const CLEAN_METHODS: [(&str, &str); 5] =
    [("peacoqc", "PeacoQC"), ("flowai", "flowAI"), ("flowcut", "flowCut"), ("flowclean", "flowClean"), ("streamflow", "StreamFLOW QC")];

/// StreamFLOW QC on one sample: fluorescence as the other methods see it (compensated when the sample is) and the
/// scatter channels, all through arcsinh(x/150), with the Time channel for the event rate.
pub(crate) fn streamflow_qc(s: &crate::sample::LoadedSample, kinetic: bool) -> R<sf_core::sfqc::QcResult> {
    let fl = qc_fluor(s);
    let nc = s.channels.len();
    let mut owned: Vec<(String, Vec<f64>, bool)> = fl.into_iter().map(|f| (f.0, f.1, false)).collect();
    for (c, name) in s.channels.iter().enumerate().take(s.n_base) {
        if super::assistant_beadqc::is_scatter_or_time(name) && !name.to_ascii_uppercase().contains("TIME") {
            owned.push((name.clone(), (0..s.n_events).map(|i| (s.events[i * nc + c] as f64 / 150.0).asinh()).collect(), true));
        }
    }
    let aurora = s.keywords.iter().any(|(k, v)| k.trim_start_matches('$').eq_ignore_ascii_case("CYT") && { let v = v.to_ascii_lowercase(); v.contains("aurora") || v.contains("northern lights") });
    let ch: Vec<sf_core::sfqc::Channel> = owned.iter().map(|o| sf_core::sfqc::Channel { name: &o.0, values: &o.1, scatter: o.2, laser: qc_laser(&o.0, aurora) }).collect();
    let t = qc_time(s);
    sf_core::sfqc::clean(t.as_deref(), &ch, &sf_core::sfqc::Options { kinetic, ..Default::default() }).map_err(|e| e.to_string())
}

/// The one laser line (nm) behind a channel, for StreamFLOW QC's laser-power check; None when it is not one known
/// laser. Scatter: FSC and SSC come from the 488 nm laser, except a Cytek Aurora's SSC (405 nm; its SSC-B is 488);
/// StreamFLOW QC pools fluorescence only (a scatter level moves for more reasons than laser power).
/// Fluorescence: the built-in dye table when the dye is excited by one laser only (PE, read on 488 or 561 nm by
/// instrument, is left out), else the detector naming of BD and Cytek (laser letter and emission: B530, V450, YG586,
/// R660, UV395; Aurora raw detectors V1..V16) and a few dye families named by their laser.
pub(crate) fn qc_laser(name: &str, aurora: bool) -> Option<u32> {
    let base = name.strip_prefix(crate::sample::COMP_PREFIX).or_else(|| name.strip_prefix("FJComp-")).unwrap_or(name);
    let u = sf_core::paramclass::upper_name(base);
    if u.starts_with("FSC") || u.starts_with("SSC-B") {
        return Some(488);
    }
    if u.starts_with("SSC") {
        return Some(if aurora { 405 } else { 488 });
    }
    if let Some(f) = crate::panel_check::match_builtin(base) {
        return (f.lasers.len() == 1).then(|| f.lasers[0]);
    }
    for (pre, nm) in [("SUPER BRIGHT", 405), ("CFLUOR V", 405), ("SPARK VIOLET", 405), ("NOVAFLUOR BLUE", 488), ("CFLUOR B", 488), ("SPARK BLUE", 488), ("NOVAFLUOR RED", 640), ("CFLUOR R", 640), ("SPARK NIR", 640), ("LIVE DEAD BLUE", 355), ("CFLUOR UV", 355), ("SPARK UV", 355)] {
        if u.starts_with(pre) {
            return Some(nm);
        }
    }
    // detector names: a laser letter, then digits (emission nm, or an Aurora detector number), then -A/-H
    let stem = u.split('-').next().unwrap_or("");
    let digits = |s: &str| !s.is_empty() && s.len() <= 3 && s.bytes().all(|b| b.is_ascii_digit());
    for (pre, nm) in [("UV", 355), ("YG", 561), ("V", 405), ("B", 488), ("R", 640)] {
        if let Some(rest) = stem.strip_prefix(pre) {
            if digits(rest) {
                return Some(nm);
            }
        }
    }
    None
}

/// What StreamFLOW QC found, in words: removed stretches with their cause, smaller ones only reported, drift,
/// slow change of the sample and the harm of the cleaning.
pub(crate) fn streamflow_detail(r: &sf_core::sfqc::QcResult) -> String {
    let pos = |b: usize| 100.0 * b as f64 / r.n_bins as f64;
    let gone = r.keep.iter().filter(|k| !**k).count();
    let mut out = format!("bins of {}, {} features; {:.2} % removed", r.events_per_bin, r.features, 100.0 * gone as f64 / r.keep.len().max(1) as f64);
    let st = |removed: bool| -> Vec<String> {
        r.stretches
            .iter()
            .filter(|x| x.removed == removed && !x.cause.contains(sf_core::sfqc::GRADUAL))
            .map(|x| format!("{:.0}-{:.0} % of the run ({}, {:+.2})", pos(x.first_bin), pos(x.end_bin), x.cause, x.change))
            .collect()
    };
    let (rm, small) = (st(true), st(false));
    if !rm.is_empty() {
        out.push_str(&format!("; removed: {}", rm.join(", ")));
    }
    if !small.is_empty() {
        out.push_str(&format!("; detected but too small to remove: {}", small.join(", ")));
    }
    let gradual: Vec<String> = r
        .stretches
        .iter()
        .filter(|x| x.cause.contains(sf_core::sfqc::GRADUAL))
        .map(|x| format!("{:.0}-{:.0} % of the run ({}, {:+.2})", pos(x.first_bin), pos(x.end_bin), x.cause, x.change))
        .collect();
    if !gradual.is_empty() {
        out.push_str(&format!("; differs from the rest but came gradually, without a jump, so kept: {}", gradual.join(", ")));
    }
    if !r.rate_checked {
        out.push_str("; event rate not judged (no Time channel, or Time does not increase)");
    }
    if !r.drift.is_empty() {
        let d: Vec<String> = r.drift.iter().map(|d| format!("{} {:+.2}", d.what, d.end - d.start)).collect();
        out.push_str(&format!("; drift kept (start to end): {}", d.join(", ")));
    }
    if !r.sample_change.is_empty() {
        let d: Vec<String> = r.sample_change.iter().map(|d| format!("{} {:.1} -> {:.1} %", d.what, 100.0 * d.start, 100.0 * d.end)).collect();
        out.push_str(&format!("; the sample changes slowly (settling?): {}", d.join(", ")));
    }
    out.push_str(&format!("; harm: population shares move at most {:.2} points", 100.0 * r.harm));
    out
}

/// One sample cleaned by `method` with its defaults (the same functions `run_qc` calls): the keep mask and a line
/// saying what each part removed. `paper` keeps each paper's own rules where StreamFLOW has a variant of them.
pub(crate) fn clean_sample(s: &crate::sample::LoadedSample, method: &str, paper: bool) -> R<(Vec<bool>, String)> {
    let pct = |k: &[bool]| 100.0 * k.iter().filter(|x| !**x).count() as f64 / k.len().max(1) as f64;
    match method {
        "streamflow" => streamflow_qc(s, false).map(|r| {
            let d = streamflow_detail(&r);
            (r.keep, d)
        }),
        "peacoqc" => {
            let chans = peacoqc_channels(s);
            let vals: Vec<Vec<f64>> = chans.iter().map(|c| c.1.clone()).collect();
            let r = sf_core::peacoqc::clean(&vals, &sf_core::peacoqc::Options::default())?;
            let splits: Vec<String> = r.it_splits.iter().take(4).map(|(c, g, l, rr)| format!("{} gain {:.2} into {}+{}", chans[*c].0, g, l, rr)).collect();
            let detail = format!(
                "bins of {}, {} of {} removed ({}{} by the MAD step){}",
                r.events_per_bin,
                r.bad_bins.iter().filter(|b| **b).count(),
                r.bad_bins.len(),
                r.it_flagged.map_or("isolation tree not run, ".to_string(), |n| format!("{n} by the isolation tree, ")),
                r.flagged_per_channel.iter().sum::<usize>(),
                if splits.is_empty() { String::new() } else { format!("; tree splits: {}", splits.join(", ")) }
            );
            Ok((r.keep, detail))
        }
        "flowai" => {
            let n = s.n_events;
            let mut keep = vec![true; n];
            let mut parts = Vec::new();
            let fl = qc_fluor(s);
            let has_step = s.keywords.keys().any(|k| k.trim().eq_ignore_ascii_case("$TIMESTEP"));
            match qc_time(s) {
                Some(t) if has_step => match if paper { sf_core::flowai::flow_rate(&t, 1.0, &Default::default()) } else { sf_core::flowai::flow_rate_steps(&t, 1.0, &Default::default()) } {
                    Ok(r) => {
                        parts.push(format!("flow rate {:.2} %", pct(&r.keep)));
                        keep.iter_mut().zip(&r.keep).for_each(|(k, o)| *k &= o);
                    }
                    Err(e) => parts.push(format!("flow rate not checked: {e}")),
                },
                Some(_) => parts.push("flow rate not checked: no $TIMESTEP".into()),
                None => parts.push("flow rate not checked: no Time channel".into()),
            }
            if paper {
                let v: Vec<Vec<f64>> = fl.iter().map(|f| f.1.clone()).collect();
                match sf_core::flowai::signal(&v, &Default::default()) {
                    Ok(r) => {
                        parts.push(format!("signal {:.2} %", pct(&r.keep)));
                        keep.iter_mut().zip(&r.keep).for_each(|(k, o)| *k &= o);
                    }
                    Err(e) => parts.push(format!("signal not checked: {e}")),
                }
            } else {
                match signal_variant(s, &fl, &keep) {
                    Ok((sig, _, _)) => {
                        parts.push(format!("signal {:.2} %", pct(&sig)));
                        keep.iter_mut().zip(&sig).for_each(|(k, o)| *k &= o);
                    }
                    Err(e) => parts.push(format!("signal not checked: {e}")),
                }
            }
            let rc: Vec<sf_core::flowai::RangeChannel> = fl.iter().map(|f| sf_core::flowai::RangeChannel { values: &f.2, scatter: false, upper: Some(f.3) }).collect();
            let r = sf_core::flowai::dynamic_range(&rc)?;
            parts.push(format!("dynamic range {:.2} %", pct(&r.keep)));
            keep.iter_mut().zip(&r.keep).for_each(|(k, o)| *k &= o);
            Ok((keep, parts.join(", ")))
        }
        "flowcut" => {
            let fl: Vec<Vec<f64>> = qc_fluor(s).into_iter().map(|f| f.1).collect();
            let t = qc_time(s).ok_or("no Time channel")?;
            let c = sf_core::flowcut::clean(&fl, &t, &sf_core::flowcut::Options { robust: !paper, ..Default::default() })?;
            let detail = if c.time_not_uniform {
                "not cleaned: acquisition times are not spread evenly".to_string()
            } else if c.cleaned {
                format!("failed a test; {} of {} segments removed{}", c.removed_segments, c.segments, if c.flagged { ", still flagged after" } else { ", passes after" })
            } else {
                format!("passed the tests; {} extreme segment(s) removed", c.removed_segments)
            };
            Ok((c.keep, detail))
        }
        "flowclean" => {
            let fl: Vec<Vec<f64>> = qc_fluor(s).into_iter().map(|f| f.1).collect();
            let c = sf_core::flowclean::clean(&fl, &sf_core::flowclean::Options { median_reference: !paper, ..Default::default() })?;
            Ok((c.keep, format!("{} phenotypes, {} changepoint(s), {} of 100 bins removed", c.phenotypes, c.changepoints.len(), c.bad_bins.iter().filter(|b| **b).count())))
        }
        m => Err(format!("method '{m}' is not a cleaning method")),
    }
}

/// The StreamFLOW variant of flowAI's signal check (`sf_core::flowai::signal_steps`), judged only on the events
/// `keep` still holds (those the flow-rate check kept: a burst of debris would otherwise move the typical level it is
/// judged against), over the fluorescence channels and FSC/SSC (all through arcsinh(x/150)). Returns a mask over all
/// events (true: kept or not judged), the result over the judged events, and the channels' names in its order.
pub(crate) fn signal_variant(s: &crate::sample::LoadedSample, fl: &[(String, Vec<f64>, Vec<f64>, f64)], keep: &[bool]) -> R<(Vec<bool>, sf_core::flowai::SignalResult, Vec<String>)> {
    let n = s.n_events;
    let idx: Vec<usize> = (0..n).filter(|&i| keep[i]).collect();
    let mut v: Vec<Vec<f64>> = fl.iter().map(|f| idx.iter().map(|&i| f.1[i]).collect()).collect();
    let mut names: Vec<String> = fl.iter().map(|f| f.0.clone()).collect();
    let nc = s.channels.len();
    for (c, name) in s.channels.iter().enumerate().take(s.n_base) {
        if super::assistant_beadqc::is_scatter_or_time(name) && !name.to_ascii_uppercase().contains("TIME") {
            v.push(idx.iter().map(|&i| (s.events[i * nc + c] as f64 / 150.0).asinh()).collect());
            names.push(name.clone());
        }
    }
    let r = sf_core::flowai::signal_steps(&v, &Default::default())?;
    let mut out = vec![true; n];
    for (j, &i) in idx.iter().enumerate() {
        out[i] = r.keep[j];
    }
    Ok((out, r, names))
}

/// What a cleaning did over the run, for the QC screen's charts: the run cut into `bins` equal stretches of Time
/// (of acquisition order when there is no Time channel), with per stretch its events per second (per stretch without
/// Time in seconds), the share of its events removed, and each fluorescence channel's median (arcsinh(x / 150)).
#[derive(Debug, Clone)]
pub(crate) struct QcTrace {
    /// The stretches' centres, in seconds (or in events when `seconds` is false).
    pub x: Vec<f64>,
    pub seconds: bool,
    pub rate: Vec<f64>,
    pub removed: Vec<f64>,
    /// The share removed evenly across the run (the median stretch's), such as events out of a channel's range: the
    /// charts shade only what a stretch loses beyond it.
    pub evenly: f64,
    pub channels: Vec<(String, Vec<f64>)>,
}

pub(crate) fn qc_trace(s: &crate::sample::LoadedSample, keep: &[bool], bins: usize) -> QcTrace {
    let n = s.n_events;
    let bins = bins.clamp(2, n.max(2));
    let (pos, timed) = qc_positions(s);
    let seconds = timed && s.keywords.keys().any(|k| k.trim().eq_ignore_ascii_case("$TIMESTEP"));
    let (lo, hi) = if timed { (pos[0], pos[n - 1]) } else { (0.0, n as f64) };
    let width = (hi - lo) / bins as f64;
    let bin_of = |x: f64| (((x - lo) / width) as usize).min(bins - 1);
    let mut count = vec![0usize; bins];
    let mut gone = vec![0usize; bins];
    let mut members: Vec<Vec<usize>> = vec![Vec::new(); bins];
    for (i, &x) in pos.iter().enumerate() {
        let b = bin_of(x);
        count[b] += 1;
        if !keep.get(i).copied().unwrap_or(true) {
            gone[b] += 1;
        }
        members[b].push(i);
    }
    let x = (0..bins).map(|b| lo + (b as f64 + 0.5) * width).collect();
    let rate = count.iter().map(|&c| if seconds { c as f64 / width } else { c as f64 }).collect();
    let removed: Vec<f64> = count.iter().zip(&gone).map(|(&c, &g)| if c == 0 { 0.0 } else { g as f64 / c as f64 }).collect();
    let evenly = sf_core::stats::median(&removed);
    let channels = qc_fluor(s)
        .into_iter()
        .map(|(name, v, _, _)| {
            let med = members.iter().map(|m| if m.is_empty() { f64::NAN } else { sf_core::stats::median(&m.iter().map(|&i| v[i]).collect::<Vec<_>>()) }).collect();
            (name, med)
        })
        .collect();
    QcTrace { x, seconds, rate, removed, evenly, channels }
}

/// Each event's place in the run: its Time where the file has a usable one (true), else its number.
pub(crate) fn qc_positions(s: &crate::sample::LoadedSample) -> (Vec<f64>, bool) {
    match qc_time(s).filter(|t| t.windows(2).all(|w| w[1] >= w[0]) && t.last() > t.first()) {
        Some(t) => (t, true),
        None => ((0..s.n_events).map(|i| i as f64).collect(), false),
    }
}

/// The Time channel's values in acquisition order, if the sample has one.
pub(crate) fn qc_time(s: &crate::sample::LoadedSample) -> Option<Vec<f64>> {
    let nc = s.channels.len();
    let c = (0..s.n_base).find(|&c| s.channels[c].trim().eq_ignore_ascii_case("time"))?;
    Some((0..s.n_events).map(|i| s.events[i * nc + c] as f64).collect())
}

impl App {
    pub(super) fn run_qc_tool(&mut self, name: &str, input: &Json) -> Option<ToolOutput> {
        let r = match name {
            "run_qc" => self.q_run(input).map(|mut t| {
                if input.get("create_gate").and_then(Json::as_bool) == Some(true) {
                    if let Some(w) = self.qc_mixed(&(0..self.session.samples().len()).collect::<Vec<_>>()) {
                        t.push_str(&format!("\nWarning: not every file is cleaned alike: {w} Use one method for all samples you compare."));
                    }
                }
                t
            }),
            "qc_report" => return Some(self.q_report(input).unwrap_or_else(ToolOutput::err)),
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
        let paper = match input.get("rules").and_then(Json::as_str).unwrap_or("streamflow") {
            "streamflow" => false,
            "paper" => true,
            r => return Err(format!("rules '{r}': use 'streamflow' (default) or 'paper'")),
        };
        match input.get("method").and_then(Json::as_str).unwrap_or("score") {
            "score" => {}
            "streamflow" => {
                let kinetic = input.get("kinetic").and_then(Json::as_bool).unwrap_or(false);
                let o = sf_core::sfqc::Options::default();
                let head = format!(
                    "Acquisition QC, StreamFLOW QC (StreamFLOW's own method, not a published one): bins of equal event count; per bin the event rate, each channel's level and, per population (k-means, re-centred in every bin), its share and its level on every channel; each against a baseline that follows slow drift (running median over {:.0} % of the run). Stretches that differ are found exactly (optimal partitioning; evidence summed so that one feature moving is enough) and removed only when the change matters: rate {:.0} %, a level {:.2} arcsinh units, a share {:.0} % and {:.0} point. A lasting change is removed only when it came with a sudden jump, which DeCAFS (Romano et al. 2022) must find too; otherwise it is kept and reported as gradual. Slow drift and a slowly changing sample are reported, not removed{}.\n",
                    100.0 * o.baseline_span,
                    100.0 * (o.rate_effect.exp() - 1.0),
                    o.level_effect,
                    100.0 * (o.share_effect.exp() - 1.0),
                    100.0 * o.share_min_abs,
                    if kinetic { "; kinetic: fluorescence is expected to change, so only the rate and scatter remove events" } else { "" }
                );
                return self.q_masked(head, &samples, gate, (&name, if kinetic { "StreamFLOW QC, kinetic" } else { "StreamFLOW QC" }), |s| {
                    let r = streamflow_qc(s, kinetic)?;
                    let d = streamflow_detail(&r);
                    Ok((r.keep, d))
                });
            }
            "peacoqc" => return self.q_peacoqc(input, &samples, gate, &name),
            "flowai" => return self.q_flowai(input, &samples, gate, &name, paper),
            "flowcut" => {
                let o = sf_core::flowcut::Options { robust: !paper, ..Default::default() };
                let head = format!(
                    "Acquisition QC, flowCut method (Meskas et al. 2023), written from the paper{}: events in segments of {} in acquisition order; the file is cleaned only when a test fails (segment means' spread over the channel's 2-98 % range: largest > {}, mean > {}; largest jump between neighbouring segments > {}); then low-density stretches of Time, segments past the first valley of the summed |z| of eight measures per channel (removing at most {:.0} %), and any segment more than {} SDs out. Fluorescence through arcsinh(x/150), compensated when the sample is. It finds short sharp disturbances and shifts of 0.5 arcsinh units or more; use flowai for small shifts, clogs and scatter.\n",
                    if paper { ", the paper's rules" } else { ", StreamFLOW rules (each measure's z from the median and MAD of the segments, not their mean and SD, so a long fault cannot hide by widening the spread; rules 'paper' for the original)" },
                    o.segment, o.max_of_means, o.mean_of_means, o.max_contin, 100.0 * o.max_perc_cut, o.remove_multi_sd
                );
                return self.q_masked(head, &samples, gate, (&name, if paper { "flowCut, paper's rules" } else { "flowCut" }), |s| {
                    let fl: Vec<Vec<f64>> = qc_fluor(s).into_iter().map(|f| f.1).collect();
                    let t = qc_time(s).ok_or("no Time channel")?;
                    let c = sf_core::flowcut::clean(&fl, &t, &o)?;
                    let tests = |t: &sf_core::flowcut::Tests| format!("{:.3}/{:.3}/{:.3}", t.max_of_means, t.mean_of_means, t.max_contin);
                    let detail = if c.time_not_uniform {
                        "not cleaned: acquisition times are not spread evenly (uniform-time check)".to_string()
                    } else if !c.cleaned {
                        format!("passed the tests (largest/mean/jump {}), {} extreme segment(s) removed", tests(&c.before), c.removed_segments)
                    } else {
                        format!(
                            "failed a test (largest/mean/jump {}): {} of {} segments and {} low-density events removed; after: {}{}",
                            tests(&c.before),
                            c.removed_segments,
                            c.segments,
                            c.removed_low_density,
                            tests(&c.after),
                            if c.flagged { " - still FLAGGED" } else { ", passes" }
                        )
                    };
                    Ok((c.keep, detail))
                });
            }
            "flowclean" => {
                let o = sf_core::flowclean::Options { median_reference: !paper, ..Default::default() };
                let head = format!(
                    "Acquisition QC, flowClean method (Fletez-Brant et al. 2016), written from the paper: {} bins of equal event count in acquisition order; each marker split at its median, phenotypes with more than {} events tracked (at least {}); per bin the centred log-ratio of their shares, summarised by the paper's positive-part norm; changepoints by PELT (MBIC); bins whose segment is more than {} times {} removed. It follows changes in the mix of cells; a slow drift of 0.2 arcsinh units or more can read as one.\n",
                    o.bins, o.n_cell_cutoff, o.min_phenotypes, o.fc_max,
                    if paper { "the longest segment's level (the paper's rule)" } else { "the run's typical level, the median bin (StreamFLOW rule: the longest segment can sit at one end of a drifting run; rules 'paper' for the original)" }
                );
                return self.q_masked(head, &samples, gate, (&name, if paper { "flowClean, paper's rules" } else { "flowClean" }), |s| {
                    let fl: Vec<Vec<f64>> = qc_fluor(s).into_iter().map(|f| f.1).collect();
                    let c = sf_core::flowclean::clean(&fl, &o)?;
                    let bad = c.bad_bins.iter().filter(|b| **b).count();
                    Ok((c.keep, format!("{} phenotypes, {} changepoint(s), {bad} of {} bins removed", c.phenotypes, c.changepoints.len(), o.bins)))
                });
            }
            m => return Err(format!("method '{m}': use 'score' (default), 'streamflow', 'peacoqc', 'flowai', 'flowcut' or 'flowclean'")),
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
                match self.put_qc_pass(si, &q.keep, &name, "Score") {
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
    /// below it): `run_qc` with create_gate, and the QC screen's Make 'QC pass'. The population says which
    /// `rule` made it.
    pub(crate) fn put_qc_pass(&mut self, si: usize, keep: &[bool], name: &str, rule: &str) -> R<()> {
        let rows: Vec<u32> = keep.iter().enumerate().filter(|&(_, &k)| k).map(|(i, _)| i as u32).collect();
        let n = self.session.set_index_population(si, GateTree::ROOT, name, rows)?;
        self.session.set_node_made(si, n, Some(format!("{}{rule}", super::qc_rule::MADE)));
        Ok(())
    }

    /// PeacoQC-style signal-stability cleaning (`sf_core::peacoqc`), per sample.
    fn q_peacoqc(&mut self, input: &Json, samples: &[usize], gate: bool, name: &str) -> R<String> {
        let own = ["mad", "consecutive_bins", "events_per_bin", "isolation_tree", "it_limit"].iter().any(|k| input.get(k).is_some());
        let rule = if own { "PeacoQC, other settings" } else { "PeacoQC" };
        let num = |k: &str| input.get(k).and_then(Json::as_f64);
        let opt = sf_core::peacoqc::Options {
            mad: num("mad").filter(|m| (2.0..=20.0).contains(m)).unwrap_or(6.0),
            consecutive_bins: num("consecutive_bins").filter(|c| (1.0..=50.0).contains(c)).map_or(5, |c| c as usize),
            events_per_bin: num("events_per_bin").filter(|e| *e >= 50.0).map(|e| e as usize),
            isolation_tree: input.get("isolation_tree").and_then(Json::as_bool).unwrap_or(true),
            it_limit: num("it_limit").filter(|l| (0.1..=0.95).contains(l)).unwrap_or(0.6),
            ..Default::default()
        };
        let mut out = format!(
            "Signal-stability cleaning, PeacoQC method (Emmaneel et al. 2022), written from the paper: events in acquisition order cut into half-overlapping bins; per channel each bin's density peaks traced over the run (a peak used only when found in at least {:.0} % of the bins); {}then bins more than {} MADs from a peak's median removed, and good stretches of fewer than {} bins between them. Scatter as recorded, fluorescence arcsinh(x/150).\n",
            100.0 * opt.min_peak_bins,
            if opt.isolation_tree {
                format!("an isolation tree (splits that cut a peak trajectory's spread by at least {:.0} %, run when there are at least {} bins) keeps its largest group of bins, ", 100.0 * opt.it_limit, opt.it_min_bins)
            } else {
                "isolation tree off; ".into()
            },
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
                "  {label}: {:.2} % removed ({} of {} events; bins of {}, {} of {} removed{}{}){}",
                r.removed_pct(),
                r.keep.len() - kept,
                r.keep.len(),
                r.events_per_bin,
                r.bad_bins.iter().filter(|&&b| b).count(),
                r.bad_bins.len(),
                match r.it_flagged {
                    Some(n) => format!(", {n} by the isolation tree"),
                    None if opt.isolation_tree => format!(", isolation tree not run: fewer than {} bins", opt.it_min_bins),
                    None => String::new(),
                },
                if r.consecutive_removed > 0 { format!(", {} between flagged ones", r.consecutive_removed) } else { String::new() },
                if worst.is_empty() { String::new() } else { format!("; MAD step, unstable: {}", worst.iter().take(5).map(|(f, c)| format!("{c} ({f} bins)")).collect::<Vec<_>>().join(", ")) }
            );
            if r.removed_pct() > 20.0 {
                line.push_str(" - more than 20 % removed: look at the Time plots before trusting this acquisition");
            }
            if gate {
                match self.put_qc_pass(si, &r.keep, name, rule) {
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

    /// Runs `f` on every sample, reports its line and, with `gate`, puts the kept events in the QC pass population.
    /// The before/after picture of one cleaning: all events, kept, removed (on two channels and over the run) and each
    /// fluorescence channel's histogram before and after, saved as a file, with the channels whose median moved.
    /// Nothing in the workspace changes.
    fn q_report(&mut self, input: &Json) -> R<ToolOutput> {
        let si = self.sample_arg(input)?;
        let method = input.get("method").and_then(Json::as_str).unwrap_or("streamflow");
        let label = CLEAN_METHODS.iter().find(|m| m.0 == method).map(|m| m.1).ok_or_else(|| format!("method '{method}': use one of {}", CLEAN_METHODS.iter().map(|m| m.0).collect::<Vec<_>>().join(", ")))?;
        let paper = match input.get("rules").and_then(Json::as_str).unwrap_or("streamflow") {
            "streamflow" => false,
            "paper" => true,
            r => return Err(format!("rules '{r}': use 'streamflow' (default) or 'paper'")),
        };
        let path = std::path::PathBuf::from(input.get("path").and_then(Json::as_str).ok_or("'path' is required (.png, .svg or .pdf)")?);
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        if !matches!(ext.as_str(), "png" | "svg" | "pdf") {
            return Err(format!("the file must end in .png, .svg or .pdf, not '.{ext}'"));
        }
        let x = input.get("x_channel").and_then(Json::as_str);
        let y = input.get("y_channel").and_then(Json::as_str);
        let axes = match (x, y) {
            (Some(x), Some(y)) => Some((x, y)),
            (None, None) => None,
            _ => return Err("give both x_channel and y_channel, or neither (FSC-A x SSC-A)".into()),
        };
        let s = self.session.sample(si);
        let (keep, detail) = clean_sample(s, method, paper)?;
        let title = format!("{}: {label}", s.name.trim_end_matches(".fcs"));
        let ba = crate::qc_compare::before_after(s, &keep, axes, &title, 16)?;
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("qc").to_string();
        let dpi = 150.0;
        let bytes = match ext.as_str() {
            "pdf" => crate::figure::to_pdf(std::slice::from_ref(&ba.figure), &stem),
            "svg" => crate::figure::to_svg(&ba.figure).into_bytes(),
            _ => crate::raster::to_png(&crate::raster::rasterize(&ba.figure, dpi, false)?, dpi)?,
        };
        std::fs::write(&path, &bytes).map_err(|e| format!("{}: {e}", path.display()))?;
        let n = ba.kept + ba.removed;
        let mut t = format!(
            "Saved {} (sample {si} {}, {label}: {:.2} % removed, {} of {} events; plots on {} x {}). {detail}\nNothing in the workspace changed; run_qc with create_gate makes the QC pass population.",
            path.display(),
            s.name,
            100.0 * ba.removed as f64 / n.max(1) as f64,
            crate::qc_compare::fmt(ba.removed),
            crate::qc_compare::fmt(n),
            ba.axes.0,
            ba.axes.1
        );
        let lines = crate::qc_compare::change_lines(&ba.changes, 12);
        if !lines.is_empty() {
            t.push_str("\nMedian of each fluorescence channel, before -> after (shift in SDs of the run):\n");
            t.push_str(&lines.join("\n"));
        }
        let png = if ext == "png" && bytes.len() <= super::assistant_export::MAX_PREVIEW_PNG { Some(bytes) } else { None };
        Ok(ToolOutput { text: t, png, is_error: false, data: None })
    }

    fn q_masked(&mut self, mut out: String, samples: &[usize], gate: bool, (name, rule): (&str, &str), f: impl Fn(&crate::sample::LoadedSample) -> R<(Vec<bool>, String)>) -> R<String> {
        let mut made = 0;
        for &si in samples {
            let s = self.session.sample(si);
            let label = format!("sample {si} ({})", s.name);
            let (keep, detail) = match f(s) {
                Ok(r) => r,
                Err(e) => {
                    out.push_str(&format!("  {label}: not run: {e}\n"));
                    continue;
                }
            };
            let n = keep.len();
            let kept = keep.iter().filter(|&&k| k).count();
            let mut line = format!("  {label}: {:.2} % removed ({} of {n} events): {detail}", 100.0 * (n - kept) as f64 / n.max(1) as f64, n - kept);
            if n > 0 && (n - kept) as f64 > 0.2 * n as f64 {
                line.push_str(" - more than 20 % removed: look at the Time plots before trusting this acquisition");
            }
            if gate {
                match self.put_qc_pass(si, &keep, name, rule) {
                    Ok(_) => {
                        made += 1;
                        line.push_str(&format!(" -> '{name}' holds {kept} events"));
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
            out.push_str("Nothing was changed: call again with create_gate true to put the kept events in a population under All Events.\n");
        }
        Ok(out.trim_end().to_string())
    }

    /// flowAI-style acquisition QC (`sf_core::flowai`): flow rate, signal acquisition, dynamic range, per sample.
    fn q_flowai(&mut self, input: &Json, samples: &[usize], gate: bool, name: &str, paper: bool) -> R<String> {
        let own = ["checks", "alpha", "penalty"].iter().any(|k| input.get(k).is_some());
        let rule = if paper { "flowAI, paper's rules" } else if own { "flowAI, other settings" } else { "flowAI" };
        let num = |k: &str| input.get(k).and_then(Json::as_f64);
        let checks: Vec<String> = match input.get("checks").and_then(Json::as_arr) {
            Some(a) => a.iter().filter_map(Json::as_str).map(str::to_string).collect(),
            None => vec!["rate".into(), "signal".into(), "range".into()],
        };
        if let Some(c) = checks.iter().find(|c| !["rate", "signal", "range"].contains(&c.as_str())) {
            return Err(format!("check '{c}': use rate, signal and/or range"));
        }
        let rate_opt = sf_core::flowai::RateOptions { alpha: num("alpha").filter(|a| *a > 0.0 && *a < 0.5).unwrap_or(0.01), ..Default::default() };
        let sig_opt = sf_core::flowai::SignalOptions { penalty: num("penalty").filter(|p| *p > 0.0).unwrap_or(300.0), ..Default::default() };
        let step = sf_core::flowai::StepOptions::default();
        let mut out = if paper {
            format!(
                "Acquisition QC, flowAI method (Monaco et al. 2016), written from the paper, the paper's rules; checks: {}. Flow rate: events per {} s, trend and cycle by the Christiano-Fitzgerald filter, the penalised rate tested by the generalized ESD test (alpha {}). Signal: bin medians of each fluorescence channel (arcsinh(x/150), compensated when the sample is), binary segmentation for changes in mean and variance (penalty {}, at most {} changepoints per channel), the longest stretch with no changepoint in any channel kept. Dynamic range: fluorescence at the top of its range or below the Iglewicz-Hoaglin cut of its negative values. Scatter is not judged (flowAI's default).\n",
                checks.join(", "),
                rate_opt.second_fraction,
                rate_opt.alpha,
                sig_opt.penalty,
                sig_opt.max_cpts
            )
        } else {
            format!(
                "Acquisition QC, flowAI method (Monaco et al. 2016) with StreamFLOW rules (rules 'paper' for the original); checks: {}. Flow rate: events per {} s; where the rate steps (PELT, MBIC, on 2 sqrt(count + 3/8)), and stretches whose rate is {:.0} % or more off the run's typical rate removed (the paper's outlier test also flags the normal wander of the rate). Signal, on the events the flow-rate check kept: 5 % trimmed mean per bin of each fluorescence channel and of FSC/SSC (arcsinh(x/150)), PELT (MBIC), and only the stretches {} arcsinh units or more off the channel's typical level removed (the paper keeps the single longest stable stretch and so drops the good run on the far side of a fault). Dynamic range: fluorescence at the top of its range or below the Iglewicz-Hoaglin cut of its negative values. penalty and alpha apply to the paper's rules only.\n",
                checks.join(", "),
                step.second_fraction,
                100.0 * step.rate_change,
                step.signal_change
            )
        };
        let mut made = 0;
        for &si in samples {
            let s = self.session.sample(si);
            let label = format!("sample {si} ({})", s.name);
            let n = s.n_events;
            let nc = s.channels.len();
            let col = |c: usize| -> Vec<f64> { (0..n).map(|i| s.events[i * nc + c] as f64).collect() };
            let mut keep = vec![true; n];
            let mut parts = Vec::new();
            if checks.iter().any(|c| c == "rate") {
                let tc = (0..s.n_base).find(|&c| s.channels[c].trim().eq_ignore_ascii_case("time"));
                let has_step = s.keywords.keys().any(|k| k.trim().eq_ignore_ascii_case("$TIMESTEP"));
                match (tc, has_step) {
                    (None, _) => parts.push("flow rate not checked: no Time channel".to_string()),
                    (_, false) => parts.push("flow rate not checked: no $TIMESTEP, so the time unit is unknown".to_string()),
                    (Some(c), true) => match if paper { sf_core::flowai::flow_rate(&col(c), 1.0, &rate_opt) } else { sf_core::flowai::flow_rate_steps(&col(c), 1.0, &step) } {
                        Ok(r) => {
                            let gone = r.keep.iter().filter(|k| !**k).count();
                            for (k, ok) in keep.iter_mut().zip(&r.keep) {
                                *k &= ok;
                            }
                            parts.push(format!("flow rate {:.2} % ({} of {} time bins)", 100.0 * gone as f64 / n.max(1) as f64, r.flagged_bins.iter().filter(|b| **b).count(), r.rate.len()));
                        }
                        Err(e) => parts.push(format!("flow rate not checked: {e}")),
                    },
                }
            }
            let fl = qc_fluor(s);
            if checks.iter().any(|c| c == "signal") && !paper {
                match signal_variant(s, &fl, &keep) {
                    Ok((sig, r, names)) => {
                        let gone = sig.iter().filter(|k| !**k).count();
                        keep.iter_mut().zip(&sig).for_each(|(k, o)| *k &= o);
                        let bad_bins = r.keep.chunks(r.bin_events.max(1)).filter(|c| c.iter().any(|k| !*k)).count();
                        let moved: Vec<String> = r.changepoints.iter().zip(&names).filter(|(c, _)| !c.is_empty()).map(|(c, f)| format!("{f} ({})", c.len())).collect();
                        parts.push(format!(
                            "signal {:.2} % (bins of {}, {bad_bins} of {} bins removed{})",
                            100.0 * gone as f64 / n.max(1) as f64,
                            r.bin_events,
                            r.n_bins,
                            if moved.is_empty() { String::new() } else { format!("; changepoints in {}", moved.join(", ")) }
                        ));
                    }
                    Err(e) => parts.push(format!("signal not checked: {e}")),
                }
            }
            if checks.iter().any(|c| c == "signal") && paper {
                let v: Vec<Vec<f64>> = fl.iter().map(|f| f.1.clone()).collect();
                match sf_core::flowai::signal(&v, &sig_opt) {
                    Ok(r) => {
                        let gone = r.keep.iter().filter(|k| !**k).count();
                        for (k, ok) in keep.iter_mut().zip(&r.keep) {
                            *k &= ok;
                        }
                        let moved: Vec<String> = r.changepoints.iter().zip(&fl).filter(|(c, _)| !c.is_empty()).map(|(c, f)| format!("{} ({})", f.0, c.len())).collect();
                        parts.push(format!(
                            "signal {:.2} % (bins of {}, events {}..{} kept{})",
                            100.0 * gone as f64 / n.max(1) as f64,
                            r.bin_events,
                            r.kept_bins.0 * r.bin_events,
                            if r.kept_bins.1 >= r.n_bins { n } else { r.kept_bins.1 * r.bin_events },
                            if moved.is_empty() { String::new() } else { format!("; changepoints in {}", moved.join(", ")) }
                        ));
                    }
                    Err(e) => parts.push(format!("signal not checked: {e}")),
                }
            }
            if checks.iter().any(|c| c == "range") {
                let rc: Vec<sf_core::flowai::RangeChannel> = fl.iter().map(|f| sf_core::flowai::RangeChannel { values: &f.2, scatter: false, upper: Some(f.3) }).collect();
                match sf_core::flowai::dynamic_range(&rc) {
                    Ok(r) => {
                        let gone = r.keep.iter().filter(|k| !**k).count();
                        for (k, ok) in keep.iter_mut().zip(&r.keep) {
                            *k &= ok;
                        }
                        let (up, low) = r.removed.iter().fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1));
                        parts.push(format!("dynamic range {:.2} % ({up} at the top, {low} negative outliers, counted per channel)", 100.0 * gone as f64 / n.max(1) as f64));
                    }
                    Err(e) => parts.push(format!("dynamic range not checked: {e}")),
                }
            }
            let kept = keep.iter().filter(|&&k| k).count();
            let mut line = format!("  {label}: {:.2} % removed ({} of {} events): {}", 100.0 * (n - kept) as f64 / n.max(1) as f64, n - kept, n, parts.join("; "));
            if n > 0 && (n - kept) as f64 > 0.2 * n as f64 {
                line.push_str(" - more than 20 % removed: look at the Time plots before trusting this acquisition");
            }
            if gate {
                match self.put_qc_pass(si, &keep, name, rule) {
                    Ok(_) => {
                        made += 1;
                        line.push_str(&format!(" -> '{name}' holds {kept} events"));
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
            out.push_str("Nothing was changed: call again with create_gate true to put the kept events in a population under All Events.\n");
        }
        Ok(out.trim_end().to_string())
    }
}

#[cfg(test)]
mod laser_tests {
    use super::qc_laser;

    #[test]
    fn channels_are_mapped_to_the_one_laser_that_excites_them() {
        // dyes of one laser, from the built-in table, compensated copies included
        assert_eq!(qc_laser("FITC-A", false), Some(488));
        assert_eq!(qc_laser("Comp-BV421-A", false), Some(405));
        assert_eq!(qc_laser("APC-Cy7-A", false), Some(640));
        assert_eq!(qc_laser("BUV395-A", true), Some(355));
        // dye families and detector names (BD / Cytek: laser letter, then emission or detector number)
        assert_eq!(qc_laser("Super Bright 600-A", true), Some(405));
        assert_eq!(qc_laser("NovaFluor Blue 610-70S-A", true), Some(488));
        assert_eq!(qc_laser("LIVE DEAD Blue-A", true), Some(355));
        assert_eq!(qc_laser("B530-A", false), Some(488));
        assert_eq!(qc_laser("YG586-A", false), Some(561));
        assert_eq!(qc_laser("V7-A", true), Some(405));
        // two lasers (PE on 488 or 561 by instrument; Qdots on 355 and 405) or unknown: not pooled
        assert_eq!(qc_laser("PE-A", false), None);
        assert_eq!(qc_laser("Qdot 655-A", false), None);
        assert_eq!(qc_laser("BYG575-A", true), None);
        assert_eq!(qc_laser("AF-A", true), None);
        // scatter: 488, an Aurora's SSC 405
        assert_eq!(qc_laser("FSC-A", false), Some(488));
        assert_eq!(qc_laser("SSC-A", true), Some(405));
        assert_eq!(qc_laser("SSC-B-A", true), Some(488));
    }
}
