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

/// The largest picture (in pixels) an agent command renders.
pub const MAX_AGENT_PIXELS: f64 = 30_000_000.0;
/// A PNG larger than this is not sent back as a preview (base64 makes it a third larger; answers must stay small).
pub const MAX_PREVIEW_PNG: usize = 3_000_000;

/// The highest resolution at which a picture of `w_pt` x `h_pt` points stays within [`MAX_AGENT_PIXELS`].
pub fn max_dpi(w_pt: f32, h_pt: f32) -> f32 {
    let inches2 = (w_pt as f64 / 72.0) * (h_pt as f64 / 72.0);
    if inches2 <= 0.0 {
        return 1200.0;
    }
    (MAX_AGENT_PIXELS / inches2).sqrt() as f32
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
        // a PNG is at most MAX_AGENT_PIXELS: a larger request gets a lower resolution, and is told so
        let mut lowered = None;
        if format == Format::Png {
            let fit = max_dpi(set.width_pt, set.height_pt);
            if set.dpi > fit {
                lowered = Some(set.dpi);
                set.dpi = fit.floor().max(1.0);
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
        if let Some(asked) = lowered {
            t.push_str(&format!(" The resolution was lowered from {asked:.0} dpi so the picture stays under {} megapixels.", MAX_AGENT_PIXELS / 1e6));
        }
        // a preview so the agent can check what it saved, when it is small enough to send back
        let preview = if format == Format::Png && bytes.len() <= MAX_PREVIEW_PNG { Some(bytes) } else { None };
        if preview.is_none() {
            t.push_str(" (view_plot shows the same plot)");
        }
        Ok(ToolOutput { text: t, png: preview, is_error: false, data: None })
    }

    /// A population's events as data files: FCS (the original channels and keywords, ready for FlowJo or another tool)
    /// or CSV (plot positions or measured values), one per sample or concatenated, from a group of samples.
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
            f => return Err(format!("format must be fcs, csv_channel (measured values) or csv (plot positions), not '{f}'")),
        };
        let concat = input.get("concatenate").and_then(Json::as_bool).unwrap_or(false);
        let pop = pop_path(input);
        let anonymous = input.get("deidentify").and_then(Json::as_bool).unwrap_or(false);
        let (files, notes) = self.group_data_files_as(&group, &pop, fmt, concat, anonymous)?;
        if files.is_empty() {
            return Err(format!("nothing to write. {}", notes.join(" ")));
        }
        // every name is checked before anything is written: plain names in the folder, no file agents did not write
        let overwrite = input.get("overwrite").and_then(Json::as_bool) == Some(true);
        let targets = files.iter().map(|(name, _)| crate::assist::folders::check_generated(&folder, name, &self.ai.created, overwrite)).collect::<R<Vec<_>>>()?;
        for (p, (_, bytes)) in targets.iter().zip(&files) {
            std::fs::write(p, bytes).map_err(|e| format!("{}: {e}", p.display()))?;
            self.ai.created.insert(crate::assist::folders::key(p));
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sample::LoadedSample;

    fn j(s: &str) -> Json {
        Json::parse(s).unwrap()
    }

    fn app() -> App {
        let mut app = App::new();
        let events = (0..2000).flat_map(|i| [(i * 97 % 200_000) as f32, (i * 31 % 100_000) as f32, (i % 7000) as f32, (i % 5000) as f32]).collect();
        app.session.add_sample(LoadedSample::synthetic("t.fcs", &["FSC-A", "SSC-A", "CD3-A", "CD4-A"], vec![262_144.0; 4], events));
        app.set_headless();
        app
    }

    fn q(p: &std::path::Path) -> String {
        Json::Str(p.display().to_string()).write()
    }

    #[test]
    fn an_agent_cannot_write_a_script_or_replace_a_file_it_did_not_write() {
        let mut app = app();
        let base = std::env::temp_dir().join(format!("sf-agentguard-{}", crate::assist::bridge::new_token()));
        std::fs::create_dir_all(&base).unwrap();
        let stats = |p: String, extra: &str| j(&format!(r#"{{"path":{p},"populations":[[]],"metrics":["count"]{extra}}}"#));
        // the attack: statistics "CSV" written as a batch file (a population name like &calc& would then run)
        let r = app.run_tool("export_statistics", &stats(q(&base.join("x.cmd")), ""));
        assert!(r.is_error && !base.join("x.cmd").exists(), "{}", r.text);
        // AppData (Startup lives there) is never written, even with folders allowed anywhere
        if let Some(roaming) = std::env::var_os("APPDATA") {
            let p = std::path::PathBuf::from(roaming).join("Microsoft").join("Windows").join("Start Menu").join("Programs").join("Startup").join("x.csv");
            let r = app.run_tool("export_statistics", &stats(q(&p), ""));
            assert!(r.is_error && r.text.contains("refused") && !p.exists(), "{}", r.text);
        }
        // a padded path is checked and written exactly as checked
        let r = app.run_tool("export_statistics", &stats(Json::Str(format!(" {} ", base.join("s.csv").display())).write(), ""));
        assert!(!r.is_error && base.join("s.csv").is_file(), "{}", r.text);
        assert!(app.run_tool("export_statistics", &stats(Json::Str(" s2.csv".into()).write(), "")).is_error, "relative paths are refused");
        // its own file it may write again; someone else's only with overwrite
        assert!(!app.run_tool("export_statistics", &stats(q(&base.join("s.csv")), "")).is_error);
        std::fs::write(base.join("theirs.csv"), "keep me").unwrap();
        let r = app.run_tool("export_statistics", &stats(q(&base.join("theirs.csv")), ""));
        assert!(r.is_error && r.text.contains("overwrite"), "{}", r.text);
        assert_eq!(std::fs::read_to_string(base.join("theirs.csv")).unwrap(), "keep me");
        assert!(!app.run_tool("export_statistics", &stats(q(&base.join("theirs.csv")), r#","overwrite":true"#)).is_error);
        // each command its own kinds of file
        assert!(app.run_tool("gating_strategy", &j(&format!(r#"{{"path":{}}}"#, q(&base.join("g.bat"))))).is_error);
        assert!(app.run_tool("save_gating_template", &j(&format!(r#"{{"path":{}}}"#, q(&base.join("t.csv"))))).is_error);
        assert!(app.run_tool("export_flowjo_workspace", &j(&format!(r#"{{"path":{}}}"#, q(&base.join("w.xml"))))).is_error);
        assert!(!app.run_tool("save_gating_template", &j(&format!(r#"{{"path":{}}}"#, q(&base.join("t.sfg"))))).is_error);
        // events: into a folder, again into the same folder (its own files), not over a stranger's file
        let ev = j(&format!(r#"{{"folder":{},"format":"csv"}}"#, q(&base.join("ev"))));
        let first = app.run_tool("export_events", &ev);
        assert!(!first.is_error, "{}", first.text);
        assert!(!app.run_tool("export_events", &ev).is_error, "its own files may be written again");
        let other = j(&format!(r#"{{"folder":{},"format":"csv"}}"#, q(&base.join("ev2"))));
        std::fs::create_dir_all(base.join("ev2")).unwrap();
        for f in std::fs::read_dir(base.join("ev")).unwrap().flatten() {
            std::fs::write(base.join("ev2").join(f.file_name()), "theirs").unwrap();
        }
        assert!(app.run_tool("export_events", &other).is_error);
        // save_workspace without a path is checked too (here: never saved)
        assert!(app.run_tool("save_workspace", &j("{}")).text.contains("never been saved"));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_deidentified_export_holds_no_name_date_or_file_name() {
        let mut app = App::new();
        let mut s = LoadedSample::synthetic("Jane Doe 7.fcs", &["FSC-A", "CD3-A"], vec![262_144.0; 2], (0..200).map(|i| i as f32).collect());
        for (k, v) in [("$CYT", "Aurora"), ("$OP", "Smith"), ("$DATE", "01-JAN-2026"), ("PATIENT ID", "Jane Doe"), ("$FIL", "Jane Doe 7.fcs")] {
            s.keywords.insert(k.into(), v.into());
        }
        app.session.add_sample(s);
        app.set_headless();
        let base = std::env::temp_dir().join(format!("sf-deid-{}", crate::assist::bridge::new_token()));
        for (sub, extra) in [("each", ""), ("one", r#","concatenate":true"#)] {
            let dir = base.join(sub);
            let r = app.run_tool("export_events", &j(&format!(r#"{{"folder":{},"deidentify":true{extra}}}"#, q(&dir))));
            assert!(!r.is_error && r.text.contains("PATIENT ID") && r.text.contains("Jane Doe 7.fcs"), "{}", r.text);
            let f = std::fs::read_dir(&dir).unwrap().flatten().next().unwrap().path();
            assert!(!f.display().to_string().contains("Jane"), "{}", f.display());
            let bytes = std::fs::read(&f).unwrap();
            let text = String::from_utf8_lossy(&bytes);
            assert!(!text.contains("Jane") && !text.contains("Smith") && !text.contains("JAN-2026"));
            let back = sf_fcs::Fcs::parse(&bytes).unwrap();
            assert_eq!((back.n_events, back.text["$CYT"].as_str()), (100, "Aurora"));
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn exported_events_open_again_from_csv_with_the_same_counts() {
        let mut a = app();
        let base = std::env::temp_dir().join(format!("sf-csvback-{}", crate::assist::bridge::new_token()));
        let r = a.run_tool("export_events", &j(&format!(r#"{{"folder":{},"format":"csv_channel"}}"#, q(&base))));
        assert!(!r.is_error, "{}", r.text);
        let f = std::fs::read_dir(&base).unwrap().flatten().next().unwrap().path();
        let mut b = App::new();
        b.set_headless();
        let r = b.run_tool("open_files", &j(&format!(r#"{{"paths":[{}]}}"#, q(&f))));
        assert!(!r.is_error && r.text.contains("no keywords"), "{}", r.text);
        assert_eq!(b.session.sample(0).events, a.session.sample(0).events);
        assert_eq!(b.session.sample(0).channels, a.session.sample(0).channels);
        // a workspace finds its table again
        let doc = b.workspace_document();
        let mut c = App::new();
        assert!(c.load_workspace_samples(&doc, None).is_empty());
        assert_eq!(c.session.samples().len(), 1);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_boolean_expression_makes_one_population_undone_in_one_step() {
        let mut a = app();
        for (n, c, lo, hi) in [("CD3+", "CD3-A", 500, 9000), ("CD4+", "CD4-A", 1500, 9000), ("Big", "FSC-A", 100000, 300000)] {
            let g = a.run_tool("create_gate", &j(&format!(r#"{{"parent":[],"name":"{n}","type":"interval","x_channel":"{c}","x_min":{lo},"x_max":{hi}}}"#)));
            assert!(!g.is_error, "{}", g.text);
        }
        let want = a.session.sample(0).events.chunks(4).filter(|e| (500.0..9000.0).contains(&e[2]) && !((1500.0..9000.0).contains(&e[3]) || (100_000.0..300_000.0).contains(&e[0]))).count();
        assert!(want > 0);
        let r = a.run_tool("create_boolean", &j(r#"{"expression":"CD3+ and not (CD4+ or Big)","name":"T other"}"#));
        assert!(!r.is_error && r.text.contains(&format!(": {want} events")), "{want}: {}", r.text);
        assert!(a.methods_text().contains("CD3+ AND NOT (CD4+ OR Big)"));
        a.run_tool("undo", &j("{}"));
        assert!(a.session.tree(0).find(&["T other"]).is_none());
        for bad in [r#"{"expression":"CD3+ and"}"#, r#"{"expression":"CD3+ or Nope"}"#, r#"{"expression":"CD3+","op":"and"}"#, "{}"] {
            assert!(a.run_tool("create_boolean", &j(bad)).is_error, "{bad}");
        }
    }

    #[test]
    fn a_command_that_panics_is_an_error_and_the_app_goes_on() {
        let mut app = app();
        let r = app.run_tool("__test_panic", &j("{}"));
        assert!(r.is_error && r.text.contains("internal error") && r.text.contains("a test asked for it"), "{}", r.text);
        let ov = app.run_tool("get_overview", &j("{}"));
        assert!(!ov.is_error && ov.text.contains("t.fcs"), "{}", ov.text);
    }

    #[test]
    fn agent_pictures_stay_within_the_pixel_limit() {
        // 20 x 20 inches: 1200 dpi would be 576 megapixels
        let d = max_dpi(20.0 * 72.0, 20.0 * 72.0);
        assert!(d < 300.0 && (20.0 * d as f64).powi(2) <= MAX_AGENT_PIXELS * 1.001, "{d}");
        assert!(max_dpi(4.0 * 72.0, 3.0 * 72.0) > 1200.0, "a normal figure keeps its resolution");
    }
}
