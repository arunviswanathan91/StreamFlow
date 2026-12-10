//! `plate_map` for AI agents: the samples laid out as their 96-well (or 384-well) plate with one statistic of one
//! population per well, as a table and a heat-map picture (see `crate::plate`).

use super::assistant_tools::path_arg;
use super::App;
use crate::assist::ToolOutput;
use crate::plate::{plate_map, PlateMetric};
use sf_core::json::Json;

type R<T> = Result<T, String>;

impl App {
    pub(super) fn run_plate_tool(&mut self, name: &str, input: &Json) -> Option<ToolOutput> {
        match name {
            "plate_map" => Some(self.t_plate_map(input).unwrap_or_else(ToolOutput::err)),
            _ => None,
        }
    }

    fn t_plate_map(&mut self, input: &Json) -> R<ToolOutput> {
        let n = self.session.samples().len();
        if n == 0 {
            return Err("no samples are loaded".into());
        }
        let path = path_arg(input, "population")?;
        let chan = match input.get("channel").and_then(Json::as_str) {
            Some(c) => Some(self.channel_arg(0, c)?),
            None => None,
        };
        let metric = match input.get("metric").and_then(Json::as_str).unwrap_or(if input.get("index_sort_sample").is_some() { "count" } else { "percent_parent" }) {
            "count" => PlateMetric::Count,
            "percent_parent" => PlateMetric::PercentParent,
            "percent_total" => PlateMetric::PercentTotal,
            "median" => PlateMetric::Median(chan.ok_or("metric median needs 'channel'")?),
            "mean" => PlateMetric::Mean(chan.ok_or("metric mean needs 'channel'")?),
            m => return Err(format!("metric must be count, percent_parent, percent_total, median or mean, not '{m}'")),
        };
        // one sample's index sort: one sorted cell per well, coloured by a parameter (see index_sort)
        if let Some(v) = input.get("index_sort_sample").and_then(Json::as_f64) {
            if !(v >= 0.0 && (v as usize) < n && v.fract() == 0.0) {
                return Err(format!("index_sort_sample: samples are numbered 0 to {}", n - 1));
            }
            let si = v as usize;
            let colour = match &metric {
                PlateMetric::Median(c) => Some(self.channel_arg(si, c)?),
                PlateMetric::Count => None,
                _ => return Err("with index_sort_sample the metric is count (sorted events per well, the default) or median with a 'channel' (one sorted cell per well; the median when a well holds several)".into()),
            };
            let (ix, map, notes, _) = self.index_plate(si, input, &path, colour.as_deref())?;
            let label = colour.as_deref().map(|c| self.session.channel_label(c)).unwrap_or_else(|| "sorted events per well".into());
            let fmt = |v: f64| if colour.is_none() { format!("{v:.0}") } else if v.abs() >= 100.0 { format!("{v:.0}") } else { format!("{v:.2}") };
            let fig = map.figure(&format!("Sample {si} index sort — {label}"), fmt);
            let png = crate::raster::to_png(&crate::raster::rasterize(&fig, 110.0, false)?, 110.0)?;
            let mut t = format!("Index sort of sample {si} ({}): {}-well plate, {} sorted well(s), each coloured by {label}{}. {}\n", self.session.sample(si).name, map.rows * map.cols, map.wells.iter().flatten().count(), if matches!(metric, PlateMetric::Median(_)) { " (median when a well holds several events)" } else { "" }, super::assistant_indexsort::UNVERIFIED);
            t.push_str(&map.to_text(fmt));
            for note in ix.notes.iter().chain(&notes) {
                t.push_str(&format!("Note: {note}\n"));
            }
            return Ok(ToolOutput { text: t.trim_end().to_string(), png: Some(png), is_error: false, data: None });
        }
        let samples: Vec<usize> = match input.get("samples").and_then(Json::as_arr) {
            Some(a) => a.iter().filter_map(Json::as_f64).map(|v| v as usize).filter(|&i| i < n).collect(),
            None => (0..n).collect(),
        };
        let map = plate_map(&mut self.session, &samples, &path, &metric);
        let placed = map.wells.iter().flatten().count();
        if placed == 0 {
            return Err(format!("no sample has a well: give the files a $WELLID keyword or a well (A01..H12) in the name. {}", map.notes.join("; ")));
        }
        let label = metric.label(&self.session);
        let fmt = |v: f64| if matches!(metric, PlateMetric::Count) { format!("{v:.0}") } else if v.abs() >= 100.0 { format!("{v:.0}") } else { format!("{v:.2}") };
        let title = format!("{} — {label}", crate::stats_table::pop_label(&path));
        let fig = map.figure(&title, fmt);
        let png = crate::raster::to_png(&crate::raster::rasterize(&fig, 110.0, false)?, 110.0)?;
        let mut t = format!("{}-well plate, {placed} sample(s) placed; each well: {label} of {} ('.' = no sample, 'n/a' = population missing).\n", map.rows * map.cols, crate::stats_table::pop_label(&path));
        t.push_str(&map.to_text(fmt));
        if let Some((a, b)) = map.range() {
            t.push_str(&format!("Colour scale: {} (blue) to {} (red).\n", fmt(a), fmt(b)));
        }
        for note in &map.notes {
            t.push_str(&format!("Note: {note}\n"));
        }
        Ok(ToolOutput { text: t.trim_end().to_string(), png: Some(png), is_error: false, data: None })
    }
}
