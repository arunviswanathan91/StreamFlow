//! `stain_index` and `plan_acquisition` for AI agents: how brightly each stain stands off its negatives, and how many
//! events to record for a rare population. The maths is in `sf_core::stain`.

use super::assistant_tools::{fmt_val, path_arg, path_text};
use super::App;
use crate::assist::ToolOutput;
use crate::comp_auto::{detector_from_name, split_control_at};
use sf_core::json::Json;
use sf_core::stain::{acquisition, grades, separation, Separation};

type R<T> = Result<T, String>;

/// One stain of the last `stain_index`.
#[derive(Debug, Clone)]
pub(crate) struct StainRow {
    pub sample: usize,
    pub name: String,
    pub channel: String,
    pub sep: Separation,
    /// Where the positives start, when a cut split them (None: two populations were given).
    pub cut: Option<f64>,
    pub from_unstained: bool,
    pub grade: Option<u8>,
    /// The negatives' rSD over the unstained tube's on the same detector (clean negatives: about 1 or less).
    pub neg_width: Option<f64>,
    /// The tube's own histogram on the ruler of the Brightness screen (empty for two populations).
    pub hist: Vec<f32>,
}

/// Negatives this many times wider than unstained cells hold dimly or non-specifically stained cells; the stain index
/// then says the dye is dim when it is not. On 210 published CD4 single-stain tubes clean negatives had 0.4 to 1.2
/// times the unstained spread and the others 4 to 270 times (an Alexa Fluor 647 tube fell from about 360 to 8).
const WIDE_NEGATIVES: f64 = 3.0;

impl StainRow {
    pub fn unclean(&self) -> bool {
        self.neg_width.is_some_and(|w| w > WIDE_NEGATIVES)
    }
}

fn duration(s: f64) -> String {
    if s < 90.0 {
        format!("{s:.0} s")
    } else if s < 5400.0 {
        format!("{:.0} min", s / 60.0)
    } else {
        format!("{:.1} h", s / 3600.0)
    }
}

/// A whole number with thousands separated.
fn whole(n: u64) -> String {
    let s = n.to_string();
    s.chars().enumerate().flat_map(|(i, c)| (i > 0 && (s.len() - i) % 3 == 0).then_some(',').into_iter().chain([c])).collect()
}

impl App {
    pub(super) fn run_stain_tool(&mut self, name: &str, input: &Json) -> Option<ToolOutput> {
        let r = match name {
            "stain_index" => self.st_run(input),
            "plan_acquisition" => plan(input),
            _ => return None,
        };
        Some(r.map(ToolOutput::ok).unwrap_or_else(ToolOutput::err))
    }

    /// The stains measured, brightest first, and why any was left out.
    pub(crate) fn stain_rows(&mut self, input: &Json) -> R<(Vec<StainRow>, Vec<String>)> {
        self.need_samples()?;
        let n = self.session.samples().len();
        let (mut rows, mut left): (Vec<StainRow>, Vec<String>) = (Vec::new(), Vec::new());
        if input.get("positive").is_some() || input.get("negative").is_some() {
            // two gated populations of one sample, on any channel (compensated and unmixed ones too)
            let si = self.sample_arg(input)?;
            let chan = self.channel_arg(si, input.get("channel").and_then(Json::as_str).ok_or("'channel' is required with 'positive' and 'negative'")?)?;
            let (p, q) = (path_arg(input, "positive")?, path_arg(input, "negative")?);
            if p.is_empty() || q.is_empty() || p == q {
                return Err("'positive' and 'negative' are two different gated populations of the sample".into());
            }
            let (pn, qn) = (self.node_at(si, &p)?, self.node_at(si, &q)?);
            let real = |v: Vec<f64>| -> Vec<f64> { v.into_iter().filter(|x| x.is_finite()).collect() };
            let (pos, neg) = (real(self.session.population_values(si, pn, &chan)?), real(self.session.population_values(si, qn, &chan)?));
            let sep = separation(&pos, &neg).ok_or("no stain index: a population is empty, or the negatives have no spread")?;
            rows.push(StainRow { sample: si, name: self.session.sample(si).name.clone(), channel: chan, sep, cut: None, from_unstained: false, grade: None, neg_width: None, hist: Vec::new() });
            return Ok((rows, left));
        }
        let dets_of = |a: &App, i: usize| super::comp_view::fluor_detectors(a.session.sample(i).base_channels());
        let controls: Vec<(usize, String)> = match input.get("controls").and_then(Json::as_arr) {
            Some(a) if !a.is_empty() => a
                .iter()
                .map(|c| {
                    let s = c.get("sample").and_then(Json::as_f64).filter(|&v| v >= 0.0 && v.fract() == 0.0 && (v as usize) < n).ok_or(format!("each control needs a 'sample', 0 to {}", n - 1))? as usize;
                    let d = c.get("detector").and_then(Json::as_str).ok_or("each control needs a 'detector'")?;
                    let dets = dets_of(self, s);
                    dets.iter().find(|x| x.eq_ignore_ascii_case(d)).cloned().map(|d| (s, d)).ok_or_else(|| format!("'{d}' is not a detector of sample {s}; its detectors: {}", dets.join(", ")))
                })
                .collect::<R<_>>()?,
            _ => (0..n).filter_map(|i| detector_from_name(&self.session.sample(i).name, &dets_of(self, i)).map(|d| (i, d))).collect(),
        };
        if controls.is_empty() {
            return Err("no single-stain controls given or recognised by file name; use find_single_stain_controls and pass 'controls' ([{\"sample\": 3, \"detector\": \"PE-A\"}, ...]), or give 'positive' and 'negative' populations".into());
        }
        let unst = self.unstained_for(input, controls[0].0)?;
        for (si, det) in controls {
            let owned = self.gated_copy(si, input)?;
            let s = owned.as_ref().unwrap_or_else(|| self.session.sample(si));
            let name = s.name.clone();
            let Some(c) = s.channel_index(&det) else {
                left.push(format!("sample {si} ({name}): no detector {det}"));
                continue;
            };
            let d = s.channels.len();
            let v: Vec<f64> = (0..s.n_events).map(|r| s.events[r * d + c] as f64).filter(|x| x.is_finite()).collect();
            let split = split_control_at(&v, unst.as_ref().and_then(|(_, u)| crate::comp_refcheck::unstained_cut(u, &det)));
            let blank = unst.as_ref().and_then(|(_, u)| {
                let c = u.channel_index(&det)?;
                let b: Vec<f64> = (0..u.n_events).map(|r| u.events[r * u.channels.len() + c] as f64).filter(|x| x.is_finite()).collect();
                (b.len() >= 50).then(|| (sf_core::stats::percentile(&b, 84.13) - sf_core::stats::percentile(&b, 15.87)) / 2.0).filter(|s| *s > 0.0)
            });
            let take = |ix: &[usize]| ix.iter().map(|&i| v[i]).collect::<Vec<f64>>();
            let (pos, neg) = (take(&split.pos), take(&split.neg));
            match separation(&pos, &neg).filter(|x| x.n_pos >= 50 && x.n_neg >= 50) {
                Some(sep) => rows.push(StainRow { sample: si, name, channel: det, cut: pos.iter().copied().reduce(f64::min), from_unstained: split.from_unstained.is_some(), neg_width: blank.map(|b| sep.rsd_neg / b), hist: super::measure_view::ruler_hist(&v, sep.median_neg, 2.0 * sep.rsd_neg), sep, grade: None }),
                None => left.push(format!("sample {si} ({name}) on {det}: {} positive and {} negative events, 50 of each are needed", pos.len(), neg.len())),
            }
        }
        if input.get("same_antigen").and_then(Json::as_bool).unwrap_or(false) {
            let g = grades(&rows.iter().map(|r| if r.unclean() { f64::NAN } else { r.sep.stain_index }).collect::<Vec<_>>());
            rows.iter_mut().zip(g).for_each(|(r, g)| r.grade = g);
        }
        rows.sort_by(|a, b| b.sep.stain_index.total_cmp(&a.sep.stain_index));
        if rows.is_empty() {
            return Err(format!("no stain could be measured: {}", left.join("; ")));
        }
        Ok((rows, left))
    }

    fn st_run(&mut self, input: &Json) -> R<String> {
        let (rows, left) = self.stain_rows(input)?;
        let same = input.get("same_antigen").and_then(Json::as_bool).unwrap_or(false);
        let mut t = format!(
            "Stain index (median+ - median-) / (2 rSD-) (Maecker et al. 2004) and separation index (median+ - median-) / ((p84- - median-) / 0.995) (Bigos 2007){}.\n  stain index  separation    median+    median-      rSD-   events +/-  sample, detector\n",
            if rows[0].cut.is_some() { format!(", {}", path_text(&path_arg(input, "population")?)) } else { String::new() }
        );
        for r in &rows {
            t.push_str(&format!(
                "  {:>11.1}  {:>10}  {:>9}  {:>9}  {:>8}  {}/{}  {} ({}), {}{}{}\n",
                r.sep.stain_index,
                r.sep.separation_index.map_or("-".into(), |v| format!("{v:.1}")),
                fmt_val(r.sep.median_pos),
                fmt_val(r.sep.median_neg),
                fmt_val(r.sep.rsd_neg),
                r.sep.n_pos,
                r.sep.n_neg,
                r.sample,
                r.name,
                r.channel,
                r.cut.map_or(String::new(), |c| format!(", positive from {}{}", fmt_val(c), if r.from_unstained { " (unstained tube)" } else { " (automatic cut)" })),
                r.grade.map_or(String::new(), |g| format!(", brightness {g} of 5"))
            ));
        }
        if same && rows.iter().all(|r| r.grade.is_none()) {
            t.push_str("No 1-5 brightness: it needs five or more dyes whose stain indexes differ at least twofold.\n");
        } else if same {
            t.push_str("Brightness: equal steps of log stain index within this set, on this instrument and at these settings.\n");
        } else if rows.len() > 1 {
            t.push_str("These compare dyes only when every control stains the same antigen on the same cells: a denser antigen looks like a brighter dye. If that holds here, same_antigen true adds a 1-5 brightness.\n");
        }
        let bad: Vec<String> = rows.iter().filter(|r| r.unclean()).map(|r| format!("{} ({:.0}x)", r.channel, r.neg_width.unwrap_or(0.0))).collect();
        if !bad.is_empty() {
            t.push_str(&format!("Too low, do not use: {}. These negatives spread that many times wider than the unstained tube, so stained or other cells are among them; give the clean cells as 'population'.\n", bad.join(", ")));
        }
        if !left.is_empty() {
            t.push_str(&format!("Left out: {}.\n", left.join("; ")));
        }
        if rows[0].cut.is_some() {
            // the Brightness screen shows this run, whoever asked for it
            self.assays.b_pick = None;
            self.assays.bright = Some(super::measure_view::BrightReport { rows, left, same, population: path_text(&path_arg(input, "population")?) });
        }
        Ok(t.trim_end().to_string())
    }
}

fn plan(input: &Json) -> R<String> {
    let num = |k: &str| input.get(k).and_then(Json::as_f64);
    let f = num("frequency_pct").ok_or("'frequency_pct' is required: the rare population as % of its parent")?;
    let cv = num("cv_pct").unwrap_or(5.0);
    let parent = num("parent_pct").unwrap_or(100.0);
    let rate = num("events_per_second");
    let a = acquisition(f / 100.0, cv, parent / 100.0, rate, num("window_us"))?;
    let mut t = format!("For a counting CV of {cv} % (Poisson, events = (100 / CV)^2): {} events of the population, so {} of its parent", whole(a.target), whole(a.parent));
    if parent < 100.0 {
        t.push_str(&format!(" and {} events in all (the parent is {parent} % of them)", whole(a.total)));
    }
    t.push('.');
    if let (Some(s), Some(r)) = (a.seconds, rate) {
        t.push_str(&format!(" At {r} events/s: {}.", duration(s)));
    }
    if let Some(c) = a.coincident {
        t.push_str(&format!(" About {:.1} % of events have another one within the window given.", 100.0 * c));
    }
    t.push_str(" This is counting error only: background in an unstained or FMO tube sets its own limit (detection_limits).");
    Ok(t)
}
