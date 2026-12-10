//! Events on a plot's edges for AI agents (FlowJo's "n % of events are on the chart edges"; the counting is
//! `sf_core::edges`): in view_plot's reply and data, and as the `edge_events` tool for one or many samples.
//!
//! A tool of its own rather than a population_stats column: the count belongs to a plot (two axes, their scales and
//! the range they are drawn over, shared across samples as view_plot shares it), and population_stats has no axes or
//! ranges to judge an edge against.

use super::assistant_tools::{fmt_count, path_arg, path_text};
use super::App;
use crate::assist::ToolOutput;
use crate::density::Range;
use crate::sample::COMP_PREFIX;
use sf_core::edges::{plot_edges, AxisEdges, Edges, NOTE_PCT};
use sf_core::json::Json;

type R<T> = Result<T, String>;

impl App {
    pub(super) fn run_edges_tool(&mut self, name: &str, input: &Json) -> Option<ToolOutput> {
        match name {
            "edge_events" => Some(self.t_edge_events(input).unwrap_or_else(ToolOutput::err)),
            _ => None,
        }
    }

    /// The raw values of a channel's detector for a population, with the detector's range (for saturation): a
    /// compensated channel is judged on its raw detector, where saturation happens.
    fn raw_for_edges(&mut self, si: usize, path: &[String], chan: &str) -> Option<(Vec<f64>, f64)> {
        let node = self.node_at(si, path).ok()?;
        let s = self.session.sample(si);
        let raw = chan.strip_prefix(COMP_PREFIX).filter(|r| s.channel_index(r).is_some()).unwrap_or(chan).to_string();
        let top = s.channel_index(&raw).and_then(|i| s.ranges.get(i).copied())?;
        let v = self.session.population_values(si, node, &raw).ok()?;
        Some((v, top))
    }

    /// The edge counts of one plot, a sentence for the reply and the numbers.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn edge_words(&mut self, si: usize, path: &[String], x: &str, y: Option<&str>, pts: &[(f64, f64)], range: &Range, hist: bool) -> R<(String, Json)> {
        let rx = self.raw_for_edges(si, path, x);
        let ry = match y {
            Some(y) => self.raw_for_edges(si, path, y),
            None => None,
        };
        let e = plot_edges(pts, (range.x0, range.x1, range.y0, range.y1), hist, rx.as_ref().map(|(v, t)| (v.as_slice(), *t)), ry.as_ref().map(|(v, t)| (v.as_slice(), *t)));
        Ok((edge_sentence(&e, x, y), edge_json(&e)))
    }

    fn t_edge_events(&mut self, input: &Json) -> R<ToolOutput> {
        self.need_samples()?;
        let n = self.session.samples().len();
        let path = path_arg(input, "population")?;
        let samples: Vec<usize> = match input.get("samples").and_then(Json::as_arr) {
            Some(a) if !a.is_empty() => a.iter().map(|v| v.as_f64().filter(|&x| x >= 0.0 && (x as usize) < n && x.fract() == 0.0).map(|x| x as usize).ok_or(format!("samples are numbered 0 to {}", n - 1))).collect::<R<_>>()?,
            _ => vec![self.sample_arg(input)?],
        };
        let own = self.axes_arg(input)?;
        let xq = input.get("x_channel").and_then(Json::as_str).ok_or("'x_channel' is required")?.to_string();
        let yq = input.get("y_channel").and_then(Json::as_str).map(str::to_string);
        let mut t = String::new();
        let mut rows = Vec::new();
        for &si in &samples {
            if self.node_at(si, &path).is_err() {
                t.push_str(&format!("Sample {si} ({}): no population {}.\n", self.session.sample(si).name, path_text(&path)));
                continue;
            }
            let x = self.channel_arg(si, &xq)?;
            let y = match &yq {
                Some(y) => Some(self.channel_arg(si, y)?),
                None => None,
            };
            let (_, common, cell, _) = self.view_data(si, &path, &x, y.as_deref(), own, false)?;
            let Some(pts) = cell.points.as_ref() else {
                t.push_str(&format!("Sample {si}: {}.\n", cell.note.clone().unwrap_or_else(|| "nothing to plot".into())));
                continue;
            };
            let (words, data) = self.edge_words(si, &path, &x, y.as_deref(), pts, &common.range, y.is_none())?;
            t.push_str(&format!("Sample {si} ({}), {}, {} events, {}{}: {}\n", self.session.sample(si).name, path_text(&path), fmt_count(cell.events), x, y.as_ref().map(|y| format!(" × {y}")).unwrap_or_default(), words.trim_start_matches("Edges: ")));
            rows.push(data.with("sample", Json::num(si as f64)).with("x_channel", Json::Str(x)).with("y_channel", y.map_or(Json::Null, Json::Str)));
        }
        if rows.is_empty() {
            return Err(t.trim_end().to_string());
        }
        t.push_str(&format!("Counted on the plot view_plot draws (axes {}, the same scales and range): an event is on an edge when it lies beyond the range or within one pixel (1/512 of the axis) of where the data end. Above {NOTE_PCT} % an edge is named.", if own { "own" } else { "shared across samples" }));
        Ok(ToolOutput::ok(t).with_data(Json::obj().with("samples", Json::Arr(rows))))
    }
}

fn axis_json(a: &AxisEdges, e: &Edges, low: bool) -> Json {
    let (k, b) = if low { (a.low, a.low_beyond) } else { (a.high, a.high_beyond) };
    let mut o = Json::obj().with("events", Json::num(k as f64)).with("pct", Json::num(e.pct(k))).with("beyond_range", Json::num(b as f64));
    if !low {
        o = o.with("saturated", Json::num(a.saturated as f64));
    }
    o
}

pub(super) fn edge_json(e: &Edges) -> Json {
    let mut o = Json::obj().with("events", Json::num(e.n as f64)).with("any_edge_pct", Json::num(e.pct(e.any))).with("x_low", axis_json(&e.x, e, true)).with("x_high", axis_json(&e.x, e, false));
    if let Some(y) = &e.y {
        o = o.with("y_low", axis_json(y, e, true)).with("y_high", axis_json(y, e, false));
    }
    o
}

/// "Edges: 4.2 % of events sit on the left edge (off-scale low on BV421-A); ..." or that no edge holds a pile.
pub(super) fn edge_sentence(e: &Edges, x: &str, y: Option<&str>) -> String {
    let mut parts = Vec::new();
    let mut all = Vec::new();
    let mut side = |a: &AxisEdges, chan: &str, low: bool, name: &str| {
        let (k, b) = if low { (a.low, a.low_beyond) } else { (a.high, a.high_beyond) };
        let p = e.pct(k);
        all.push(format!("{name} {p:.2} %"));
        if p >= NOTE_PCT {
            let mut why = format!("off-scale {} on {chan}", if low { "low" } else { "high" });
            if b > 0 {
                why.push_str(&format!(", {:.1} % beyond the plot's range", e.pct(b)));
            }
            if !low && a.saturated > 0 {
                why.push_str(&format!(", {:.1} % saturated at the detector's maximum", e.pct(a.saturated)));
            }
            parts.push(format!("{p:.1} % of events sit on the {name} edge ({why})"));
        }
    };
    side(&e.x, x, true, "left");
    side(&e.x, x, false, "right");
    if let (Some(ya), Some(y)) = (&e.y, y) {
        side(ya, y, true, "bottom");
        side(ya, y, false, "top");
    }
    if parts.is_empty() {
        format!("Edges: no pile on the chart edges ({}).", all.join(", "))
    } else {
        format!("Edges: {}. In all {:.1} % of the events are on a chart edge: statistics and gates there count a pile, not a distribution.", parts.join("; "), e.pct(e.any))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sample::LoadedSample;

    fn j(s: &str) -> Json {
        Json::parse(s).unwrap()
    }

    #[test]
    fn view_plot_and_edge_events_name_the_piled_edges() {
        let mut app = App::new();
        // 10 000 events: 5 % clamped at BV421 = -111 (off-scale low), 2 % saturated on FSC-A, the rest spread
        let mut rng = sf_core::rng::Rng::new(3);
        let ev: Vec<f32> = (0..10_000)
            .flat_map(|i| {
                let fsc = if i % 50 == 0 { 262_143.0 } else { 40_000.0 + 60_000.0 * rng.next_f64() as f32 };
                let bv = if i % 20 == 1 { -111.0 } else { 200.0 + 20_000.0 * rng.next_f64() as f32 };
                [fsc, bv]
            })
            .collect();
        app.session.add_sample(LoadedSample::synthetic("edges.fcs", &["FSC-A", "BV421-A"], vec![262_144.0; 2], ev));
        let v = app.run_tool("view_plot", &j(r#"{"population":[],"x_channel":"BV421-A","y_channel":"FSC-A"}"#));
        assert!(!v.is_error, "{}", v.text);
        assert!(v.text.contains("5.0 % of events sit on the left edge (off-scale low on BV421-A)"), "{}", v.text);
        assert!(v.text.contains("2.0 % of events sit on the top edge (off-scale high on FSC-A, 2.0 % saturated at the detector's maximum)"), "{}", v.text);
        let d = v.data.unwrap();
        let edges = d.get("edges").unwrap();
        assert_eq!(edges.get("x_low").and_then(|o| o.get("events")).and_then(Json::as_f64), Some(500.0));
        assert_eq!(edges.get("y_high").and_then(|o| o.get("saturated")).and_then(Json::as_f64), Some(200.0));
        let h = app.run_tool("edge_events", &j(r#"{"population":[],"x_channel":"FSC-A"}"#));
        assert!(!h.is_error && h.text.contains("2.0 % of events sit on the right edge"), "{}", h.text);
        let clean = app.run_tool("edge_events", &j(r#"{"population":[],"x_channel":"SSC-A"}"#));
        assert!(clean.is_error, "no such channel");
    }
}
