//! Export commands for AI agents: any plot as a publication figure (PNG, SVG, PDF) with the app's plot export, and a
//! population's events as FCS or CSV files (one per sample or concatenated). Statistics tables are written by
//! `export_statistics` (CSV, Excel or PDF by the file's extension).

use super::group_export::DataFormat;
use super::plot_export::{Format, Settings};
use super::App;
use crate::assist::ToolOutput;
use crate::session::ALL_SAMPLES;
use sf_core::json::Json;

type R<T> = Result<T, String>;

fn text<'a>(input: &'a Json, key: &str) -> Option<&'a str> {
    input.get(key).and_then(Json::as_str).map(str::trim).filter(|s| !s.is_empty())
}

fn num(input: &Json, key: &str) -> Option<f64> {
    input.get(key).and_then(Json::as_f64).filter(|v| v.is_finite())
}

fn pop_path(input: &Json) -> Vec<String> {
    input.get("population").and_then(Json::as_arr).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).filter(|s| s != "All Events").collect()).unwrap_or_default()
}

/// A tab-separated table as spreadsheet cells (numbers stay numbers; "12.5%" and "1,234" too).
pub fn tsv_cells(table: &str) -> Vec<Vec<crate::office::Cell>> {
    use crate::office::Cell;
    table
        .lines()
        .map(|l| {
            l.split('\t')
                .map(|c| {
                    let t = c.trim();
                    if t.is_empty() {
                        return Cell::Empty;
                    }
                    t.trim_end_matches('%').replace(',', "").parse::<f64>().map(Cell::Num).unwrap_or_else(|_| Cell::Text(t.to_string()))
                })
                .collect()
        })
        .collect()
}

impl App {
    pub(super) fn run_export_tool(&mut self, name: &str, input: &Json) -> Option<ToolOutput> {
        let r = match name {
            "export_plot" => self.x_plot(input),
            "export_events" => self.x_events(input).map(ToolOutput::ok),
            _ => return None,
        };
        Some(r.unwrap_or_else(ToolOutput::err))
    }

    /// A plot as a figure file, made like File ▸ Export plot. The user's own graph window of that population, if one
    /// is open, is put back exactly as it was.
    fn x_plot(&mut self, input: &Json) -> R<ToolOutput> {
        let si = self.sample_arg(input)?;
        let path = std::path::PathBuf::from(text(input, "path").ok_or("'path' is required (.png, .svg or .pdf)")?);
        let format = match path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase().as_str() {
            "png" => Format::Png,
            "svg" => Format::Svg,
            "pdf" => Format::Pdf,
            e => return Err(format!("the file must end in .png, .svg or .pdf, not '.{e}'")),
        };
        let pop = pop_path(input);
        let refs: Vec<&str> = pop.iter().map(String::as_str).collect();
        let node = if refs.is_empty() { sf_gating::GateTree::ROOT } else { self.session.tree(si).find(&refs).ok_or(format!("sample {si} has no population {pop:?}"))? };
        let x = self.channel_arg(si, text(input, "x_channel").ok_or("'x_channel' is required")?)?;
        let y = match text(input, "y_channel") {
            Some(c) => Some(self.channel_arg(si, c)?),
            None => None,
        };
        let kind = match text(input, "kind").unwrap_or("pseudocolor") {
            "pseudocolor" => crate::density::PlotKind::Pseudocolor,
            "dot" => crate::density::PlotKind::Dot,
            "contour" => crate::density::PlotKind::Contour,
            "density" => crate::density::PlotKind::Density,
            k => return Err(format!("kind must be pseudocolor, dot, contour or density, not '{k}'")),
        };
        let mut set = Settings { format, ..self.pexp.set.clone() };
        if let Some(d) = num(input, "dpi") {
            set.dpi = d.clamp(72.0, 1200.0) as f32;
        }
        if let Some(w) = num(input, "width_in") {
            set.width_pt = (w.clamp(1.0, 20.0) * 72.0) as f32;
        }
        if let Some(h) = num(input, "height_in") {
            set.height_pt = (h.clamp(1.0, 20.0) * 72.0) as f32;
        }
        for (key, field) in [("gates", &mut set.gates), ("titles", &mut set.titles)] {
            if let Some(b) = input.get(key).and_then(Json::as_bool) {
                *field = b;
            }
        }
        let _ = node;
        let yc = y.clone().unwrap_or_else(|| x.clone());
        let req = crate::layout::BatchRequest {
            population: pop.clone(),
            x_chan: x.clone(),
            y_chan: yc.clone(),
            x_scale: self.scale_of(si, &x),
            y_scale: self.scale_of(si, &yc),
            kind: if y.is_none() { crate::density::PlotKind::Histogram } else { kind },
            style: set.style.clone(),
            samples: vec![si],
            view: crate::layout::View::FitAll,
            show_gates: set.gates,
            show_fmo: set.fmo,
        };
        let (common, cells) = crate::layout::collect(&mut self.session, &req)?;
        let cell = &cells[0];
        let pts = cell.points.as_ref().ok_or_else(|| cell.note.clone().unwrap_or_else(|| "nothing to plot".into()))?;
        let fig = crate::plot_figure::plot_figure(&crate::plot_figure::PlotSpec {
            width: set.width_pt,
            height: set.height_pt,
            captions: if set.titles { vec![cell.sample.trim_end_matches(".fcs").to_string(), crate::stats_table::pop_label(&pop)] } else { vec![] },
            points: pts,
            layers: vec![],
            legend: false,
            style: common.style.clone(),
            range: common.range,
            kind: common.kind,
            x_chan: common.x_title.clone(),
            y_chan: common.y_title.clone(),
            x_scale: common.x_scale.clone(),
            y_scale: common.y_scale.clone(),
            gates: cell.gates.clone(),
            fmo: common.fmo.clone(),
            footer: if set.footer { Some(format!("{} events · {:.1}% of parent", cell.events, cell.parent_pct)) } else { None },
            text_scale: set.text,
        });
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("plot").to_string();
        let bytes = match format {
            Format::Pdf => crate::figure::to_pdf(&[fig], &stem),
            Format::Svg => crate::figure::to_svg(&fig).into_bytes(),
            Format::Png => crate::raster::to_png(&crate::raster::rasterize(&fig, set.dpi, set.transparent)?, set.dpi)?,
        };
        std::fs::write(&path, &bytes).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut t = format!("Saved {} ({} of sample {si} {}, {}{}).", path.display(), match format {
            Format::Png => format!("{} x {} px at {:.0} dpi", set.pixels().0, set.pixels().1, set.dpi),
            _ => format!("{:.1} x {:.1} in", set.width_pt / 72.0, set.height_pt / 72.0),
        }, if pop.is_empty() { "All Events".to_string() } else { pop.join(" / ") }, self.session.channel_label(&x), y.as_ref().map(|c| format!(" x {}", self.session.channel_label(c))).unwrap_or_else(|| " histogram".into()));
        // a small preview so the agent can check what it saved
        let preview = if format == Format::Png { Some(bytes) } else { None };
        if preview.is_none() {
            t.push_str(" (view_plot shows the same plot)");
        }
        Ok(ToolOutput { text: t, png: preview.filter(|b| b.len() < 4_000_000), is_error: false })
    }

    /// A population's events as data files: FCS (the original channels and keywords, ready for FlowJo or another tool)
    /// or CSV (scale or channel values), one per sample or concatenated, from a group of samples.
    fn x_events(&mut self, input: &Json) -> R<String> {
        self.need_samples()?;
        let folder = std::path::PathBuf::from(text(input, "folder").ok_or("'folder' is required")?);
        std::fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
        let group = text(input, "group").unwrap_or(ALL_SAMPLES).to_string();
        if group != ALL_SAMPLES && !self.session.groups.iter().any(|g| g.name == group) {
            return Err(format!("no sample group '{group}'; groups: {}", std::iter::once(ALL_SAMPLES.to_string()).chain(self.session.groups.iter().map(|g| g.name.clone())).collect::<Vec<_>>().join(", ")));
        }
        let fmt = match text(input, "format").unwrap_or("fcs") {
            "fcs" => DataFormat::Fcs,
            "csv" | "csv_scale" => DataFormat::CsvScale,
            "csv_channel" => DataFormat::CsvChannel,
            f => return Err(format!("format must be fcs, csv (scale values) or csv_channel, not '{f}'")),
        };
        let concat = input.get("concatenate").and_then(Json::as_bool).unwrap_or(false);
        let pop = pop_path(input);
        let (files, notes) = self.group_data_files(&group, &pop, fmt, concat)?;
        if files.is_empty() {
            return Err(format!("nothing to write. {}", notes.join(" ")));
        }
        for (name, bytes) in &files {
            let p = folder.join(name);
            std::fs::write(&p, bytes).map_err(|e| format!("{}: {e}", p.display()))?;
        }
        Ok(format!(
            "Wrote {} file(s) to {}: {}.{}",
            files.len(),
            folder.display(),
            files.iter().map(|f| f.0.as_str()).take(12).collect::<Vec<_>>().join(", "),
            if notes.is_empty() { String::new() } else { format!(" Notes: {}", notes.join(" ")) }
        ))
    }
}
