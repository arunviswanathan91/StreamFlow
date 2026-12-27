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
    // a file exported from an analysis (FlowJo's FJComp- channels: an already gated, compensated population) holds
    // as many events as the population had, which is biology (cells dying in culture), not acquisition (ALTRA-4)
    let exported = s.channels.iter().any(|c| c.starts_with("FJComp-"));
    if exported && median_events > 0.0 {
        f.push((Status::Pass, format!("{} events; the event count is not judged: an exported, already gated population (FJComp- channels), so its size is the population's", s.n_events)));
    } else if median_events > 0.0 {
        let dev = (s.n_events as f64 - median_events) / median_events;
        let text = format!("{} events, {:.0} % {} the median of the samples ({:.0})", s.n_events, 100.0 * dev.abs(), if dev < 0.0 { "below" } else { "above" }, median_events);
        if dev <= -0.5 {
            f.push((Status::Fail, text));
        } else if dev <= -0.2 || dev >= 0.5 {
            f.push((Status::Warn, text));
        }
    }
    if s.n_events < 1000 && !exported {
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
    // values far outside the channel's declared range ($PnR): a -5.5 M event on a 4 M-range channel is a decoding
    // or acquisition fault, not a cell, and stretched every default axis (FR-16). Unmixed data run negative, but not
    // below minus the whole range
    for c in 0..s.n_base {
        let name = &s.channels[c];
        let top = s.ranges.get(c).copied().unwrap_or(0.0);
        if !(top > 0.0) || name.to_ascii_uppercase().contains("TIME") {
            continue;
        }
        let d = s.channels.len();
        let (mut n, mut worst) = (0usize, 0.0f64);
        for r in 0..s.n_events {
            let v = s.events[r * d + c] as f64;
            if v > 2.0 * top || v < -top || !v.is_finite() {
                n += 1;
                if !v.is_finite() || v.abs() > worst.abs() {
                    worst = v;
                }
            }
        }
        if n > 0 {
            let share = n as f64 / s.n_events.max(1) as f64;
            let text = format!("{n} event(s) on {name} lie far outside its range 0..{top:.0} (most extreme {worst:.0}): a decoding or acquisition fault; they are left out of default axis ranges");
            f.push((if share >= 0.01 { Status::Fail } else { Status::Warn }, text));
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

/// Flow rate judged by the generalized ESD test (Rosner 1983) on events per time slice, with a robust centre and
/// scale (median, 1.4826 MAD) so a long clog cannot hide itself; alpha 0.01, at most a fifth of the slices.
/// Slices are 0.1 s when `$TIMESTEP` gives the time unit, widened until the median slice holds 20 events; the
/// first and last slice (usually partial) are not judged. A slice the test flags counts only when its rate is also
/// at least 25 % away from the median: with thousands of events per slice the test alone calls small, harmless
/// wobbles significant.
#[derive(Debug, Clone, PartialEq)]
pub struct RateEsd {
    pub slice_seconds: Option<f64>,
    pub slices: usize,
    pub slow: usize,
    pub fast: usize,
    /// Share of the events acquired in the flagged slices.
    pub events_flagged: f64,
    /// Per slice: flagged or not (first and last never).
    pub flagged: Vec<bool>,
}

pub fn flow_rate_esd(s: &LoadedSample) -> Option<RateEsd> {
    let t = (0..s.n_base).find(|&c| s.channels[c].trim().eq_ignore_ascii_case("time"))?;
    let d = s.channels.len();
    let v: Vec<f64> = (0..s.n_events).map(|r| s.events[r * d + t] as f64).filter(|x| x.is_finite()).collect();
    if v.len() < 1000 {
        return None;
    }
    let (lo, hi) = v.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |a, &x| (a.0.min(x), a.1.max(x)));
    if !(hi > lo) {
        return None;
    }
    // with a $TIMESTEP the reader has already turned Time into seconds (stored ticks x $TIMESTEP), so the values are
    // seconds and must not be scaled again; a run that then lasts under half a second or over a day is not in seconds
    let has_step = kw(s, "timestep").and_then(|x| x.trim().parse::<f64>().ok()).is_some_and(|x| x.is_finite() && x > 0.0);
    let step = Some(1.0).filter(|_| has_step && (hi - lo) >= 0.5 && (hi - lo) <= 86_400.0);
    // slices of 0.1 s when the time unit is known, else 200 equal slices; widened to a median of 20 events per slice
    let mut slices = match step {
        Some(st) => (((hi - lo) * st) / 0.1).ceil().clamp(20.0, 5000.0) as usize,
        None => 200,
    };
    let count = |k: usize| {
        let mut c = vec![0usize; k];
        for x in &v {
            c[(((x - lo) / (hi - lo)) * k as f64).min(k as f64 - 1.0) as usize] += 1;
        }
        c
    };
    let mut counts = count(slices);
    let med = sf_core::stats::median(&counts.iter().map(|&c| c as f64).collect::<Vec<_>>());
    if med < 20.0 && slices > 20 {
        slices = ((slices as f64 * med.max(1.0) / 20.0).floor() as usize).max(20);
        counts = count(slices);
    }
    let inner: Vec<f64> = counts[1..slices - 1].iter().map(|&c| c as f64).collect();
    let out = sf_core::esd::generalized_esd(&inner, 0.01, inner.len() / 5, true);
    let m = sf_core::stats::median(&inner);
    let mut flagged = vec![false; slices];
    let (mut slow, mut fast, mut ev) = (0, 0, 0usize);
    // statistically AND practically off: at least 25 % away from the median rate
    for &i in out.iter().filter(|&&i| (inner[i] - m).abs() >= 0.25 * m) {
        flagged[i + 1] = true;
        ev += counts[i + 1];
        if inner[i] < m { slow += 1 } else { fast += 1 }
    }
    let slice_seconds = step.map(|st| (hi - lo) * st / slices as f64);
    Some(RateEsd { slice_seconds, slices, slow, fast, events_flagged: ev as f64 / v.len() as f64, flagged })
}

/// Per event: whether it was acquired in a slice that [`flow_rate_esd`] flagged (same slices, same time range).
pub fn esd_flagged_events(s: &LoadedSample, r: &RateEsd) -> Vec<bool> {
    let Some(t) = (0..s.n_base).find(|&c| s.channels[c].trim().eq_ignore_ascii_case("time")) else { return vec![false; s.n_events] };
    let d = s.channels.len();
    let time: Vec<f64> = (0..s.n_events).map(|row| s.events[row * d + t] as f64).collect();
    let (lo, hi) = time.iter().filter(|x| x.is_finite()).fold((f64::INFINITY, f64::NEG_INFINITY), |a, &x| (a.0.min(x), a.1.max(x)));
    if !(hi > lo) {
        return vec![false; s.n_events];
    }
    let k = r.slices;
    time.iter().map(|&x| x.is_finite() && r.flagged[(((x - lo) / (hi - lo)) * k as f64).min(k as f64 - 1.0) as usize]).collect()
}

/// One acquisition's quality as a 0-100 score with its main cause (our own summary, its formula stated):
/// 100 - % margin/saturated events - % events in flow-rate slices the ESD test flags - 5 per drifting channel
/// (at most 20), floored at 0.
#[derive(Debug, Clone)]
pub struct QcScore {
    pub score: f64,
    pub margin: f64,
    pub flow: f64,
    pub slow: usize,
    pub fast: usize,
    pub drifting: Vec<String>,
    /// The largest deduction in words, or "none".
    pub cause: String,
    /// Events that pass (not margin, not in a flagged slice).
    pub keep: Vec<bool>,
    /// The flow rate could not be judged (no Time channel or too few events).
    pub no_time: bool,
}

pub fn qc_score(s: &LoadedSample) -> QcScore {
    let n = s.n_events.max(1) as f64;
    let (mut keep, steps) = crate::qc_clean::keep_mask(s, &crate::qc_clean::CleanSpec { margins: true, ..Default::default() });
    let margin = steps.first().map_or(0.0, |x| x.1 as f64 / n);
    let esd = flow_rate_esd(s);
    let (mut flow, mut slow, mut fast) = (0.0, 0, 0);
    if let Some(r) = &esd {
        let bad = esd_flagged_events(s, r);
        let mut removed = 0usize;
        for (k, b) in keep.iter_mut().zip(&bad) {
            if *k && *b {
                *k = false;
                removed += 1;
            }
        }
        flow = removed as f64 / n;
        (slow, fast) = (r.slow, r.fast);
    }
    let drifting: Vec<String> = signal_drift(s, 20).into_iter().map(|d| d.channel).collect();
    let drift_pen = (5.0 * drifting.len() as f64).min(20.0);
    let score = (100.0 - 100.0 * margin - 100.0 * flow - drift_pen).max(0.0);
    let mut causes = vec![(100.0 * margin, "margin / saturated events (the detector or digitiser ran out of range: lower the voltage, or dilute)".to_string())];
    let flow_why = if slow >= fast { "flow rate: slow stretches (a partial clog or a drop in pressure is the usual cause)" } else { "flow rate: fast stretches (a burst after a clog, or a bubble)" };
    causes.push((100.0 * flow, flow_why.to_string()));
    causes.push((drift_pen, format!("signal drift over the run on {} (warming lasers, a settling sample, or a slow clog)", drifting.join(", "))));
    causes.sort_by(|a, b| b.0.total_cmp(&a.0));
    let cause = if causes[0].0 >= 1.0 { causes[0].1.clone() } else { "none".to_string() };
    QcScore { score, margin, flow, slow, fast, drifting, cause, keep, no_time: esd.is_none() }
}

/// Theil-Sen line through `(x, y)`: the median of all pairwise slopes, intercept the median of `y - slope x`
/// (Theil 1950; Sen 1968). Robust to a few odd points, such as one time bin hit by a clog.
pub fn theil_sen(x: &[f64], y: &[f64]) -> Option<(f64, f64)> {
    let n = x.len().min(y.len());
    let mut slopes = Vec::with_capacity(n * n.saturating_sub(1) / 2);
    for i in 0..n {
        for j in i + 1..n {
            if x[j] != x[i] {
                slopes.push((y[j] - y[i]) / (x[j] - x[i]));
            }
        }
    }
    if slopes.is_empty() {
        return None;
    }
    let b = sf_core::stats::median(&slopes);
    let a = sf_core::stats::median(&(0..n).map(|i| y[i] - b * x[i]).collect::<Vec<_>>());
    Some((a, b))
}

/// A channel whose signal drifts during the run: the median of each of `bins` equal stretches of acquisition time,
/// a Theil-Sen line through them, and the fitted level at the start and the end. Flagged when the end differs from
/// the start by 1.2-fold or more AND by more than a quarter of the channel's robust SD (so a dim channel's noise
/// around a small number is not called drift). Causes: a warming laser, a settling fluidics, dye leaving the cells.
#[derive(Debug, Clone, PartialEq)]
pub struct Drift {
    pub channel: String,
    pub start: f64,
    pub end: f64,
    /// `end / start`.
    pub fold: f64,
}

pub fn signal_drift(s: &LoadedSample, bins: usize) -> Vec<Drift> {
    let Some(t) = (0..s.n_base).find(|&c| s.channels[c].trim().eq_ignore_ascii_case("time")) else { return vec![] };
    let d = s.channels.len();
    let time: Vec<f64> = (0..s.n_events).map(|r| s.events[r * d + t] as f64).collect();
    let (lo, hi) = time.iter().filter(|x| x.is_finite()).fold((f64::INFINITY, f64::NEG_INFINITY), |a, &x| (a.0.min(x), a.1.max(x)));
    if !(hi > lo) || s.n_events < 50 * bins || bins < 5 {
        return vec![];
    }
    let bin_of = |x: f64| (((x - lo) / (hi - lo)) * bins as f64).min(bins as f64 - 1.0) as usize;
    let mut out = Vec::new();
    for c in (0..s.n_base).filter(|&c| c != t) {
        let mut per: Vec<Vec<f64>> = vec![Vec::new(); bins];
        let mut all = Vec::with_capacity(s.n_events);
        for r in 0..s.n_events {
            let (x, v) = (time[r], s.events[r * d + c] as f64);
            if x.is_finite() && v.is_finite() {
                per[bin_of(x)].push(v);
                all.push(v);
            }
        }
        let (xs, ys): (Vec<f64>, Vec<f64>) = per.iter().enumerate().filter(|(_, v)| v.len() >= 20).map(|(i, v)| (i as f64, sf_core::stats::median(v))).unzip();
        if xs.len() < bins / 2 {
            continue;
        }
        let Some((a, b)) = theil_sen(&xs, &ys) else { continue };
        let (start, end) = (a + b * xs[0], a + b * xs[xs.len() - 1]);
        let m = sf_core::stats::median(&all);
        let rsd = 1.4826 * sf_core::stats::median(&all.iter().map(|v| (v - m).abs()).collect::<Vec<_>>());
        if start > 0.0 && end > 0.0 && (end / start).max(start / end) >= 1.2 && (end - start).abs() > 0.25 * rsd {
            out.push(Drift { channel: s.channels[c].clone(), start, end, fold: end / start });
        }
    }
    out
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

/// The run batches of `samples`, read from each file's instrument ($CYT) and acquisition date ($DATE): one batch per
/// instrument and day, named "{instrument}, {date}", sorted by name (the order check_batches lists them in).
pub fn run_batches(all: &[LoadedSample], samples: &[usize]) -> Vec<(String, Vec<usize>)> {
    let mut by: std::collections::BTreeMap<String, Vec<usize>> = std::collections::BTreeMap::new();
    for &i in samples {
        let Some(s) = all.get(i) else { continue };
        let key = format!("{}, {}", kw(s, "cyt").map(str::trim).unwrap_or("instrument not recorded"), kw(s, "date").map(str::trim).unwrap_or("date not recorded"));
        by.entry(key).or_default().push(i);
    }
    by.into_iter().collect()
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
    let gains: Vec<String> = (0..s.n_base).filter(|&c| s.gain(c) != 1.0).map(|c| format!("{} {}", s.channels[c], s.gain(c))).collect();
    if !gains.is_empty() {
        out.push(("Divided by the amplifier gain ($PnG)".to_string(), gains.join(", ")));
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

/// The detectors recorded at different voltages in `other` than in `mine`, each named once ("FSC 150 V (here 120)",
/// `other`'s value first). None when the two files are not of the same panel (exactly the same parameters with a
/// voltage) or `mine` records no voltages, so there is nothing to compare; an empty list when every voltage agrees.
pub fn settings_differ(mine: &LoadedSample, other: &LoadedSample) -> Option<Vec<String>> {
    let (a, b) = (voltages(mine), voltages(other));
    if a.is_empty() || a.iter().map(|(n, _)| n).ne(b.iter().map(|(n, _)| n)) {
        return None;
    }
    // one detector records -A, -H and -W at one voltage: name it once
    let mut d: Vec<String> = Vec::new();
    for (x, y) in a.iter().zip(&b).filter(|(x, y)| x.1 != y.1) {
        let det = detector_base(&x.0);
        if !d.iter().any(|e| e.starts_with(&format!("{det} "))) {
            d.push(format!("{det} {} V (here {})", y.1, x.1));
        }
    }
    Some(d)
}

/// The other samples of the same panel (exactly the same parameters) that were recorded at different detector
/// voltages, with the voltages that differ. Their scatter and fluorescence are on different scales, so one gate
/// or threshold does not fit them all, and controls recorded at other voltages do not describe them.
pub fn voltage_note(all: &[LoadedSample], si: usize) -> Option<String> {
    let mut differ = Vec::new();
    for (i, o) in all.iter().enumerate() {
        if i == si {
            continue;
        }
        if let Some(d) = settings_differ(&all[si], o).filter(|d| !d.is_empty()) {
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
    // what the reader had to repair comes first: it qualifies everything below
    for r in &s.repairs {
        out.push_str(&format!("File repaired on reading, {r}\n"));
    }
    for (k, val) in summary(s) {
        out.push_str(&format!("{k}: {val}\n"));
    }
    if let Some(fr) = flow_rate(s, RATE_SLICES) {
        out.push_str(&format!("Flow rate: {:.0} % of the run outside half to twice the median rate ({RATE_SLICES} time slices)\n", 100.0 * fr.unstable));
        if let Some(e) = flow_rate_esd(s) {
            let width = e.slice_seconds.map(|w| format!("{w:.2} s slices")).unwrap_or_else(|| format!("{} equal slices, no $TIMESTEP", e.slices));
            if e.slow + e.fast == 0 {
                out.push_str(&format!("Flow rate by generalized ESD (Rosner 1983, robust, alpha 0.01, {width}): no slice stands out\n"));
            } else {
                out.push_str(&format!(
                    "Flow rate by generalized ESD (Rosner 1983, robust, alpha 0.01, {width}): {} of {} slices stand out, {} slow (a clog or air) and {} fast (a burst), holding {:.1} % of the events; gate them out on Time if they matter\n",
                    e.slow + e.fast,
                    e.slices - 2,
                    e.slow,
                    e.fast,
                    100.0 * e.events_flagged
                ));
            }
        }
        let drift = signal_drift(s, 20);
        if drift.is_empty() {
            out.push_str("Signal drift: no channel's median moves 1.2-fold or more from the start of the run to its end (Theil-Sen line through 20 time bins)\n");
        } else {
            out.push_str(&format!(
                "Signal drift (Theil-Sen line through the medians of 20 time bins; a warming laser, settling fluidics or dye leaving the cells): {}. Compare samples acquired at different points of such a run with care, or gate on a stable stretch of Time\n",
                drift.iter().map(|x| format!("{} {} from {:.0} to {:.0} ({:.2}-fold)", x.channel, if x.fold > 1.0 { "rises" } else { "falls" }, x.start, x.end, x.fold)).collect::<Vec<_>>().join("; ")
            ));
        }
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

    #[test]
    fn a_clog_and_a_burst_are_found_by_the_esd_flow_rate_check() {
        // a steady run over 0..100 time units; 30..33 nearly stops (a clog), 70..71 runs four times as fast (a burst)
        let mut rng = sf_core::rng::Rng::new(8);
        let mut times = Vec::new();
        while times.len() < 40_000 {
            let t = 100.0 * rng.next_f64();
            let keep = if (30.0..33.0).contains(&t) { 0.05 } else if (70.0..71.0).contains(&t) { 1.0 } else { 0.25 };
            if rng.next_f64() < keep {
                times.push(t);
            }
        }
        let ev: Vec<f32> = times.iter().flat_map(|&t| [t as f32, 1000.0]).collect();
        let mut s = LoadedSample::synthetic("rate.fcs", &["Time", "FITC-A"], vec![262_144.0; 2], ev);
        let e = flow_rate_esd(&s).unwrap();
        assert_eq!(e.slices, 200, "no $TIMESTEP: 200 equal slices");
        assert!(e.slow >= 5 && e.slow <= 7, "the clog spans 6 slices: {e:?}");
        assert!(e.fast >= 2 && e.fast <= 3, "the burst spans 2 slices: {e:?}");
        assert!(report(&s, 40_000.0).contains("slow (a clog or air)"));
        // with a $TIMESTEP the reader has already made Time seconds: this 100 s run gets 0.1 s slices (1,000, a median
        // of 40 events each), not the 20 that scaling Time by $TIMESTEP a second time gave (a "1 s" run)
        s.keywords.insert("$TIMESTEP".into(), "0.01".into());
        let e = flow_rate_esd(&s).unwrap();
        assert!(e.slices == 1000 && e.slice_seconds.is_some_and(|w| (w - 0.1).abs() < 1e-3), "{e:?}");
        assert!(e.slow >= 25 && e.fast >= 8, "the clog (3 s) and the burst (1 s) at 0.1 s resolution: {e:?}");
    }

    /// A real Aria file ($TIMESTEP 0.01, about 212 s): Time comes from the reader in seconds, so the flow rate is
    /// judged in 0.1 s slices (about 2,100), not in the ~21 a second scaling by $TIMESTEP gave.
    #[test]
    fn a_real_run_is_judged_in_tenth_of_a_second_slices() {
        let p = sf_fcs::test_assets().join("fcs/multi stain/multistain-bv421-pe-fitc-apc-bv711-AF700.fcs");
        if !p.exists() {
            eprintln!("SKIPPED: fixture missing");
            return;
        }
        let s = LoadedSample::from_fcs(&p).unwrap();
        let e = flow_rate_esd(&s).unwrap();
        assert!((1_800..=2_400).contains(&e.slices), "{} slices", e.slices);
        assert!(e.slice_seconds.is_some_and(|w| (w - 0.1).abs() < 0.005), "{:?}", e.slice_seconds);
    }

    #[test]
    fn a_drifting_channel_is_found_and_a_stable_one_is_not() {
        let mut rng = sf_core::rng::Rng::new(3);
        let n = 20_000;
        let ev: Vec<f32> = (0..n)
            .flat_map(|i| {
                let t = i as f64 / n as f64;
                let z = |r: &mut sf_core::rng::Rng| (r.next_f64() - 0.5) * 400.0;
                // FITC drifts from 1000 to 1500 over the run (with one odd stretch a third of the way); PE stays at 2000
                let fitc = if (6000..6400).contains(&i) { 5000.0 } else { 1000.0 + 500.0 * t } + z(&mut rng);
                [(100.0 * t) as f32, fitc as f32, (2000.0 + z(&mut rng)) as f32]
            })
            .collect();
        let s = LoadedSample::synthetic("drift.fcs", &["Time", "FITC-A", "PE-A"], vec![262_144.0; 3], ev);
        let d = signal_drift(&s, 20);
        assert_eq!(d.len(), 1, "{d:?}");
        assert_eq!(d[0].channel, "FITC-A");
        assert!((d[0].fold - 1.5).abs() < 0.08, "{d:?}");
        assert!(report(&s, 20_000.0).contains("FITC-A rises from"), "{}", report(&s, 20_000.0));
        let (a, b) = theil_sen(&[0.0, 1.0, 2.0, 3.0, 4.0], &[1.0, 3.0, 5.0, 100.0, 9.0]).unwrap();
        assert!((b - 2.0).abs() < 1e-12 && (a - 1.0).abs() < 1e-12, "one outlier does not move the line: {a} {b}");
    }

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

    #[test]
    fn events_far_outside_the_declared_range_are_flagged() {
        let mut ev: Vec<f32> = (0..2000).flat_map(|i| [1000.0 + i as f32, 500.0]).collect();
        ev[2 * 7] = -5_500_000.0; // one event of FSC-A at -5.5 M on a 262144 range
        let s = LoadedSample::synthetic("x.fcs", &["FSC-A", "FITC-A"], vec![262_144.0; 2], ev);
        let v = verdict(&s, 0.0);
        assert_eq!(v.status, Status::Warn, "{}", v.line());
        assert!(v.line().contains("1 event(s) on FSC-A lie far outside") && v.line().contains("-5500000"), "{}", v.line());
    }

    #[test]
    fn an_exported_gated_population_is_not_judged_by_its_event_count() {
        let ev: Vec<f32> = (0..300).flat_map(|i| [i as f32, 10.0]).collect();
        let s = LoadedSample::synthetic("x.fcs", &["FSC-A", "FJComp-PE-A"], vec![262_144.0; 2], ev);
        let v = verdict(&s, 5000.0);
        assert_eq!(v.status, Status::Pass, "{}", v.line());
        assert!(v.line().contains("not judged"), "{}", v.line());
    }
}
