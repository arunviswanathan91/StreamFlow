//! Plate view: the samples of a 96-well (or 384-well) plate laid out as the plate, each well coloured by one
//! statistic of one population (a heat map per well), as plate-based cytometry software shows a run. A sample's
//! well comes from its `$WELLID` keyword (FCS 3.1; also `WELL ID` / `WELL_ID` / `WELL`), else from a well token in
//! the file name (`..._A01_...`, `H12.fcs`; BD's `Specimen_001_A1_A01_001.fcs` gives A01). Two samples on one well,
//! or a well outside the plate, are reported, never silently dropped.

use crate::figure::{Align, Figure, Item, Stroke, Text, VAlign};
use crate::session::Session;
use sf_gating::GateTree;

/// What each well shows.
#[derive(Debug, Clone, PartialEq)]
pub enum PlateMetric {
    Count,
    PercentParent,
    PercentTotal,
    Median(String),
    Mean(String),
}

impl PlateMetric {
    pub fn label(&self, session: &Session) -> String {
        match self {
            PlateMetric::Count => "events".into(),
            PlateMetric::PercentParent => "% of parent".into(),
            PlateMetric::PercentTotal => "% of all events".into(),
            PlateMetric::Median(c) => format!("median {}", session.channel_label(c)),
            PlateMetric::Mean(c) => format!("mean {}", session.channel_label(c)),
        }
    }

    /// The name of the value as a heading: "Event count", "% of parent", "Median FSC-A".
    pub fn heading(&self, session: &Session) -> String {
        match self {
            PlateMetric::Count => "Event count".into(),
            PlateMetric::Median(c) => format!("Median {}", session.channel_label(c)),
            PlateMetric::Mean(c) => format!("Mean {}", session.channel_label(c)),
            _ => self.label(session),
        }
    }

    /// A well's value as text: counts and large values with thousands separators ("400,407"), percentages to one
    /// decimal, small medians and means to two.
    pub fn format(&self, v: f64) -> String {
        match self {
            PlateMetric::Count => group_digits(v, 0),
            PlateMetric::PercentParent | PlateMetric::PercentTotal => group_digits(v, 1),
            PlateMetric::Median(_) | PlateMetric::Mean(_) => group_digits(v, if v.abs() >= 100.0 { 0 } else { 2 }),
        }
    }
}

/// The plate's title: what each well shows, then the population ("Event count · All Events").
pub fn plate_title(heading: &str, path: &[String]) -> String {
    format!("{heading} · {}", crate::stats_table::pop_label(path))
}

/// `v` with `decimals` places and a comma between thousands: 400407 -> "400,407", -1234.5 (1) -> "-1,234.5".
pub fn group_digits(v: f64, decimals: usize) -> String {
    if !v.is_finite() {
        return "n/a".into();
    }
    let s = format!("{:.*}", decimals, v.abs());
    let (int, frac) = s.split_once('.').map_or((s.as_str(), None), |(a, b)| (a, Some(b)));
    let mut out = String::new();
    if v < 0.0 && s.chars().any(|c| c.is_ascii_digit() && c != '0') {
        out.push('-');
    }
    for (i, c) in int.chars().enumerate() {
        if i > 0 && (int.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    if let Some(f) = frac {
        out.push('.');
        out.push_str(f);
    }
    out
}

/// Viridis (Smith and van der Walt, matplotlib 2015; CC0): a sequential scale that is perceptually uniform, so equal
/// steps in value look like equal steps in colour, and that stays ordered in grey and for colour-blind readers. A
/// rainbow puts most of its visible change in a few narrow bands and leaves wide stretches of values looking alike.
/// Eleven samples of the scale, interpolated linearly; `t` in `[0, 1]` runs from dark purple to yellow.
pub fn viridis(t: f64) -> [u8; 3] {
    const STOPS: [[u8; 3]; 11] = [
        [0x44, 0x01, 0x54],
        [0x48, 0x24, 0x75],
        [0x41, 0x44, 0x87],
        [0x35, 0x5f, 0x8d],
        [0x2a, 0x78, 0x8e],
        [0x21, 0x91, 0x8c],
        [0x22, 0xa8, 0x84],
        [0x44, 0xbf, 0x70],
        [0x7a, 0xd1, 0x51],
        [0xbd, 0xdf, 0x26],
        [0xfd, 0xe7, 0x25],
    ];
    let t = if t.is_finite() { t.clamp(0.0, 1.0) } else { 0.0 };
    let x = t * (STOPS.len() - 1) as f64;
    let i = (x.floor() as usize).min(STOPS.len() - 2);
    let f = x - i as f64;
    let (a, b) = (STOPS[i], STOPS[i + 1]);
    [0, 1, 2].map(|k| (a[k] as f64 + f * (b[k] as f64 - a[k] as f64)).round() as u8)
}

/// Black or white, whichever reads better on `rgb` (for a value printed inside a well).
pub fn ink_on(rgb: [u8; 3]) -> [u8; 3] {
    let lum = 0.2126 * rgb[0] as f64 + 0.7152 * rgb[1] as f64 + 0.0722 * rgb[2] as f64;
    if lum > 128.0 {
        [0, 0, 0]
    } else {
        [255, 255, 255]
    }
}

/// Round tick values for a scale from `lo` to `hi`, with the step: the smallest step of 1, 2 or 5 times a power
/// of ten that puts at most `target` ticks inside the range. A scale of one value has that one tick.
pub fn nice_ticks(lo: f64, hi: f64, target: usize) -> (Vec<f64>, f64) {
    if !(lo.is_finite() && hi.is_finite()) {
        return (vec![], 1.0);
    }
    // (closer together than numbers of this size can be told apart: no steps between them either)
    if hi <= lo || !(hi - lo).is_finite() || hi - lo <= (lo.abs().max(hi.abs()) * 1e-12).max(1e-300) {
        return (vec![lo], 1.0);
    }
    let target = target.max(1) as f64;
    let raw = (hi - lo) / target;
    // m * 10^e, dividing for negative e so that 0.2 is exactly 2 / 10
    let candidate = |m: f64, e: i32| if e >= 0 { m * 10f64.powi(e) } else { m / 10f64.powi(-e) };
    let count = |s: f64| (hi / s + 1e-9).floor() - (lo / s - 1e-9).ceil() + 1.0;
    let e0 = raw.log10().floor() as i32 - 1;
    let step = (e0..e0 + 3)
        .flat_map(|e| [1.0, 2.0, 5.0].map(|m| candidate(m, e)))
        .find(|s| count(*s) <= target)
        .unwrap_or_else(|| candidate(1.0, e0 + 3));
    let mut ticks = Vec::new();
    let mut k = (lo / step).ceil();
    while k * step <= hi + step * 1e-9 {
        ticks.push(k * step);
        k += 1.0;
    }
    (ticks, step)
}

/// A tick value as text: as many decimals as the step needs, thousands separated.
pub fn fmt_tick(v: f64, step: f64) -> String {
    let decimals = if step >= 1.0 { 0 } else { (-step.log10()).ceil().clamp(0.0, 17.0) as usize };
    group_digits(v, decimals)
}

/// The name of well `(row, col)`, zero-padded as plate files name them: "A01", "H12", "P24".
pub fn well_name(rows_cols: (usize, usize)) -> String {
    format!("{}{:02}", (b'A' + rows_cols.0 as u8) as char, rows_cols.1 + 1)
}

/// A plate with a value per well.
#[derive(Debug, Clone, PartialEq)]
pub struct PlateMap {
    pub rows: usize,
    pub cols: usize,
    /// `rows * cols`, row-major: `(sample, value)`; the value is `None` when the sample lacks the population.
    pub wells: Vec<Option<(usize, Option<f64>)>>,
    /// Samples with no well, and other things worth saying.
    pub notes: Vec<String>,
    /// Samples with no well (no well keyword, no padded well in the name, or a well beyond the plate).
    pub unplaced: Vec<usize>,
    /// Wells claimed by more than one sample: `(well index, every sample claiming it)`; the first is shown.
    pub shared: Vec<(usize, Vec<usize>)>,
    /// Samples placed but without the population (their well is grey).
    pub missing: Vec<usize>,
    /// The name of every sample laid out, by sample index.
    pub names: std::collections::BTreeMap<usize, String>,
}

/// `A1`, `a01`, `H 12`, `P-24` -> `(row, col)` from 0.
pub fn parse_well(s: &str) -> Option<(usize, usize)> {
    let t: String = s.chars().filter(|c| !c.is_whitespace() && *c != '-' && *c != '_').collect();
    let mut ch = t.chars();
    let r = ch.next()?.to_ascii_uppercase();
    if !r.is_ascii_uppercase() || r > 'P' {
        return None;
    }
    let digits: String = ch.collect();
    if digits.is_empty() || digits.len() > 2 || !digits.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let c: usize = digits.parse().ok()?;
    (1..=24).contains(&c).then_some(((r as u8 - b'A') as usize, c - 1))
}

/// The well of a sample: keyword first, then the last well-shaped token of the file name. In a name only a
/// zero-padded well (A01, H12) counts: an unpadded one ("G1" of a tube named "G1-1", "P3" of "FOX P3 BV421") is far
/// more often a group or a marker than a well, and BD's plate names carry the padded form ("_A1_A01_") anyway.
pub fn well_of(name: &str, keywords: &std::collections::HashMap<String, String>) -> Option<(usize, usize)> {
    for key in ["$WELLID", "WELLID", "WELL ID", "WELL_ID", "WELL"] {
        if let Some(v) = keywords.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v) {
            if let Some(w) = parse_well(v) {
                return Some(w);
            }
        }
    }
    let stem = name.trim_end_matches(".fcs").trim_end_matches(".FCS");
    stem.split(|c: char| !c.is_ascii_alphanumeric()).filter(|t| t.len() == 3 && t.as_bytes()[1].is_ascii_digit()).filter_map(parse_well).last()
}

/// The value of `metric` for population `path` of sample `si`.
fn value(session: &mut Session, si: usize, path: &[String], metric: &PlateMetric) -> Option<f64> {
    let refs: Vec<&str> = path.iter().map(String::as_str).collect();
    let node = if refs.is_empty() { GateTree::ROOT } else { session.tree(si).find(&refs)? };
    let n = session.count(si, node);
    Some(match metric {
        PlateMetric::Count => n as f64,
        PlateMetric::PercentParent => {
            let p = session.tree(si).parent(node).ok().flatten().map_or(session.sample(si).n_events, |q| session.count(si, q));
            100.0 * n as f64 / p.max(1) as f64
        }
        PlateMetric::PercentTotal => 100.0 * n as f64 / session.sample(si).n_events.max(1) as f64,
        PlateMetric::Median(c) | PlateMetric::Mean(c) => {
            let v = session.population_values(si, node, c).ok()?;
            let v = sf_core::stats::finite(&v);
            if v.is_empty() {
                return None;
            }
            if matches!(metric, PlateMetric::Median(_)) {
                sf_core::stats::median(&v)
            } else {
                v.iter().sum::<f64>() / v.len() as f64
            }
        }
    })
}

/// Lay the samples on the plate: 96 wells (8 x 12) unless a well beyond H or 12 is seen, then 384 (16 x 24).
pub fn plate_map(session: &mut Session, samples: &[usize], path: &[String], metric: &PlateMetric) -> PlateMap {
    plate_map_sized(session, samples, path, metric, false)
}

/// The same; with `at_least_384` the plate is a 384-well plate even when every well fits on 96.
pub fn plate_map_sized(session: &mut Session, samples: &[usize], path: &[String], metric: &PlateMetric, at_least_384: bool) -> PlateMap {
    let mut placed: Vec<(usize, (usize, usize))> = Vec::new();
    let mut notes = Vec::new();
    let mut unplaced = Vec::new();
    let mut names = std::collections::BTreeMap::new();
    for &si in samples {
        let s = session.sample(si);
        names.insert(si, s.name.clone());
        match well_of(&s.name, &s.keywords) {
            Some(w) => placed.push((si, w)),
            None => {
                notes.push(format!("{}: no well ($WELLID keyword or a well like A01 in the name)", s.name));
                unplaced.push(si);
            }
        }
    }
    let big = at_least_384 || placed.iter().any(|(_, (r, c))| *r >= 8 || *c >= 12);
    let (rows, cols) = if big { (16, 24) } else { (8, 12) };
    let mut wells: Vec<Option<(usize, Option<f64>)>> = vec![None; rows * cols];
    let mut shared: Vec<(usize, Vec<usize>)> = Vec::new();
    let mut missing = Vec::new();
    for (si, (r, c)) in placed {
        let k = r * cols + c;
        if let Some((other, _)) = wells[k] {
            let name = |i: usize| session.sample(i).name.clone();
            notes.push(format!("{}: {} and {} share the well; the first is shown", well_name((r, c)), name(other), name(si)));
            match shared.iter_mut().find(|(w, _)| *w == k) {
                Some((_, v)) => v.push(si),
                None => shared.push((k, vec![other, si])),
            }
            continue;
        }
        let v = value(session, si, path, metric);
        if v.is_none() {
            notes.push(format!("{}: no population {} (or no events in it)", session.sample(si).name, crate::stats_table::pop_label(path)));
            missing.push(si);
        }
        wells[k] = Some((si, v));
    }
    PlateMap { rows, cols, wells, notes, unplaced, shared, missing, names }
}

impl PlateMap {
    /// The smallest and largest value shown.
    pub fn range(&self) -> Option<(f64, f64)> {
        let v: Vec<f64> = self.wells.iter().flatten().filter_map(|w| w.1).filter(|v| v.is_finite()).collect();
        if v.is_empty() {
            return None;
        }
        Some((v.iter().cloned().fold(f64::INFINITY, f64::min), v.iter().cloned().fold(f64::NEG_INFINITY, f64::max)))
    }

    /// Where a value falls on the colour scale, 0..1.
    pub fn t(&self, v: f64) -> f64 {
        match self.range() {
            Some((a, b)) if b > a => ((v - a) / (b - a)).clamp(0.0, 1.0),
            _ => 0.5,
        }
    }

    /// The plate as text, one row per plate row (tab-separated; '.' = no sample, 'n/a' = no value).
    pub fn to_text(&self, fmt: impl Fn(f64) -> String) -> String {
        let mut out = String::from("\t");
        out.push_str(&(1..=self.cols).map(|c| c.to_string()).collect::<Vec<_>>().join("\t"));
        out.push('\n');
        for r in 0..self.rows {
            out.push_str(&crate::index_sort::row_label(r));
            for c in 0..self.cols {
                out.push('\t');
                out.push_str(&match self.wells[r * self.cols + c] {
                    None => ".".into(),
                    Some((_, None)) => "n/a".into(),
                    Some((_, Some(v))) => fmt(v),
                });
            }
            out.push('\n');
        }
        out
    }

    /// Samples placed on the plate.
    pub fn placed(&self) -> usize {
        self.wells.iter().flatten().count()
    }

    /// "96 wells · 21 samples placed", with what could not be placed.
    pub fn header(&self) -> String {
        let n = self.placed();
        let mut h = format!("{} wells · {n} sample{} placed", self.rows * self.cols, if n == 1 { "" } else { "s" });
        if !self.unplaced.is_empty() {
            h.push_str(&format!(" · {} with no well", self.unplaced.len()));
        }
        if !self.shared.is_empty() {
            h.push_str(&format!(" · {} well{} claimed twice", self.shared.len(), if self.shared.len() == 1 { "" } else { "s" }));
        }
        h
    }

    /// The placement problems as plain sentences, for the list under the plate: wells claimed by more than one
    /// sample, then samples with no well.
    pub fn problems(&self) -> Vec<String> {
        let name = |i: &usize| self.names.get(i).cloned().unwrap_or_else(|| format!("sample {i}"));
        let mut out: Vec<String> = self
            .shared
            .iter()
            .map(|(k, v)| {
                let others: Vec<String> = v[1..].iter().map(name).collect();
                format!("{}: claimed by {} and {}; {} is shown", well_name((k / self.cols, k % self.cols)), name(&v[0]), others.join(" and "), name(&v[0]))
            })
            .collect();
        out.extend(self.unplaced.iter().map(|i| format!("No well: {}", name(i))));
        out
    }

    /// The plate as a figure in points: a circle per well filled from the viridis scale (outlined when empty, grey
    /// when the sample lacks the population), row letters and column numbers, the colour scale beside the plate with
    /// round ticks, and the placement problems listed under it. With `values`, each well also prints its value when
    /// the well is wide enough to hold it.
    pub fn figure(&self, title: &str, fmt: impl Fn(f64) -> String, values: bool) -> Figure {
        let big = self.cols > 12;
        let cell: f32 = if self.cols > 24 { 12.0 } else if big { 20.0 } else { 36.0 };
        let rad = cell * 0.42;
        let (left, top) = (30.0, 58.0);
        let (pw, ph) = (cell * self.cols as f32, cell * self.rows as f32);
        let grey = [110, 110, 110, 255];
        let line = [190, 190, 190, 255];
        let range = self.range();
        let (ticks, step) = range.map_or((vec![], 1.0), |(a, b)| nice_ticks(a, b, 5));
        let tick_w = ticks.iter().map(|t| crate::figure::text_width(&fmt_tick(*t, step), 7.5, false)).fold(0.0f32, f32::max);
        let range_txt = range.map(|(a, b)| if b > a { format!("{} – {}", fmt(a), fmt(b)) } else { fmt(a) });
        let range_w = range_txt.as_ref().map_or(0.0, |t| crate::figure::text_width(t, 7.0, false));
        let (bx, bw) = (left + pw + 22.0, 11.0);
        let problems = self.problems();
        let shown = problems.len().min(8);
        let w = (bx + bw + 6.0 + tick_w).max(bx + range_w).max(left + pw) + 14.0;
        let w = w.max(crate::figure::text_width(title, 11.0, true) + left + 10.0);
        let w = problems.iter().take(shown).map(|p| crate::figure::text_width(p, 7.5, false) + left).fold(w, f32::max);
        let below = if problems.is_empty() { 0.0 } else { 22.0 + 11.0 * (shown + usize::from(problems.len() > shown)) as f32 };
        let h = top + ph + 16.0 + below + 8.0;
        let mut fig = Figure::new(w, h);
        fig.push(Item::Text(Text::new(left - 16.0, 18.0, title, 11.0).align(Align::Left, VAlign::Middle).bold()));
        fig.push(Item::Text(Text::new(left - 16.0, 33.0, self.header(), 8.0).align(Align::Left, VAlign::Middle).color(grey)));
        // the plate: a light outline round the wells, then the labels and the wells
        fig.push(Item::Rect { x: left - 4.0, y: top - 4.0, w: pw + 8.0, h: ph + 8.0, fill: None, stroke: Some(Stroke::new(line, 0.6)) });
        let lab = if big { 6.0 } else { 7.5 };
        for c in 0..self.cols {
            fig.push(Item::Text(Text::new(left + cell * (c as f32 + 0.5), top - 11.0, (c + 1).to_string(), lab).align(Align::Center, VAlign::Middle).color(grey)));
        }
        let shared: Vec<usize> = self.shared.iter().map(|(k, _)| *k).collect();
        for r in 0..self.rows {
            fig.push(Item::Text(Text::new(left - 13.0, top + cell * (r as f32 + 0.5), crate::index_sort::row_label(r), lab).align(Align::Center, VAlign::Middle).color(grey)));
            for c in 0..self.cols {
                let k = r * self.cols + c;
                let (cx, cy) = (left + cell * (c as f32 + 0.5), top + cell * (r as f32 + 0.5));
                let pts: Vec<(f32, f32)> = (0..48).map(|i| {
                    let a = i as f32 / 48.0 * std::f32::consts::TAU;
                    (cx + rad * a.cos(), cy + rad * a.sin())
                }).collect();
                let (fill, label) = match self.wells[k] {
                    None => (None, None),
                    Some((_, None)) => (Some([215, 215, 215]), None),
                    Some((_, Some(v))) => (Some(viridis(self.t(v))), Some(fmt(v))),
                };
                let stroke = if shared.contains(&k) { Stroke::new([214, 110, 0, 255], 1.6) } else if fill.is_some() { Stroke::new([255, 255, 255, 255], 0.4) } else { Stroke::new(line, 0.7) };
                fig.push(Item::Poly { pts, closed: true, fill: fill.map(|[a, b, c]| [a, b, c, 255]), stroke: Some(stroke) });
                if let (true, Some(t), Some(rgb)) = (values, label, fill) {
                    let size = (cell * 0.2).min(7.0);
                    if crate::figure::text_width(&t, size, false) <= 2.0 * rad * 0.88 && size >= 4.5 {
                        let [a, b, c] = ink_on(rgb);
                        fig.push(Item::Text(Text::new(cx, cy, t, size).align(Align::Center, VAlign::Middle).color([a, b, c, 255])));
                    }
                }
            }
        }
        // the colour scale beside the plate: high at the top, round ticks, the range shown under it
        if let Some((a, b)) = range {
            let (by, bh) = (top, ph);
            let strips = 96;
            for i in 0..strips {
                let t = 1.0 - (i as f64 + 0.5) / strips as f64;
                let [r8, g8, b8] = viridis(t);
                let y0 = by + bh * i as f32 / strips as f32;
                fig.push(Item::Rect { x: bx, y: y0, w: bw, h: bh / strips as f32 + 0.35, fill: Some([r8, g8, b8, 255]), stroke: None });
            }
            fig.push(Item::Rect { x: bx, y: by, w: bw, h: bh, fill: None, stroke: Some(Stroke::new(line, 0.5)) });
            for tv in &ticks {
                let f = if b > a { ((tv - a) / (b - a)) as f32 } else { 0.5 };
                let y = by + bh * (1.0 - f);
                fig.push(Item::Line { a: (bx + bw, y), b: (bx + bw + 3.0, y), stroke: Stroke::new(grey, 0.6) });
                fig.push(Item::Text(Text::new(bx + bw + 5.0, y, fmt_tick(*tv, step), 7.5).align(Align::Left, VAlign::Middle).color([60, 60, 60, 255])));
            }
            if let Some(t) = range_txt {
                fig.push(Item::Text(Text::new(bx, by + bh + 12.0, t, 7.0).align(Align::Left, VAlign::Middle).color(grey)));
            }
        }
        // what could not be placed, listed plainly
        if !problems.is_empty() {
            let y0 = top + ph + 26.0;
            fig.push(Item::Text(Text::new(left - 16.0, y0, "Placement problems", 8.0).align(Align::Left, VAlign::Middle).bold().color([150, 75, 0, 255])));
            for (i, p) in problems.iter().take(shown).enumerate() {
                fig.push(Item::Text(Text::new(left - 16.0, y0 + 11.0 * (i + 1) as f32, p.clone(), 7.5).align(Align::Left, VAlign::Middle).color([60, 60, 60, 255])));
            }
            if problems.len() > shown {
                fig.push(Item::Text(Text::new(left - 16.0, y0 + 11.0 * (shown + 1) as f32, format!("and {} more", problems.len() - shown), 7.5).align(Align::Left, VAlign::Middle).color(grey)));
            }
        }
        fig
    }
}

/// The caption of a plate of sorted cells: its wells hold cells, not samples.
pub fn caption_cells(fig: &mut Figure, map: &PlateMap) {
    let n = map.wells.iter().flatten().count();
    let was = map.header();
    for i in fig.items.iter_mut() {
        if let Item::Text(t) = i {
            if t.text == was {
                t.text = format!("{} wells · {n} with a sorted cell", map.rows * map.cols);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ticks_end_for_every_pair_of_numbers() {
        for (lo, hi) in [(1e17, 1e17 + 16.0), (-1e308, 1e308), (0.0, 5e-324), (1.0, 1.0 + 1e-15)] {
            let (t, step) = nice_ticks(lo, hi, 5);
            assert!(t.len() <= 6, "{lo} {hi}: {t:?}");
            assert!(fmt_tick(t[0], step).len() < 450);
        }
        assert!(fmt_tick(0.5, 1e-300).len() < 30);
    }
    use crate::sample::LoadedSample;
    use std::collections::HashMap;

    #[test]
    fn wells_are_read_from_keywords_and_file_names() {
        let none = HashMap::new();
        assert_eq!(parse_well("A1"), Some((0, 0)));
        assert_eq!(parse_well("h12"), Some((7, 11)));
        assert_eq!(parse_well("P-24"), Some((15, 23)));
        assert_eq!(parse_well("A25"), None);
        assert_eq!(parse_well("Q1"), None);
        assert_eq!(parse_well("CD4"), None, "a marker name with 1 digit is not a well beyond P: C is a row, but D4 is not a number");
        assert_eq!(well_of("Specimen_001_A1_A01_001.fcs", &none), Some((0, 0)));
        assert_eq!(well_of("Specimen_001_B3_B03_017.fcs", &none), Some((1, 2)));
        assert_eq!(well_of("plate1 H12.fcs", &none), Some((7, 11)));
        assert_eq!(well_of("unstained.fcs", &none), None);
        // tubes, not a plate (Treg-exp01): group names and marker names are not wells
        assert_eq!(well_of("TREG_G1-1_014.fcs", &none), None, "G1 is the group");
        assert_eq!(well_of("TREG_G2-4_019.fcs", &none), None);
        assert_eq!(well_of("TREG_FOX P3 BV421_004.fcs", &none), None, "P3 is FoxP3");
        assert_eq!(well_of("TREG_G1-1_014_C01.fcs", &none), Some((2, 0)), "a padded well still counts");
        let kw: HashMap<String, String> = [("$WELLID".to_string(), "C07".to_string())].into_iter().collect();
        assert_eq!(well_of("Specimen_001_A1_A01_001.fcs", &kw), Some((2, 6)), "the keyword wins over the name");
    }

    #[test]
    fn numbers_get_thousands_separators_and_the_scale_is_viridis_with_round_ticks() {
        assert_eq!(group_digits(400407.0, 0), "400,407");
        assert_eq!(group_digits(92550.4, 0), "92,550");
        assert_eq!(group_digits(-1234.5, 1), "-1,234.5");
        assert_eq!(group_digits(-0.001, 1), "0.0", "no negative zero");
        assert_eq!(group_digits(999.0, 0), "999");
        assert_eq!(PlateMetric::Count.format(3266468.0), "3,266,468");
        assert_eq!(PlateMetric::PercentParent.format(12.345), "12.3");
        assert_eq!(PlateMetric::Median("FSC-A".into()).format(17024.4), "17,024");
        assert_eq!(PlateMetric::Median("FSC-A".into()).format(99.5), "99.50");
        assert_eq!(plate_title("Event count", &[]), "Event count · All Events");
        assert_eq!(well_name((2, 1)), "C02");
        // viridis: dark purple to yellow, lightness rising all the way (a rainbow's does not)
        assert_eq!(viridis(0.0), [0x44, 0x01, 0x54]);
        assert_eq!(viridis(1.0), [0xfd, 0xe7, 0x25]);
        assert_eq!(viridis(0.5), [0x21, 0x91, 0x8c]);
        let lum = |c: [u8; 3]| 0.2126 * c[0] as f64 + 0.7152 * c[1] as f64 + 0.0722 * c[2] as f64;
        let l: Vec<f64> = (0..=50).map(|i| lum(viridis(i as f64 / 50.0))).collect();
        assert!(l.windows(2).all(|w| w[1] > w[0]), "{l:?}");
        assert_eq!(ink_on(viridis(0.0)), [255, 255, 255]);
        assert_eq!(ink_on(viridis(1.0)), [0, 0, 0]);
        // ticks: round steps inside the range
        let (t, step) = nice_ticks(92550.0, 400407.0, 5);
        assert_eq!((t.clone(), step), (vec![100000.0, 200000.0, 300000.0, 400000.0], 100000.0));
        assert_eq!(t.iter().map(|v| fmt_tick(*v, step)).collect::<Vec<_>>(), vec!["100,000", "200,000", "300,000", "400,000"]);
        let (t, step) = nice_ticks(0.12, 0.93, 4);
        assert_eq!(step, 0.2);
        assert_eq!(t.iter().map(|v| fmt_tick(*v, step)).collect::<Vec<_>>(), vec!["0.2", "0.4", "0.6", "0.8"]);
        assert_eq!(nice_ticks(5.0, 5.0, 5).0, vec![5.0]);
    }

    #[test]
    fn the_export_picture_has_the_clean_title_separated_numbers_and_no_rainbow() {
        let mut s = Session::new();
        for (name, n) in [("p_A01.fcs", 92_550usize), ("p_C02.fcs", 400_407), ("p_D04.fcs", 170_652)] {
            let ev: Vec<f32> = (0..n).flat_map(|i| [(i % 1000) as f32, 1.0]).collect();
            s.add_sample(LoadedSample::synthetic(name, &["FSC-A", "SSC-A"], vec![1024.0; 2], ev));
        }
        let m = plate_map(&mut s, &[0, 1, 2], &[], &PlateMetric::Count);
        let title = plate_title(&PlateMetric::Count.heading(&s), &[]);
        let fig = m.figure(&title, |v| PlateMetric::Count.format(v), true);
        let texts = fig.texts();
        assert_eq!(texts[0], "Event count · All Events");
        assert_eq!(texts[1], "96 wells · 3 samples placed");
        for want in ["100,000", "400,000", "92,550 – 400,407", "400,407"] {
            assert!(texts.iter().any(|t| t == want), "{want} in {texts:?}");
        }
        assert!(!texts.iter().any(|t| t.contains("400407") || t.contains('—') || t.contains("(s)")), "{texts:?}");
        // every coloured well and every strip of the scale is a viridis colour; none is the rainbow's red
        let fills: Vec<[u8; 4]> = fig.items.iter().filter_map(|i| match i {
            Item::Poly { fill: Some(f), .. } | Item::Rect { fill: Some(f), .. } => Some(*f),
            _ => None,
        }).collect();
        assert!(fills.contains(&[0x44, 0x01, 0x54, 255]) && fills.contains(&[0xfd, 0xe7, 0x25, 255]), "the lowest well is dark purple, the highest yellow");
        assert!(!fills.iter().any(|f| f[..3] == crate::density::pseudocolor(1.0)), "no pseudocolour red");
        assert!(!fig.items.iter().any(|i| matches!(i, Item::Image { .. })), "the scale is vector strips, not a bitmap");
        // the picture is written as SVG and PNG
        assert!(sf_core::xml::parse(&crate::figure::to_svg(&fig)).is_ok());
        let png = crate::raster::to_png(&crate::raster::rasterize(&fig, 110.0, false).unwrap(), 110.0).unwrap();
        assert!(png.starts_with(b"\x89PNG"));
        // a 384-well plate when asked, even with every well on 96
        let big = plate_map_sized(&mut s, &[0, 1, 2], &[], &PlateMetric::Count, true);
        assert_eq!((big.rows, big.cols, big.wells[24 + 1].map(|w| w.0)), (16, 24, None));
        assert_eq!(big.wells[2 * 24 + 1].map(|w| w.0), Some(1));
        assert!(big.header().starts_with("384 wells · 3 samples placed"));
    }

    #[test]
    fn a_plate_map_puts_each_sample_in_its_well_with_its_value() {
        let mut s = Session::new();
        for (name, n) in [("x_A01.fcs", 100usize), ("x_A02.fcs", 300), ("x_H12.fcs", 50), ("x_A01_again.fcs", 10), ("blank.fcs", 5)] {
            let ev: Vec<f32> = (0..n).flat_map(|i| [i as f32, 1.0]).collect();
            s.add_sample(LoadedSample::synthetic(name, &["FSC-A", "SSC-A"], vec![1024.0; 2], ev));
        }
        let all: Vec<usize> = (0..5).collect();
        let m = plate_map(&mut s, &all, &[], &PlateMetric::Count);
        assert_eq!((m.rows, m.cols), (8, 12));
        assert_eq!(m.wells[0], Some((0, Some(100.0))));
        assert_eq!(m.wells[1], Some((1, Some(300.0))));
        assert_eq!(m.wells[7 * 12 + 11], Some((2, Some(50.0))));
        assert_eq!(m.wells.iter().flatten().count(), 3);
        assert!(m.notes.iter().any(|n| n.contains("share the well")) && m.notes.iter().any(|n| n.starts_with("blank.fcs")), "{:?}", m.notes);
        assert_eq!(m.range(), Some((50.0, 300.0)));
        assert_eq!(m.t(300.0), 1.0);
        let med = plate_map(&mut s, &all, &[], &PlateMetric::Median("FSC-A".into()));
        assert_eq!(med.wells[1], Some((1, Some(149.5))));
        let txt = m.to_text(|v| format!("{v:.0}"));
        assert!(txt.lines().nth(1).unwrap().starts_with("A\t100\t300\t."), "{txt}");
        let fig = m.figure("Event count · All Events", |v| PlateMetric::Count.format(v), true);
        let texts = fig.texts();
        assert!(texts.contains(&"H".to_string()) && texts.contains(&"300".to_string()), "{texts:?}");
        assert!(texts.contains(&"96 wells · 3 samples placed · 1 with no well · 1 well claimed twice".to_string()), "{texts:?}");
        assert_eq!(m.problems(), vec!["A01: claimed by x_A01.fcs and x_A01_again.fcs; x_A01.fcs is shown".to_string(), "No well: blank.fcs".to_string()]);
        assert!(texts.contains(&"Placement problems".to_string()) && texts.contains(&"No well: blank.fcs".to_string()), "the problems are listed under the plate");
        assert_eq!((m.unplaced.clone(), m.shared.clone(), m.missing.clone()), (vec![4], vec![(0, vec![0, 3])], vec![]));
        // a well beyond row H makes it a 384-well plate
        s.add_sample(LoadedSample::synthetic("x_P24.fcs", &["FSC-A", "SSC-A"], vec![1024.0; 2], vec![1.0, 1.0]));
        let big = plate_map(&mut s, &[0, 5], &[], &PlateMetric::PercentTotal);
        assert_eq!((big.rows, big.cols), (16, 24));
        assert_eq!(big.wells[15 * 24 + 23], Some((5, Some(100.0))));
    }
}
