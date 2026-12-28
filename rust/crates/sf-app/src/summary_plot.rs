//! Summary graphs of one statistic per sample, grouped — the figures that go next to the dot plots in a paper:
//!
//! * **bar**: mean ± SD (or SEM) with every sample's point on it;
//! * **box**: median, quartiles (type-7), whiskers to the furthest point within 1.5 × IQR, every point;
//! * **dot**: every point with the median as a line (the honest graph for n = 3–6);
//! * **paired**: every subject's values joined across the groups (before / after, baseline / 60 / 120 min);
//! * **stacked**: composition — several populations per group as stacked bars of their means (live / early /
//!   late / necrotic; lymphocytes / monocytes / granulocytes).
//!
//! Pure: values in, a [`Figure`] out (PNG, SVG or PDF through the figure module). Points are spread sideways by a
//! fixed pattern, never at random, so the same data always gives the same picture.

use crate::figure::{Align, Figure, Item, Stroke, Text, VAlign, BLACK};
use sf_core::stats;

/// Colour-blind-safe group colours (Tableau 10).
pub const COLOURS: [[u8; 3]; 10] = [[0x4E, 0x79, 0xA7], [0xF2, 0x8E, 0x2B], [0x59, 0xA1, 0x4F], [0xE1, 0x57, 0x59], [0x76, 0xB7, 0xB2], [0xED, 0xC9, 0x48], [0xB0, 0x7A, 0xA1], [0xFF, 0x9D, 0xA7], [0x9C, 0x75, 0x5F], [0xBA, 0xB0, 0xAC]];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Bar,
    Box,
    Dot,
    Paired,
    Stacked,
    /// The cells of each group as a shape, a point per sample ([`violin`]).
    Violin,
}

impl Kind {
    pub fn parse(s: &str) -> Option<Kind> {
        Some(match s.to_ascii_lowercase().as_str() {
            "bar" | "bars" | "column" => Kind::Bar,
            "box" | "boxplot" | "box_plot" => Kind::Box,
            "dot" | "dots" | "scatter" | "scatter_bar" | "strip" => Kind::Dot,
            "paired" | "lines" | "before_after" => Kind::Paired,
            "stacked" | "composition" => Kind::Stacked,
            "violin" => Kind::Violin,
            _ => return None,
        })
    }
    pub fn label(self) -> &'static str {
        match self {
            Kind::Bar => "bar",
            Kind::Box => "box",
            Kind::Dot => "dot",
            Kind::Paired => "paired",
            Kind::Stacked => "stacked",
            Kind::Violin => "violin",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorBar {
    Sd,
    Sem,
}

/// One group: its name and each sample's (label, value). A missing value is left out of the group.
#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub name: String,
    pub values: Vec<(String, f64)>,
}

/// Mean, SD (sample, n − 1), SEM, median, quartiles, n of a group's finite values.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Summary {
    pub n: usize,
    pub mean: f64,
    pub sd: f64,
    pub sem: f64,
    pub median: f64,
    pub q1: f64,
    pub q3: f64,
    pub lo_whisker: f64,
    pub hi_whisker: f64,
}

pub fn summarise(v: &[f64]) -> Option<Summary> {
    let v: Vec<f64> = v.iter().copied().filter(|x| x.is_finite()).collect();
    if v.is_empty() {
        return None;
    }
    let n = v.len();
    let mean = v.iter().sum::<f64>() / n as f64;
    // error bars describe the spread of replicates: the SAMPLE standard deviation (n − 1)
    let sd = if n > 1 { (v.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (n - 1) as f64).sqrt() } else { 0.0 };
    let (q1, median, q3) = (stats::percentile(&v, 25.0), stats::median(&v), stats::percentile(&v, 75.0));
    let iqr = q3 - q1;
    let lo_whisker = v.iter().copied().filter(|&x| x >= q1 - 1.5 * iqr).fold(f64::INFINITY, f64::min);
    let hi_whisker = v.iter().copied().filter(|&x| x <= q3 + 1.5 * iqr).fold(f64::NEG_INFINITY, f64::max);
    Some(Summary { n, mean, sd, sem: sd / (n as f64).sqrt(), median, q1, q3, lo_whisker, hi_whisker })
}

/// What to draw.
#[derive(Debug, Clone)]
pub struct Spec {
    pub title: String,
    pub y_label: String,
    pub kind: Kind,
    pub error: ErrorBar,
    pub groups: Vec<Group>,
    /// Stacked only: the parts (populations) and, per group, each part's mean (same order as `groups`).
    pub parts: Vec<(String, Vec<f64>)>,
    /// A line under the title, e.g. the test and its p-value.
    pub note: Option<String>,
}

/// Round axis ticks (1, 2 or 5 × 10^k) covering `lo..hi`.
pub fn nice_ticks(lo: f64, hi: f64) -> Vec<f64> {
    let span = (hi - lo).max(1e-12);
    let raw = span / 5.0;
    let mag = 10f64.powf(raw.log10().floor());
    let step = [1.0, 2.0, 5.0, 10.0].iter().map(|m| m * mag).find(|s| span / s <= 6.0).unwrap_or(10.0 * mag);
    let first = (lo / step).ceil() * step;
    let mut t = Vec::new();
    let mut x = first;
    while x <= hi + step * 1e-9 && t.len() < 20 {
        t.push(if x.abs() < step * 1e-9 { 0.0 } else { x });
        x += step;
    }
    t
}

fn fmt_tick(v: f64) -> String {
    let a = v.abs();
    if a >= 10_000.0 {
        format!("{:.0}k", v / 1000.0)
    } else if a >= 100.0 || v == v.round() {
        format!("{v:.0}")
    } else if a >= 1.0 {
        format!("{v:.1}")
    } else {
        format!("{v:.2}")
    }
}

/// A fixed sideways spread for point `i` of `n` in a column of width `w` (no randomness: the same data, the same picture).
fn jitter(i: usize, n: usize, w: f32) -> f32 {
    if n <= 1 {
        return 0.0;
    }
    let golden = (i as f32 * 0.618_034) % 1.0;
    (golden - 0.5) * w
}

/// What a violin adds: every group's cells on the plotted axis (as `spec.groups` holds the samples' medians), and that
/// axis's ticks (position, label).
pub struct Cells {
    pub values: Vec<Vec<f64>>,
    pub ticks: Vec<(f64, String)>,
}

pub fn figure(spec: &Spec) -> Figure {
    draw(spec, None)
}

/// The cells of each group as a mirrored density, its quartiles as a thin box, and each sample's median as a point: the
/// points, not the cells, are what a test between groups compares.
pub fn violin(spec: &Spec, cells: &Cells) -> Figure {
    draw(spec, Some(cells))
}

/// Density of `v` on `n` even steps of its 0.1-99.9 % range, the highest at 1: `(value, density)`.
fn density(v: &[f64], n: usize) -> Vec<(f64, f64)> {
    let (lo, hi) = (stats::percentile(v, 0.1), stats::percentile(v, 99.9));
    if !(hi > lo) {
        return Vec::new();
    }
    let mut h = vec![0.0f64; n];
    v.iter().filter(|x| **x >= lo && **x <= hi).for_each(|x| h[(((x - lo) / (hi - lo) * n as f64) as usize).min(n - 1)] += 1.0);
    // Silverman's width in steps, at least one
    let sd = (stats::sd(v).min((stats::percentile(v, 75.0) - stats::percentile(v, 25.0)) / 1.34) * 0.9 * (v.len() as f64).powf(-0.2) / (hi - lo) * n as f64).max(1.0);
    let s: Vec<f64> = (0..n).map(|i| (0..n).map(|j| h[j] * (-0.5 * ((i as f64 - j as f64) / sd).powi(2)).exp()).sum()).collect();
    let top = s.iter().copied().fold(0.0, f64::max);
    s.iter().enumerate().map(|(i, d)| (lo + (i as f64 + 0.5) / n as f64 * (hi - lo), d / top)).collect()
}

fn draw(spec: &Spec, cells: Option<&Cells>) -> Figure {
    let shapes: Vec<Vec<(f64, f64)>> = cells.map_or_else(Vec::new, |c| c.values.iter().map(|v| density(v, 96)).collect());
    let k = spec.groups.len().max(1);
    let stacked = spec.kind == Kind::Stacked;
    let legend_w = if stacked { 18.0 + spec.parts.iter().map(|(n, _)| crate::figure::text_width(n, 8.0, false)).fold(0.0, f32::max) + 16.0 } else { 0.0 };
    let (left, right, top, bottom) = (62.0_f32, 18.0 + legend_w, if spec.note.is_some() { 52.0 } else { 38.0 }, 58.0_f32);
    let col = 78.0_f32;
    let plot_w = col * k as f32;
    let plot_h = 220.0_f32;
    // the canvas is at least as wide as its title and note (a one- or two-group graph clipped a long title)
    let title_w = crate::figure::text_width(&spec.title, 10.0, true).max(spec.note.as_deref().map_or(0.0, |n| crate::figure::text_width(n, 8.0, false)));
    let (w, h) = ((left + plot_w + right).max(left + title_w + 16.0), top + plot_h + bottom);
    let mut fig = Figure::new(w, h);
    fig.push(Item::Rect { x: 0.0, y: 0.0, w, h, fill: Some([255, 255, 255, 255]), stroke: None });
    fig.push(Item::Text(Text::new(left, 18.0, spec.title.clone(), 10.0).bold().align(Align::Left, VAlign::Bottom)));
    if let Some(n) = &spec.note {
        fig.push(Item::Text(Text::new(left, 32.0, n.clone(), 8.0).align(Align::Left, VAlign::Bottom).color([70, 70, 70, 255])));
    }

    // the value range: every point (and error bar), from 0 when nothing is negative
    let sums: Vec<f64> = (0..k).map(|g| spec.parts.iter().map(|(_, m)| m.get(g).copied().unwrap_or(0.0).max(0.0)).sum()).collect();
    let mut all: Vec<f64> = spec.groups.iter().flat_map(|g| g.values.iter().map(|v| v.1)).filter(|v| v.is_finite()).collect();
    if stacked {
        all.extend(sums.iter().copied());
    }
    all.extend(shapes.iter().flatten().map(|p| p.0));
    for g in &spec.groups {
        if let Some(s) = summarise(&g.values.iter().map(|v| v.1).collect::<Vec<_>>()) {
            let e = if spec.error == ErrorBar::Sd { s.sd } else { s.sem };
            all.push(s.mean + e);
            all.push(s.mean - e);
        }
    }
    let (mut lo, mut hi) = (all.iter().copied().fold(f64::INFINITY, f64::min), all.iter().copied().fold(f64::NEG_INFINITY, f64::max));
    if !lo.is_finite() || !hi.is_finite() {
        (lo, hi) = (0.0, 1.0);
    }
    if lo >= 0.0 && cells.is_none() {
        lo = 0.0;
    }
    let pad = (hi - lo).max(1e-9) * 0.08;
    hi += pad;
    if lo < 0.0 {
        lo -= pad;
    }
    let ticks: Vec<(f64, String)> = match cells {
        Some(c) => c.ticks.iter().filter(|t| t.0 >= lo && t.0 <= hi).cloned().collect(),
        None => nice_ticks(lo, hi).into_iter().map(|t| (t, fmt_tick(t))).collect(),
    };
    let (lo, hi) = (lo.min(ticks.first().map_or(lo, |t| t.0)), hi.max(ticks.last().map_or(hi, |t| t.0)));
    let y = |v: f64| top + plot_h - ((v - lo) / (hi - lo)) as f32 * plot_h;
    let grey = [60, 60, 60, 255];

    // axes, ticks, labels
    fig.push(Item::Line { a: (left, top), b: (left, top + plot_h), stroke: Stroke::new(BLACK, 1.0) });
    let base = if cells.is_some() { lo } else { lo.max(0.0).min(hi) };
    fig.push(Item::Line { a: (left, y(base)), b: (left + plot_w, y(base)), stroke: Stroke::new(BLACK, 1.0) });
    for (t, word) in &ticks {
        fig.push(Item::Line { a: (left - 4.0, y(*t)), b: (left, y(*t)), stroke: Stroke::new(BLACK, 0.8) });
        fig.push(Item::Text(Text::new(left - 6.0, y(*t), word.clone(), 8.0).align(Align::Right, VAlign::Middle)));
    }
    fig.push(Item::Text(Text::new(16.0, top + plot_h / 2.0, spec.y_label.clone(), 9.0).vertical().align(Align::Center, VAlign::Middle)));

    let cx = |g: usize| left + col * (g as f32 + 0.5);
    for (gi, g) in spec.groups.iter().enumerate() {
        let c = COLOURS[gi % COLOURS.len()];
        let (solid, light) = ([c[0], c[1], c[2], 255], [c[0], c[1], c[2], 110]);
        let name_y = top + plot_h + 14.0;
        fig.push(Item::Text(Text::new(cx(gi), name_y, g.name.clone(), 8.5).align(Align::Center, VAlign::Top)));
        let vals: Vec<f64> = g.values.iter().map(|v| v.1).filter(|v| v.is_finite()).collect();
        fig.push(Item::Text(Text::new(cx(gi), name_y + 12.0, format!("n = {}", vals.len()), 7.5).align(Align::Center, VAlign::Top).color(grey)));
        if stacked {
            let mut base = 0.0;
            for (pi, (_, means)) in spec.parts.iter().enumerate() {
                let m = means.get(gi).copied().unwrap_or(0.0).max(0.0);
                let pc = COLOURS[pi % COLOURS.len()];
                fig.push(Item::Rect { x: cx(gi) - col * 0.32, y: y(base + m), w: col * 0.64, h: y(base) - y(base + m), fill: Some([pc[0], pc[1], pc[2], 230]), stroke: Some(Stroke::new([255, 255, 255, 255], 0.6)) });
                base += m;
            }
            continue;
        }
        let Some(s) = summarise(&vals) else { continue };
        let half = col * 0.3;
        match spec.kind {
            Kind::Bar => {
                let e = if spec.error == ErrorBar::Sd { s.sd } else { s.sem };
                fig.push(Item::Rect { x: cx(gi) - half, y: y(s.mean.max(0.0)), w: 2.0 * half, h: (y(s.mean.min(0.0)) - y(s.mean.max(0.0))).abs(), fill: Some(light), stroke: Some(Stroke::new(solid, 1.0)) });
                if s.n > 1 {
                    let (a, b) = (y(s.mean - e), y(s.mean + e));
                    fig.push(Item::Line { a: (cx(gi), a), b: (cx(gi), b), stroke: Stroke::new(BLACK, 1.0) });
                    for yy in [a, b] {
                        fig.push(Item::Line { a: (cx(gi) - 6.0, yy), b: (cx(gi) + 6.0, yy), stroke: Stroke::new(BLACK, 1.0) });
                    }
                }
            }
            Kind::Box => {
                fig.push(Item::Rect { x: cx(gi) - half, y: y(s.q3), w: 2.0 * half, h: y(s.q1) - y(s.q3), fill: Some(light), stroke: Some(Stroke::new(solid, 1.0)) });
                fig.push(Item::Line { a: (cx(gi) - half, y(s.median)), b: (cx(gi) + half, y(s.median)), stroke: Stroke::new(BLACK, 1.6) });
                for (from, to) in [(s.q3, s.hi_whisker), (s.q1, s.lo_whisker)] {
                    fig.push(Item::Line { a: (cx(gi), y(from)), b: (cx(gi), y(to)), stroke: Stroke::new(solid, 1.0) });
                    fig.push(Item::Line { a: (cx(gi) - half * 0.5, y(to)), b: (cx(gi) + half * 0.5, y(to)), stroke: Stroke::new(solid, 1.0) });
                }
            }
            Kind::Dot | Kind::Paired => {
                fig.push(Item::Line { a: (cx(gi) - half, y(s.median)), b: (cx(gi) + half, y(s.median)), stroke: Stroke::new(BLACK, 1.6) });
            }
            Kind::Violin => {
                if let Some(shape) = shapes.get(gi).filter(|s| !s.is_empty()) {
                    let side = |sign: f32| shape.iter().map(move |(v, d)| (cx(gi) + sign * half * *d as f32, y(*v)));
                    let pts: Vec<(f32, f32)> = side(1.0).chain(side(-1.0).collect::<Vec<_>>().into_iter().rev()).collect();
                    fig.push(Item::Poly { pts, closed: true, fill: Some(light), stroke: Some(Stroke::new(solid, 1.0)) });
                }
                if let Some(c) = cells.and_then(|c| summarise(&c.values[gi])) {
                    fig.push(Item::Line { a: (cx(gi), y(c.q1)), b: (cx(gi), y(c.q3)), stroke: Stroke::new(BLACK, 3.0) });
                    fig.push(Item::Line { a: (cx(gi) - 7.0, y(c.median)), b: (cx(gi) + 7.0, y(c.median)), stroke: Stroke::new(BLACK, 1.6) });
                }
            }
            Kind::Stacked => {}
        }
    }
    // paired: one line per subject (the i-th sample of every group), drawn under the points
    if spec.kind == Kind::Paired {
        let m = spec.groups.iter().map(|g| g.values.len()).min().unwrap_or(0);
        for i in 0..m {
            let pts: Vec<(f32, f32)> = spec.groups.iter().enumerate().filter_map(|(gi, g)| g.values.get(i).filter(|v| v.1.is_finite()).map(|v| (cx(gi), y(v.1)))).collect();
            if pts.len() >= 2 {
                fig.push(Item::Poly { pts, closed: false, fill: None, stroke: Some(Stroke::new([150, 150, 150, 255], 1.0)) });
            }
        }
    }
    if !stacked {
        for (gi, g) in spec.groups.iter().enumerate() {
            let c = COLOURS[gi % COLOURS.len()];
            let n = g.values.len();
            for (i, (_, v)) in g.values.iter().enumerate() {
                if !v.is_finite() {
                    continue;
                }
                let dx = if spec.kind == Kind::Paired { 0.0 } else { jitter(i, n, col * 0.36) };
                let (px, py) = (cx(gi) + dx, y(*v));
                let pts: Vec<(f32, f32)> = (0..16).map(|t| {
                    let a = t as f32 * std::f32::consts::TAU / 16.0;
                    (px + 3.2 * a.cos(), py + 3.2 * a.sin())
                }).collect();
                fig.push(Item::Poly { pts, closed: true, fill: Some([c[0], c[1], c[2], 255]), stroke: Some(Stroke::new(BLACK, 0.6)) });
            }
        }
    } else {
        // legend of the parts, top of the stack first
        let lx = left + plot_w + 14.0;
        for (pi, (name, _)) in spec.parts.iter().enumerate().rev() {
            let pc = COLOURS[pi % COLOURS.len()];
            let ly = top + 8.0 + 13.0 * (spec.parts.len() - 1 - pi) as f32;
            fig.push(Item::Rect { x: lx, y: ly - 4.5, w: 9.0, h: 9.0, fill: Some([pc[0], pc[1], pc[2], 230]), stroke: None });
            fig.push(Item::Text(Text::new(lx + 13.0, ly, name.clone(), 8.0).align(Align::Left, VAlign::Middle)));
        }
    }
    fig
}

/// The numbers behind the graph as text (and the CSV export): one row per group.
pub fn table(spec: &Spec) -> String {
    let mut t = String::from("group\tn\tmean\tSD\tSEM\tmedian\tQ1\tQ3\tvalues\n");
    for g in &spec.groups {
        let v: Vec<f64> = g.values.iter().map(|v| v.1).collect();
        match summarise(&v) {
            Some(s) => t.push_str(&format!("{}\t{}\t{:.4}\t{:.4}\t{:.4}\t{:.4}\t{:.4}\t{:.4}\t{}\n", g.name, s.n, s.mean, s.sd, s.sem, s.median, s.q1, s.q3, g.values.iter().map(|(l, x)| format!("{l}={x:.4}")).collect::<Vec<_>>().join(", "))),
            None => t.push_str(&format!("{}\t0\t\t\t\t\t\t\t(no values)\n", g.name)),
        }
    }
    if !spec.parts.is_empty() {
        t.push_str("\npart");
        for g in &spec.groups {
            t.push_str(&format!("\t{} mean", g.name));
        }
        t.push('\n');
        for (name, means) in &spec.parts {
            t.push_str(&format!("{name}\t{}\n", means.iter().map(|m| format!("{m:.4}")).collect::<Vec<_>>().join("\t")));
        }
    }
    t
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// The numbers as a GraphPad Prism file (.pzfx, its documented XML format): a column table, one Y column per group
/// with each sample a replicate value (Prism's own column graphs and tests work on it); for a stacked composition a
/// grouped table, one row per part and one column per group (the group means).
pub fn to_pzfx(spec: &Spec) -> String {
    let mut x = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<GraphPadPrismFile PrismXMLVersion=\"5.00\">
");
    x.push_str(&format!("<Created><OriginalVersion CreatedByProgram=\"StreamFLOW\" CreatedByVersion=\"{}\" Login=\"\" DateTime=\"\"/></Created>
", env!("CARGO_PKG_VERSION")));
    x.push_str("<InfoSequence><Ref ID=\"Info0\" Selected=\"1\"/></InfoSequence>
<Info ID=\"Info0\"><Title>StreamFLOW</Title><Notes>");
    x.push_str(&xml_escape(&format!("{}{}", spec.y_label, spec.note.as_ref().map_or(String::new(), |n| format!("; {n}")))));
    x.push_str("</Notes></Info>
<TableSequence><Ref ID=\"Table0\" Selected=\"1\"/></TableSequence>
");
    let num = |v: f64| if v.is_finite() { format!("{v}") } else { String::new() };
    if spec.kind == Kind::Stacked && !spec.parts.is_empty() {
        x.push_str("<Table ID=\"Table0\" XFormat=\"none\" TableType=\"TwoWay\" EVFormat=\"AsteriskAfterNumber\">
");
        x.push_str(&format!("<Title>{}</Title>
<RowTitlesColumn Width=\"120\"><Subcolumn>", xml_escape(&spec.title)));
        for (name, _) in &spec.parts {
            x.push_str(&format!("<d>{}</d>", xml_escape(name)));
        }
        x.push_str("</Subcolumn></RowTitlesColumn>
");
        for (gi, g) in spec.groups.iter().enumerate() {
            x.push_str(&format!("<YColumn Width=\"81\" Decimals=\"4\" Subcolumns=\"1\"><Title>{}</Title><Subcolumn>", xml_escape(&g.name)));
            for (_, means) in &spec.parts {
                x.push_str(&format!("<d>{}</d>", num(means.get(gi).copied().unwrap_or(f64::NAN))));
            }
            x.push_str("</Subcolumn></YColumn>
");
        }
    } else {
        x.push_str("<Table ID=\"Table0\" XFormat=\"none\" TableType=\"OneWay\" EVFormat=\"AsteriskAfterNumber\">
");
        x.push_str(&format!("<Title>{}</Title>
", xml_escape(&spec.title)));
        for g in &spec.groups {
            x.push_str(&format!("<YColumn Width=\"81\" Decimals=\"4\" Subcolumns=\"1\"><Title>{}</Title><Subcolumn>", xml_escape(&g.name)));
            for (_, v) in &g.values {
                x.push_str(&format!("<d>{}</d>", num(*v)));
            }
            x.push_str("</Subcolumn></YColumn>
");
        }
    }
    x.push_str("</Table>
</GraphPadPrismFile>
");
    x
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prism_file_holds_every_value_by_group() {
        let spec = Spec { title: "CD4 <of> T & B".into(), y_label: "% of parent".into(), kind: Kind::Dot, error: ErrorBar::Sd, groups: vec![g("Ctrl", &[1.5, 2.0]), g("Treated", &[3.0, f64::NAN, 4.25])], parts: vec![], note: Some("t test: p = 0.01".into()) };
        let x = to_pzfx(&spec);
        assert!(x.contains("TableType=\"OneWay\"") && x.contains("<Title>CD4 &lt;of&gt; T &amp; B</Title>"), "{x}");
        assert!(x.contains("<Title>Ctrl</Title><Subcolumn><d>1.5</d><d>2</d></Subcolumn>") && x.contains("<Title>Treated</Title><Subcolumn><d>3</d><d></d><d>4.25</d></Subcolumn>"), "{x}");
        assert_eq!(x.matches("<YColumn").count(), 2);
        let st = Spec { kind: Kind::Stacked, parts: vec![("CD4".into(), vec![60.0, 55.0]), ("CD8".into(), vec![30.0, 35.0])], groups: vec![g("A", &[]), g("B", &[])], ..spec };
        let x = to_pzfx(&st);
        assert!(x.contains("TableType=\"TwoWay\"") && x.contains("<RowTitlesColumn Width=\"120\"><Subcolumn><d>CD4</d><d>CD8</d></Subcolumn>") && x.contains("<Title>B</Title><Subcolumn><d>55</d><d>35</d></Subcolumn>"), "{x}");
    }

    fn g(name: &str, v: &[f64]) -> Group {
        Group { name: name.into(), values: v.iter().enumerate().map(|(i, x)| (format!("s{i}"), *x)).collect() }
    }

    #[test]
    fn the_summary_uses_the_sample_sd_and_type_7_quartiles() {
        let s = summarise(&[1.0, 2.0, 3.0, 4.0, f64::NAN]).unwrap();
        assert_eq!(s.n, 4);
        assert!((s.mean - 2.5).abs() < 1e-12);
        assert!((s.sd - (5.0f64 / 3.0).sqrt()).abs() < 1e-12, "n - 1: {}", s.sd);
        assert!((s.sem - s.sd / 2.0).abs() < 1e-12);
        assert!((s.q1 - 1.75).abs() < 1e-12 && (s.q3 - 3.25).abs() < 1e-12);
        assert!(summarise(&[f64::NAN]).is_none());
    }

    #[test]
    fn ticks_are_round_and_cover_the_range() {
        assert_eq!(nice_ticks(0.0, 100.0), vec![0.0, 20.0, 40.0, 60.0, 80.0, 100.0]);
        let t = nice_ticks(0.0, 3.3);
        assert!(t.first() == Some(&0.0) && *t.last().unwrap() <= 3.3 && t.len() >= 4, "{t:?}");
    }

    #[test]
    fn every_kind_draws_every_point_and_the_group_names() {
        for kind in [Kind::Bar, Kind::Box, Kind::Dot, Kind::Paired] {
            let spec = Spec { title: "Live".into(), y_label: "% of parent".into(), kind, error: ErrorBar::Sd, groups: vec![g("Baseline", &[96.7, 98.1, 99.0]), g("120 min", &[99.6, 99.3, 99.5])], parts: vec![], note: Some("Wilcoxon p = 0.25".into()) };
            let f = figure(&spec);
            let texts = f.texts();
            assert!(texts.contains(&"Baseline".to_string()) && texts.contains(&"120 min".to_string()) && texts.contains(&"n = 3".to_string()), "{kind:?}");
            let dots = f.items.iter().filter(|i| matches!(i, Item::Poly { closed: true, .. })).count();
            assert_eq!(dots, 6, "{kind:?}: one dot per sample");
            assert!(crate::figure::to_svg(&f).contains("Wilcoxon"));
        }
    }

    #[test]
    fn a_violin_is_widest_where_the_cells_are_and_keeps_the_points() {
        let two: Vec<f64> = (0..2000).map(|i| if i % 4 == 0 { 0.2 } else { 0.7 } + (i % 97) as f64 / 97.0 * 0.05).collect();
        let d = density(&two, 96);
        let widest = d.iter().max_by(|a, b| a.1.total_cmp(&b.1)).unwrap().0;
        assert!((0.7..0.75).contains(&widest), "{widest}");
        let spec = Spec { title: "CD25".into(), y_label: "CD25".into(), kind: Kind::Violin, error: ErrorBar::Sd, groups: vec![g("A", &[0.6, 0.7, 0.65]), g("B", &[0.7, 0.72])], parts: vec![], note: None };
        let f = violin(&spec, &Cells { values: vec![two.clone(), two], ticks: vec![(0.0, "0".into()), (0.5, "10^3".into())] });
        assert_eq!(f.items.iter().filter(|i| matches!(i, Item::Poly { closed: true, .. })).count(), 2 + 5, "a shape per group and a point per sample");
        assert!(f.texts().iter().any(|t| t == "10^3"));
    }

    #[test]
    fn a_stacked_graph_has_one_block_per_part_and_a_legend() {
        let spec = Spec { title: "Composition".into(), y_label: "% of parent".into(), kind: Kind::Stacked, error: ErrorBar::Sd, groups: vec![g("Mock", &[]), g("WGA", &[])], parts: vec![("Lymphocytes".into(), vec![30.0, 28.0]), ("Granulocytes".into(), vec![60.0, 65.0])], note: None };
        let f = figure(&spec);
        let blocks = f.items.iter().filter(|i| matches!(i, Item::Rect { fill: Some(c), .. } if c[3] == 230)).count();
        assert_eq!(blocks, 2 * 2 + 2, "2 parts x 2 groups + 2 legend keys");
        assert!(f.texts().contains(&"Granulocytes".to_string()));
        assert!(table(&spec).contains("Granulocytes\t60.0000\t65.0000"));
    }
}
