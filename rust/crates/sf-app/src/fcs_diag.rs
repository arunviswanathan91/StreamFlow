//! FCS diagnostics (the old app's QC dot and diagnostics window): a pass / warn / fail verdict per sample, and what
//! the file says about itself (acquisition keywords, the parameter table, every keyword).
//!
//! The verdict looks at what can go wrong without any gating:
//! * the event count far below the other samples' median (the old app's rule: within 20 % passes, within 50 %
//!   warns, beyond fails). Far ABOVE the median only warns: a stained tube recorded longer is not a defect, while
//!   too few events point to a clog or a stopped acquisition. (The old rule failed both; on real data it put a red
//!   dot on a multi-stain tube for having 2.6 times the events of its controls.)
//! * very few events;
//! * saturation: events piled at a channel's top value (the detector or the digitiser ran out of range). A few
//!   percent at the FSC maximum is common (large cells, aggregates), so this warns from 5 % and fails from 20 %.

use crate::sample::LoadedSample;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Status {
    Pass,
    Warn,
    Fail,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Status::Pass => "PASS",
            Status::Warn => "WARN",
            Status::Fail => "FAIL",
        }
    }
    pub fn colour(self) -> [u8; 3] {
        match self {
            Status::Pass => [0x4C, 0xAF, 0x50],
            Status::Warn => [0xFF, 0xC1, 0x07],
            Status::Fail => [0xF4, 0x43, 0x36],
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Verdict {
    pub status: Status,
    /// One line per finding, worst first; empty when everything passed.
    pub findings: Vec<(Status, String)>,
}

impl Verdict {
    pub fn line(&self) -> String {
        if self.findings.is_empty() {
            format!("QC: {}", self.status.label())
        } else {
            format!("QC: {}: {}", self.status.label(), self.findings.iter().map(|f| f.1.clone()).collect::<Vec<_>>().join("; "))
        }
    }
}

/// The share of events at a channel's top value (within 0.1 % of its range; the top channel of integer data,
/// decoded for log-amplified channels, see [`LoadedSample::saturation_level`]).
pub fn saturated_fraction(s: &LoadedSample, c: usize) -> f64 {
    let d = s.channels.len();
    let top = s.saturation_level(c, 0.999);
    if !(top > 0.0) || s.n_events == 0 {
        return 0.0;
    }
    (0..s.n_events).filter(|&r| s.events[r * d + c] as f64 >= top).count() as f64 / s.n_events as f64
}

/// The verdict for a sample; `median_events` is the median event count of all loaded samples (0 = unknown).
pub fn verdict(s: &LoadedSample, median_events: f64) -> Verdict {
    let mut f: Vec<(Status, String)> = Vec::new();
    if median_events > 0.0 {
        let dev = (s.n_events as f64 - median_events) / median_events;
        let text = format!("{} events, {:.0} % {} the median of the samples ({:.0})", s.n_events, 100.0 * dev.abs(), if dev < 0.0 { "below" } else { "above" }, median_events);
        if dev <= -0.5 {
            f.push((Status::Fail, text));
        } else if dev <= -0.2 || dev >= 0.5 {
            f.push((Status::Warn, text));
        }
    }
    if s.n_events < 1000 {
        f.push((Status::Warn, format!("only {} events", s.n_events)));
    }
    // the run over time: measured on 57 real files, 0-15 % of time slices ran outside half..twice the median rate
    if let Some(fr) = flow_rate(s, RATE_SLICES) {
        let text = format!("the event rate was unstable in {:.0} % of the run (a clog, bubble or burst)", 100.0 * fr.unstable);
        if fr.unstable >= 0.5 {
            f.push((Status::Fail, text));
        } else if fr.unstable >= 0.2 {
            f.push((Status::Warn, text));
        }
    }
    for c in 0..s.n_base {
        let name = &s.channels[c];
        if name.to_ascii_uppercase().contains("TIME") {
            continue;
        }
        let sat = saturated_fraction(s, c);
        if sat >= 0.20 {
            f.push((Status::Fail, format!("{:.1} % of events saturated on {name}", 100.0 * sat)));
        } else if sat >= 0.05 {
            f.push((Status::Warn, format!("{:.1} % of events saturated on {name}", 100.0 * sat)));
        }
    }
    f.sort_by(|a, b| b.0.cmp(&a.0));
    Verdict { status: f.first().map_or(Status::Pass, |x| x.0), findings: f }
}

/// The acquisition over time: events per time slice (from the Time channel), and which slices ran unusually slow or
/// fast against the median slice (below half, or above twice it: a clog, a bubble, a burst). The first and last slice
/// are usually partial and are not judged.
#[derive(Debug, Clone, PartialEq)]
pub struct FlowRate {
    pub counts: Vec<usize>,
    pub flagged: Vec<bool>,
    /// Share of the judged slices that were flagged.
    pub unstable: f64,
}

pub const RATE_SLICES: usize = 50;

pub fn flow_rate(s: &LoadedSample, slices: usize) -> Option<FlowRate> {
    let t = (0..s.n_base).find(|&c| s.channels[c].trim().eq_ignore_ascii_case("time"))?;
    let d = s.channels.len();
    let v: Vec<f64> = (0..s.n_events).map(|r| s.events[r * d + t] as f64).filter(|x| x.is_finite()).collect();
    if v.len() < 1000 || slices < 5 {
        return None;
    }
    let (lo, hi) = v.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |a, &x| (a.0.min(x), a.1.max(x)));
    if !(hi > lo) {
        return None;
    }
    let mut counts = vec![0usize; slices];
    for x in &v {
        counts[(((x - lo) / (hi - lo)) * slices as f64).min(slices as f64 - 1.0) as usize] += 1;
    }
    let inner: Vec<f64> = counts[1..slices - 1].iter().map(|&c| c as f64).collect();
    let med = sf_core::stats::median(&inner);
    let flagged: Vec<bool> = (0..slices).map(|i| i > 0 && i < slices - 1 && (counts[i] as f64) < 0.5 * med || (i > 0 && i < slices - 1 && counts[i] as f64 > 2.0 * med)).collect();
    let unstable = flagged.iter().filter(|&&f| f).count() as f64 / (slices - 2) as f64;
    Some(FlowRate { counts, flagged, unstable })
}

pub fn median_events(samples: &[LoadedSample]) -> f64 {
    let v: Vec<f64> = samples.iter().map(|s| s.n_events as f64).collect();
    if v.len() < 2 {
        0.0 // one sample has nothing to be compared with
    } else {
        sf_core::stats::median(&v)
    }
}

fn norm(k: &str) -> String {
    k.trim().trim_start_matches('$').to_ascii_lowercase()
}

fn kw<'a>(s: &'a LoadedSample, key: &str) -> Option<&'a str> {
    s.keywords.iter().find(|(k, _)| norm(k) == key).map(|(_, v)| v.as_str()).filter(|v| !v.trim().is_empty())
}

/// The acquisition keywords worth showing first.
pub fn summary(s: &LoadedSample) -> Vec<(String, String)> {
    let mut out = vec![("Sample".to_string(), s.name.clone()), ("Events read".to_string(), s.n_events.to_string())];
    for (label, key) in [
        ("Total events ($TOT)", "tot"),
        ("Parameters ($PAR)", "par"),
        ("Cytometer ($CYT)", "cyt"),
        ("System ($SYS)", "sys"),
        ("Acquisition date ($DATE)", "date"),
        ("Begin time ($BTIM)", "btim"),
        ("End time ($ETIM)", "etim"),
        ("Operator ($OP)", "op"),
        ("Source ($SRC)", "src"),
        ("Experiment ($EXP)", "exp"),
        ("FCS version", "fcsversion"),
        ("Byte order ($BYTEORD)", "byteord"),
        ("Data type ($DATATYPE)", "datatype"),
    ] {
        if let Some(v) = kw(s, key) {
            out.push((label.to_string(), v.to_string()));
        }
    }
    out.push(("Spillover matrix in the file".to_string(), if s.embedded_spillover().is_some() { "yes".into() } else { "no".into() }));
    if let Some(p) = &s.path {
        out.push(("File".to_string(), p.display().to_string()));
    }
    out
}

/// `[number, $PnN, $PnS, $PnR, $PnB, $PnE]` per parameter, from the file's own keywords.
pub fn parameters(s: &LoadedSample) -> Vec<[String; 6]> {
    let par: usize = kw(s, "par").and_then(|v| v.trim().parse().ok()).unwrap_or(s.n_base);
    (1..=par)
        .map(|j| {
            let g = |x: &str| kw(s, &format!("p{j}{x}")).unwrap_or("").to_string();
            let n = g("n");
            [j.to_string(), if n.is_empty() { format!("P{j}") } else { n }, g("s"), g("r"), g("b"), g("e")]
        })
        .collect()
}

/// `($PnN, $PnV)` for every parameter whose file records a detector voltage.
fn voltages(s: &LoadedSample) -> Vec<(String, String)> {
    parameters(s)
        .into_iter()
        .filter_map(|p| kw(s, &format!("p{}v", p[0])).map(|v| (p[1].clone(), v.trim().to_string())))
        .filter(|(_, v)| !v.is_empty())
        .collect()
}

/// The other samples of the same panel (exactly the same parameters) that were recorded at different detector
/// voltages, with the voltages that differ. Their scatter and fluorescence are on different scales, so one gate
/// or threshold does not fit them all, and controls recorded at other voltages do not describe them.
pub fn voltage_note(all: &[LoadedSample], si: usize) -> Option<String> {
    let mine = voltages(&all[si]);
    if mine.is_empty() {
        return None;
    }
    let names: Vec<&String> = mine.iter().map(|(n, _)| n).collect();
    let mut differ = Vec::new();
    for (i, o) in all.iter().enumerate() {
        let theirs = voltages(o);
        if i == si || theirs.iter().map(|(n, _)| n).collect::<Vec<_>>() != names {
            continue;
        }
        // one detector records -A, -H and -W at one voltage: name it once
        let mut d: Vec<String> = Vec::new();
        for (a, b) in mine.iter().zip(&theirs).filter(|(a, b)| a.1 != b.1) {
            let det = detector_base(&a.0);
            if !d.iter().any(|x| x.starts_with(&format!("{det} "))) {
                d.push(format!("{det} {} V (here {})", b.1, a.1));
            }
        }
        if !d.is_empty() {
            differ.push(format!("{i} {} ({})", o.name, d.join(", ")));
        }
    }
    if differ.is_empty() {
        return None;
    }
    let n = differ.len();
    differ.truncate(6);
    Some(format!(
        "WARN: {n} other sample(s) of the same panel were recorded at different detector voltages, so gates, thresholds and controls do not carry over between them: {}{}",
        differ.join("; "),
        if n > 6 { "; ..." } else { "" }
    ))
}

/// Every keyword, the standard ($) ones first, each group in alphabetical order.
pub fn keywords(s: &LoadedSample) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = s.keywords.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    v.sort_by(|a, b| (!a.0.starts_with('$'), a.0.to_ascii_lowercase()).cmp(&(!b.0.starts_with('$'), b.0.to_ascii_lowercase())));
    v
}

/// The whole diagnosis as text (the agents' `fcs_diagnostics` command).
pub fn report(s: &LoadedSample, median: f64) -> String {
    let v = verdict(s, median);
    let mut out = format!("{}\n", v.line());
    for (k, val) in summary(s) {
        out.push_str(&format!("{k}: {val}\n"));
    }
    if let Some(fr) = flow_rate(s, RATE_SLICES) {
        out.push_str(&format!("Flow rate: {:.0} % of the run outside half to twice the median rate ({RATE_SLICES} time slices)\n", 100.0 * fr.unstable));
    }
    out.push_str("Parameters (n, name, marker, range, bits, amplification, voltage):\n");
    for p in parameters(s) {
        let volts = kw(s, &format!("p{}v", p[0])).unwrap_or("").trim().to_string();
        out.push_str(&format!("  {} | {volts}\n", p.iter().map(String::as_str).collect::<Vec<_>>().join(" | ")));
    }
    out.trim_end().to_string()
}

/// A detector's name without its -A / -H / -W measurement suffix.
fn detector_base(name: &str) -> &str {
    name.strip_suffix("-A").or_else(|| name.strip_suffix("-H")).or_else(|| name.strip_suffix("-W")).unwrap_or(name)
}

/// [`report`] of one sample among the loaded ones, with the samples of its panel recorded at other voltages. The
/// event count is judged against the tubes of the same panel only (another experiment loaded beside it has other
/// event counts).
pub fn report_among(all: &[LoadedSample], si: usize) -> String {
    // the same panel AND the same kind: control tubes (unstained, FMO, single stains) are usually shorter acquisitions,
    // and a sample judged against them looked "65 % above the median"
    let ctl = crate::positivity::is_control_sample(&all[si]);
    let same: Vec<f64> = all.iter().filter(|o| o.channels == all[si].channels && crate::positivity::is_control_sample(o) == ctl).map(|o| o.n_events as f64).collect();
    let median = if same.len() >= 2 { sf_core::stats::median(&same) } else { median_events(all) };
    let r = report(&all[si], median);
    match voltage_note(all, si) {
        Some(note) => match r.split_once('\n') {
            Some((qc, rest)) => format!("{qc}\nAcquisition settings: {note}\n{rest}"),
            None => format!("{r}\nAcquisition settings: {note}"),
        },
        None => r,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(n: usize, saturate_every: usize) -> LoadedSample {
        let ev: Vec<f32> = (0..n).flat_map(|i| [if saturate_every > 0 && i % saturate_every == 0 { 262_143.9 } else { 50_000.0 }, 1000.0]).collect();
        let mut s = LoadedSample::synthetic("x.fcs", &["FSC-A", "Time"], vec![262_144.0, 262_144.0], ev);
        s.keywords.insert("$PAR".into(), "2".into());
        s.keywords.insert("$P1N".into(), "FSC-A".into());
        s.keywords.insert("$P1R".into(), "262144".into());
        s.keywords.insert("$CYT".into(), "LSRFortessa".into());
        s.keywords.insert("CREATOR".into(), "BD FACSDiva".into());
        s
    }

    #[test]
    fn the_verdict_follows_the_old_event_count_rule_and_catches_saturation() {
        assert_eq!(verdict(&sample(10_000, 0), 10_500.0).status, Status::Pass);
        assert_eq!(verdict(&sample(10_000, 0), 14_000.0).status, Status::Warn, "29 % below the median");
        assert_eq!(verdict(&sample(4_000, 0), 10_000.0).status, Status::Fail, "60 % below");
        assert_eq!(verdict(&sample(26_000, 0), 10_000.0).status, Status::Warn, "many more events only warns");
        assert_eq!(verdict(&sample(13_000, 0), 10_000.0).status, Status::Pass, "30 % above passes");
        assert_eq!(verdict(&sample(10_000, 40), 10_000.0).status, Status::Pass, "2.5 % at the FSC maximum is ordinary");
        let sat = verdict(&sample(10_000, 10), 10_000.0);
        assert_eq!(sat.status, Status::Warn);
        assert!(sat.line().contains("10.0 % of events saturated on FSC-A"), "{}", sat.line());
        assert_eq!(verdict(&sample(10_000, 2), 0.0).status, Status::Fail, "half the events saturated");
        assert_eq!(verdict(&sample(500, 0), 0.0).status, Status::Warn, "few events");
        assert_eq!(median_events(&[sample(1000, 0)]), 0.0, "a single sample is not compared");
    }

    #[test]
    fn saturation_is_found_on_decoded_log_channels_and_integer_channels() {
        // a FACSCalibur-like file: 16-bit integers, $PnR 1024; FL1-H is 4-decade log ("4,1"), decoded on reading to
        // 1..10,000 (the range the sample reports), so its top channel 1023 reads ~9,910
        let top = 10f64.powf(4.0 * 1023.0 / 1024.0) as f32;
        let below = 10f64.powf(4.0 * 1022.0 / 1024.0) as f32;
        let ev: Vec<f32> = (0..10_000).flat_map(|i| [if i % 4 == 0 { top } else if i % 4 == 1 { below } else { 100.0 }, if i % 10 == 0 { 1023.0 } else { 300.0 }]).collect();
        let mut s = LoadedSample::synthetic("calibur.fcs", &["FL1-H", "FSC-H"], vec![10_000.0, 1024.0], ev);
        for (k, v) in [("$DATATYPE", "I"), ("$P1N", "FL1-H"), ("$P1R", "1024"), ("$P1E", "4,1"), ("$P2N", "FSC-H"), ("$P2R", "1024"), ("$P2E", "0,0")] {
            s.keywords.insert(k.into(), v.into());
        }
        assert!((saturated_fraction(&s, 0) - 0.25).abs() < 1e-9, "only the top channel counts: {}", saturated_fraction(&s, 0));
        assert!((saturated_fraction(&s, 1) - 0.10).abs() < 1e-9, "a linear 0..1023 channel tops out at 1023: {}", saturated_fraction(&s, 1));
        let v = verdict(&s, 0.0);
        assert_eq!(v.status, Status::Fail, "{}", v.line());
        assert!(v.line().contains("25.0 % of events saturated on FL1-H"), "{}", v.line());
        // the clean-up's margin events use the same top
        let spec = crate::qc_clean::CleanSpec { margins: true, ..Default::default() };
        let (keep, _) = crate::qc_clean::keep_mask(&s, &spec);
        assert_eq!(keep.iter().filter(|k| !**k).count(), 2500 + 1000 - 500, "the FL1-H tops and the FSC-H tops (500 events are both)");
    }

    #[test]
    fn the_file_describes_itself() {
        let s = sample(2000, 0);
        let sum = summary(&s);
        assert!(sum.iter().any(|(k, v)| k == "Cytometer ($CYT)" && v == "LSRFortessa"));
        let p = parameters(&s);
        assert_eq!(p.len(), 2);
        assert_eq!((p[0][1].as_str(), p[0][3].as_str()), ("FSC-A", "262144"));
        assert_eq!(p[1][1], "P2", "a parameter without $PnN keeps its number");
        let k = keywords(&s);
        assert!(k.first().unwrap().0.starts_with('$') && k.last().unwrap().0 == "CREATOR");
        assert!(report(&s, 0.0).starts_with("QC: PASS"));
    }
}

#[cfg(test)]
mod rate_tests {
    use super::*;

    /// 20 000 events over 100 s at an even rate, or with a clog: almost nothing between 30 s and 70 s.
    fn run(clog: bool) -> LoadedSample {
        let mut t = Vec::new();
        let mut k = 0.0;
        while t.len() < 20_000 && k < 100.0 {
            let slow = clog && (30.0..70.0).contains(&k);
            k += if slow { 0.05 } else { 0.004 };
            t.push(k as f32);
        }
        let ev: Vec<f32> = t.iter().flat_map(|&x| [50_000.0, x]).collect();
        LoadedSample::synthetic("r.fcs", &["FSC-A", "Time"], vec![262_144.0, 262_144.0], ev)
    }

    #[test]
    fn a_clog_shows_as_unstable_flow_and_an_even_run_does_not() {
        let even = flow_rate(&run(false), RATE_SLICES).unwrap();
        assert!(even.unstable < 0.05, "{}", even.unstable);
        assert_eq!(verdict(&run(false), 0.0).status, Status::Pass);
        let clog = flow_rate(&run(true), RATE_SLICES).unwrap();
        assert!(clog.unstable >= 0.2, "a 40 % stretch at a tenth of the rate: {}", clog.unstable);
        let v = verdict(&run(true), 0.0);
        assert!(v.status >= Status::Warn && v.line().contains("event rate was unstable"), "{}", v.line());
        let no_time = LoadedSample::synthetic("n.fcs", &["FSC-A"], vec![262_144.0], vec![1.0; 2000]);
        assert!(flow_rate(&no_time, RATE_SLICES).is_none());
    }
}
