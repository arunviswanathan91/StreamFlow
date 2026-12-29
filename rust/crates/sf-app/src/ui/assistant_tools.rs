//! The assistant's tools, run on the UI thread against the real app: the same session calls a click makes, so a gate
//! the assistant draws is an ordinary gate (Ctrl+Z undoes it, it saves with the workspace, it shows in the tree).
//! Every number in an answer is computed here; the model only reads it.

use super::App;
use crate::assist::ToolOutput;
use crate::density::{PlotKind, PlotStyle};
use crate::layout::{collect, BatchRequest, View};
use crate::plot_figure::{plot_figure, PlotSpec};
use crate::stats_table::{node_stat, Metric};
use sf_core::json::Json;
use sf_core::scale::ScaleSpec;
use sf_gating::{Gate, GateKind, GateTree, NodeId, NodeKind};

type R<T> = Result<T, String>;

fn num(input: &Json, key: &str) -> Option<f64> {
    input.get(key).and_then(Json::as_f64).filter(|v| v.is_finite())
}

fn need(input: &Json, key: &str) -> R<f64> {
    num(input, key).ok_or_else(|| format!("'{key}' is required (a number)"))
}

fn text<'a>(input: &'a Json, key: &str) -> Option<&'a str> {
    input.get(key).and_then(Json::as_str).map(str::trim).filter(|s| !s.is_empty())
}

/// A population path: an array of names (a string is read as one name, or as "A/B" when it has slashes).
pub(super) fn path_arg(input: &Json, key: &str) -> R<Vec<String>> {
    match input.get(key) {
        None | Some(Json::Null) => Ok(vec![]),
        Some(Json::Arr(a)) => a.iter().map(|v| v.as_str().map(|s| s.trim().to_string()).ok_or_else(|| format!("'{key}' must be a list of population names"))).collect::<R<Vec<_>>>().map(|v| v.into_iter().filter(|s| !s.is_empty() && s != "All Events").collect()),
        Some(Json::Str(s)) => Ok(s.split('/').map(str::trim).filter(|s| !s.is_empty() && *s != "All Events").map(str::to_string).collect()),
        _ => Err(format!("'{key}' must be a list of population names")),
    }
}

fn text_path(input: &Json) -> Option<std::path::PathBuf> {
    text(input, "path").map(std::path::PathBuf::from)
}

pub(super) fn path_text(p: &[String]) -> String {
    if p.is_empty() {
        "All Events".into()
    } else {
        p.join(" > ")
    }
}

/// One statistic of one population.
enum StatCell {
    /// The sample has no such population.
    Absent,
    /// Defined nowhere (an empty population's median, ...).
    Undefined,
    Value(f64),
}

/// A statistics table before formatting: header per column, which columns are counts, and
/// `(sample, population, cells)` rows.
struct StatRows {
    header: Vec<String>,
    is_count: Vec<bool>,
    rows: Vec<(String, String, Vec<StatCell>)>,
    /// Why a cell is blank or what was left out of it, in words.
    notes: Vec<String>,
}

impl StatRows {
    /// CSV: names escaped against spreadsheet formulas, numbers plain (no thousands separators,
    /// full precision), undefined values blank.
    fn to_csv(&self) -> String {
        use crate::stats_table::csv_field;
        let mut out = String::from("sample,population");
        for h in &self.header {
            out.push(',');
            out.push_str(&csv_field(h));
        }
        out.push('\n');
        for (sample, pop, cells) in &self.rows {
            out.push_str(&csv_field(sample));
            out.push(',');
            out.push_str(&csv_field(pop));
            for (c, &count) in cells.iter().zip(&self.is_count) {
                out.push(',');
                match c {
                    StatCell::Absent => out.push_str("absent"),
                    StatCell::Undefined => {}
                    StatCell::Value(v) if count => out.push_str(&format!("{}", v.round())),
                    StatCell::Value(v) => out.push_str(&format!("{v}")),
                }
            }
            out.push('\n');
        }
        out
    }

    /// Spreadsheet rows: names as text, every statistic as a number.
    fn to_cells(&self) -> Vec<Vec<crate::office::Cell>> {
        use crate::office::Cell;
        let mut head = vec![Cell::Text("sample".into()), Cell::Text("population".into())];
        head.extend(self.header.iter().map(|h| Cell::Text(h.clone())));
        let mut out = vec![head];
        for (sample, pop, cells) in &self.rows {
            let mut row = vec![Cell::Text(sample.clone()), Cell::Text(pop.clone())];
            row.extend(cells.iter().map(|c| match c {
                StatCell::Absent => Cell::Text("absent".into()),
                StatCell::Undefined => Cell::Empty,
                StatCell::Value(v) => Cell::Num(*v),
            }));
            out.push(row);
        }
        out
    }
}

pub(super) fn fmt_count(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// A raw value as a person would write it on an axis.
pub(crate) fn fmt_val(v: f64) -> String {
    if v.abs() >= 1000.0 {
        format!("{v:.0}")
    } else if v.abs() >= 10.0 {
        format!("{v:.1}")
    } else {
        format!("{v:.3}")
    }
}

/// How a curly quadrant was bent, for a reply.
fn curly_note(m: &crate::session::CurlyMade) -> String {
    match m.fitted {
        Some((sx, sy)) => format!(
            "Curliness fitted from the data: {} (upper arm, from {sx} slices) and {} (right arm, from {sy} slices): the arms follow the spread of the negatives as the other marker brightens{}. Change with edit_gate curliness_x / curliness_y (0 = straight).",
            fmt_val(m.kx),
            fmt_val(m.ky),
            if sx < 2 || sy < 2 { "; an arm with fewer than 2 usable slices stays straight" } else { "" }
        ),
        None => format!("Curliness {} (upper arm) and {} (right arm), as given.", fmt_val(m.kx), fmt_val(m.ky)),
    }
}

fn describe_gate(g: &Gate) -> String {
    // a set of events (an approved cluster or rule, a subsample, an imported list) has no axes: say what it is
    if let GateKind::Indexed(rows) = &g.kind {
        // short: it is repeated on every cluster line of a tree (ALTRA-36); the population name says which cluster
        return format!("event set, {} events (not a drawn gate)", rows.len());
    }
    let kind = match g.kind {
        GateKind::Rectangle => "rectangle",
        GateKind::Interval => "interval",
        GateKind::Ellipse => "ellipse",
        GateKind::Polygon => "polygon",
        GateKind::Quadrant(_) => "quadrant",
        GateKind::CurlyQuad(_) => "curly quadrant",
        GateKind::Percentile { .. } => "percentile range",
        GateKind::Tethered { .. } => "tethered range",
        GateKind::Indexed(_) => "event list",
    };
    let axes = match &g.y_chan {
        Some(y) => format!("{} × {y}", g.x_chan),
        None => g.x_chan.clone(),
    };
    format!("{kind}{} on {axes}", if g.invert { " (excluding)" } else { "" })
}

impl App {
    /// Run one assistant tool. `ask_user` is not handled here (the panel holds it until the user answers).
    ///
    /// Commands run on the UI thread: a command that panics is caught and reported to the agent as an error, so the
    /// window (or the headless session) stays usable.
    pub fn run_tool(&mut self, name: &str, input: &Json) -> ToolOutput {
        // what the user is only looking at goes back first, so the command sees (and changes) the real gates
        self.end_looks();
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.run_tool_checked(name, input))) {
            Ok(out) => out,
            Err(p) => {
                let why = p.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| p.downcast_ref::<String>().cloned()).unwrap_or_else(|| "unknown error".into());
                self.status = format!("An AI agent's command {name} failed with an internal error: {why}");
                ToolOutput::err(format!(
                    "StreamFLOW hit an internal error running {name}: {why}. The command did not finish: some of its changes may already have been made, and a file it was writing may be incomplete. Look (get_overview, get_gating_tree) before trying again."
                ))
            }
        }
    }

    /// Files and folders only where the user lets agents read and write, of the command's own kinds, never replacing
    /// a file agents did not write (unless asked to); then the command, on exactly the paths that were checked.
    fn run_tool_checked(&mut self, name: &str, input: &Json) -> ToolOutput {
        use crate::assist::folders;
        let fs = self.ai.folders.get_or_insert_with(|| if cfg!(test) { folders::Folders::anywhere() } else { crate::assist::agent_folders() }).clone();
        if name == "agent_folders" {
            return ToolOutput::ok(fs.describe());
        }
        // samples by name and population paths as one string, as an agent may write them (plan E7)
        let normalized = match self.normalize_input(name, input) {
            Ok(v) => v,
            Err(e) => return ToolOutput::err(e),
        };
        let input = &normalized;
        if self.ai.script {
            // `streamflow run` in the user's own terminal: whoever typed it can write any file anyway
            return self.dispatch_tool(name, input);
        }
        let checked = match folders::check_command(name, input, &fs, &self.ai.created, self.file.path.as_deref()) {
            Ok(c) => c,
            Err(e) => return ToolOutput::err(e),
        };
        let existed: Vec<bool> = checked.writes.iter().map(|p| p.exists()).collect();
        // a file may go in a new subfolder of an allowed folder (Documents\StreamFLOW\<experiment>\...): the whole
        // path was checked above, so making its missing folders stays inside what the user allowed
        for p in &checked.writes {
            if let Some(dir) = p.parent().filter(|d| !d.as_os_str().is_empty() && !d.exists()) {
                let _ = std::fs::create_dir_all(dir);
            }
        }
        let out = self.dispatch_tool(name, &checked.input);
        // every agent call goes in the Analysis Log (what was asked and the first line of the answer), not only the
        // ones that change the status line: a run can then be read back step by step
        if name != "job_status" && name != "wait_for_job" && name != "save_analysis_log" {
            let args = checked.input.write();
            let args = if args.chars().count() > 160 { format!("{}…", args.chars().take(160).collect::<String>()) } else { args };
            let first = out.text.lines().next().unwrap_or("").chars().take(160).collect::<String>();
            let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()) % 86_400;
            // which AI app ran it, as its MCP client named itself (clientInfo)
            let who = match &self.ai.client {
                Some(c) => {
                    if !self.ai.clients.contains(c) {
                        self.ai.clients.push(c.clone());
                    }
                    format!("Agent ({c})")
                }
                None => "Agent".to_string(),
            };
            self.record_step(name, &checked.input, &out);
            self.journal.push((format!("{:02}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60), format!("{who} · {name} {args} → {}{first}", if out.is_error { "ERROR: " } else { "" })));
        }
        for (p, existed) in checked.writes.iter().zip(existed) {
            if p.is_file() && (!out.is_error || !existed) {
                self.ai.created.insert(folders::key(p));
            }
        }
        out
    }

    pub(super) fn dispatch_tool(&mut self, name: &str, input: &Json) -> ToolOutput {
        if let Some(out) = self.run_investigate_tool(name, input) {
            return out;
        }
        if let Some(out) = self.run_comp_tool(name, input).or_else(|| self.run_refcheck_tool(name, input)).or_else(|| self.run_indexsort_tool(name, input)).or_else(|| self.run_edges_tool(name, input)).or_else(|| self.run_analysis_tool(name, input)).or_else(|| self.run_batch_tool(name, input)).or_else(|| self.run_composition_tool(name, input)).or_else(|| self.run_ot_tool(name, input)).or_else(|| self.run_adapt_tool(name, input)).or_else(|| self.run_panel_tool(name, input)).or_else(|| self.run_positivity_tool(name, input)).or_else(|| self.run_qc_tool(name, input)).or_else(|| self.run_pseudotime_tool(name, input)).or_else(|| self.run_ds_tool(name, input)).or_else(|| self.run_speclib_tool(name, input)).or_else(|| self.run_dose_tool(name, input)).or_else(|| self.run_stain_tool(name, input)).or_else(|| self.run_hyper_tool(name, input)).or_else(|| self.run_masc_tool(name, input)).or_else(|| self.run_counts_tool(name, input)).or_else(|| self.run_formula_tool(name, input)).or_else(|| self.run_imaging_tool(name, input)).or_else(|| self.run_deep_tool(name, input)).or_else(|| self.run_multiverse_tool(name, input)).or_else(|| self.run_wand_tool(name, input)).or_else(|| self.run_spread_tool(name, input)).or_else(|| self.run_gatepath_tool(name, input)).or_else(|| self.run_hyperfinder_tool(name, input)).or_else(|| self.run_scaling_tool(name, input)).or_else(|| self.run_ep17_tool(name, input)).or_else(|| self.run_vfmo_tool(name, input)).or_else(|| self.run_beadqc_tool(name, input)).or_else(|| self.run_beadarray_tool(name, input)).or_else(|| self.run_cytoglm_tool(name, input)).or_else(|| self.run_gatingtree_tool(name, input)).or_else(|| self.run_discover_tool(name, input)).or_else(|| self.run_export_tool(name, input)).or_else(|| self.run_transform_tool(name, input)).or_else(|| self.run_plate_tool(name, input)).or_else(|| self.run_module_tool(name, input)).or_else(|| self.run_annotate_tool(name, input)).or_else(|| self.run_ready_tool(name, input)).or_else(|| self.run_autogate_tool(name, input)) {
            return out;
        }
        let r = match name {
            "get_overview" => self.t_overview().map(|t| ToolOutput::ok(t).with_data(self.overview_data())),
            "get_gating_tree" => self.t_tree(input).and_then(|t| Ok(ToolOutput::ok(t).with_data(self.tree_data(input)?))),
            "view_plot" => self.t_view(input),
            "channel_summary" => self.t_channels(input).map(ToolOutput::ok),
            // a gate on All Events by mistake is worse than an error
            "create_gate" if input.get("population").is_some() && input.get("parent").is_none() => Err("create_gate takes the population to gate inside as 'parent', not 'population': nothing was made".into()),
            "create_gate" => self.t_create(input).map(ToolOutput::ok),
            "edit_gate" => self.t_edit(input).map(ToolOutput::ok),
            "rename_population" => self.t_rename(input).map(ToolOutput::ok),
            "delete_population" => self.t_delete(input).map(ToolOutput::ok),
            "apply_to_samples" => self.t_apply(input).map(ToolOutput::ok),
            "population_stats" => self.t_stats(input),
            "review_gate" => self.t_review_gate(input).map(ToolOutput::ok),
            "open_in_app" => self.t_open(input).map(ToolOutput::ok),
            "undo" => self.t_undo(input).map(ToolOutput::ok),
            "open_files" => self.t_open_files(input).map(ToolOutput::ok),
            "open_workspace" => self.t_open_workspace(input).map(ToolOutput::ok),
            "save_workspace" => self.t_save_workspace(input).map(ToolOutput::ok),
            "export_statistics" => self.t_export_stats(input).map(ToolOutput::ok),
            "set_marker" => self.t_set_marker(input).map(ToolOutput::ok),
            "set_fmo_threshold" => self.t_set_fmo(input).map(ToolOutput::ok),
            "threshold_from_group" => self.t_threshold_group(input).map(ToolOutput::ok),
            "set_panel" => self.t_set_panel(input).map(ToolOutput::ok),
            "save_analysis_log" => self.t_save_log(input).map(ToolOutput::ok),
            "read_analysis_steps" => self.t_read_steps(input),
            "replay_analysis" => self.t_replay(input),
            "new_workspace" => self.t_new_workspace(input).map(ToolOutput::ok),
            "create_boolean" => self.t_boolean(input).map(ToolOutput::ok),
            "fcs_diagnostics" => self.sample_arg(input).map(|si| ToolOutput::ok(crate::fcs_diag::report_among(self.session.samples(), si))),
            "gating_strategy" => self.t_strategy(input),
            "save_gating_template" => self.sample_arg(input).and_then(|si| self.save_gating_template(si, &text_path(input).ok_or("'path' is required")?)).map(ToolOutput::ok),
            "apply_gating_template" => (|| {
                self.need_samples()?;
                let n = self.session.samples().len();
                let samples: Vec<usize> = match input.get("samples").and_then(Json::as_arr) {
                    Some(a) if !a.is_empty() => a.iter().filter_map(|v| v.as_f64()).filter(|&v| v >= 0.0 && (v as usize) < n).map(|v| v as usize).collect(),
                    _ => (0..n).collect(),
                };
                let map: std::collections::HashMap<String, String> = input.get("channel_map").and_then(Json::as_obj).map(|m| m.iter().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect()).unwrap_or_default();
                self.apply_gating_template_mapped(&text_path(input).ok_or("'path' is required")?, &samples, input.get("compensation").and_then(Json::as_bool).unwrap_or(true), &map)
            })()
            .map(ToolOutput::ok),
            "save_certificate" => text_path(input).ok_or_else(|| "'path' is required (.json)".to_string()).and_then(|p| self.write_certificate(&p)).map(ToolOutput::ok),
            "verify_certificate" => self.t_verify_certificate(input).map(ToolOutput::ok),
            "export_flowjo_workspace" => text_path(input).ok_or_else(|| "'path' is required".to_string()).and_then(|p| self.export_flowjo_workspace(&p)).map(ToolOutput::ok),
            "check_panel" => self.sample_arg(input).map(|si| ToolOutput::ok(self.panel_report(si))),
            "screenshot" => Err("there is no window to take a picture of (headless session); use view_plot".into()),
            #[cfg(test)]
            "__test_panic" => panic!("a test asked for it"),
            other => Err(format!("unknown command '{other}'; the commands are: {}", crate::assist::tools::names().join(", "))),
        };
        r.unwrap_or_else(ToolOutput::err)
    }

    pub(super) fn need_samples(&self) -> R<()> {
        if self.session.samples().is_empty() {
            Err("No samples are loaded. Ask the user to open FCS files (File > Open) or a workspace first.".into())
        } else {
            Ok(())
        }
    }

    pub(super) fn sample_arg(&self, input: &Json) -> R<usize> {
        self.need_samples()?;
        let n = self.session.samples().len();
        match num(input, "sample") {
            None => Ok(self.ws.tree_sample.min(n - 1)),
            Some(v) if v >= 0.0 && (v as usize) < n && v.fract() == 0.0 => Ok(v as usize),
            Some(v) => Err(format!("sample {v} does not exist; samples are numbered 0 to {}", n - 1)),
        }
    }

    pub(super) fn node_at(&self, sample: usize, path: &[String]) -> R<NodeId> {
        if path.is_empty() {
            return Ok(GateTree::ROOT);
        }
        let refs: Vec<&str> = path.iter().map(String::as_str).collect();
        if let Some(n) = self.session.tree(sample).find(&refs) {
            return Ok(n);
        }
        // say where the path stops matching and what is there instead
        let t = self.session.tree(sample);
        let mut at = GateTree::ROOT;
        for (i, name) in path.iter().enumerate() {
            let kids = t.children(at).map(|c| c.to_vec()).unwrap_or_default();
            match kids.iter().find(|&&k| t.name(k).ok() == Some(name.as_str())) {
                Some(&k) => at = k,
                None => {
                    let names: Vec<String> = kids.iter().filter_map(|&k| t.name(k).ok().map(|s| format!("\"{s}\""))).collect();
                    return Err(format!(
                        "sample {sample} has no population \"{name}\" under {}; there: {}",
                        path_text(&path[..i]),
                        if names.is_empty() { "nothing".into() } else { names.join(", ") }
                    ));
                }
            }
        }
        unreachable!()
    }

    /// A channel by its name or its marker (`CD3` finds `FL1-A :: CD3`), case-insensitively.
    pub(super) fn channel_arg(&self, sample: usize, name: &str) -> R<String> {
        let s = self.session.sample(sample);
        if s.channels.iter().any(|c| c == name) {
            return Ok(name.to_string());
        }
        let low = name.to_ascii_lowercase();
        if let Some(c) = s.channels.iter().find(|c| c.to_ascii_lowercase() == low) {
            return Ok(c.clone());
        }
        let by_marker: Vec<&String> = s.channels.iter().filter(|c| self.session.marker(c).map_or(false, |m| m.to_ascii_lowercase() == low)).collect();
        // a marker on a compensated (or unmixed) detector is also the marker of the raw detector: the processed channel
        // is the one to analyse, so it is taken when the others are only its raw form
        let processed: Vec<&&String> = by_marker.iter().filter(|c| c.starts_with(crate::sample::COMP_PREFIX) || c.starts_with(crate::sample::UNMIX_PREFIX)).collect();
        if let [p] = processed.as_slice() {
            let raw = p.trim_start_matches(crate::sample::COMP_PREFIX).trim_start_matches(crate::sample::UNMIX_PREFIX);
            if by_marker.iter().all(|c| c == *p || c.as_str() == raw) {
                return Ok((**p).clone());
            }
        }
        match by_marker.as_slice() {
            [one] => Ok((*one).clone()),
            [] => Err(format!("no channel or marker \"{name}\"; channels: {}", s.channels.iter().map(|c| self.session.channel_label(c)).collect::<Vec<_>>().join(", "))),
            many => Err(format!("\"{name}\" is the marker of several channels: {}", many.iter().map(|c| c.as_str()).collect::<Vec<_>>().join(", "))),
        }
    }

    pub(super) fn scale_of(&self, sample: usize, chan: &str) -> ScaleSpec {
        self.session.default_scale_of(sample, chan)
    }

    /// How cleanly a 2-D gate's outline separates, on its parent's events: " Outline: clean (0.04)." or "".
    pub(super) fn outline_note(&mut self, si: usize, node: NodeId) -> String {
        let Some(g) = self.session.gate_of(si, node) else { return String::new() };
        let (Some(y), Some(parent)) = (g.y_chan.clone(), self.session.tree(si).parent(node).ok().flatten()) else { return String::new() };
        let Ok(pts) = self.session.population_points(si, parent, &g.x_chan, &y, &g.x_scale, &g.y_scale) else { return String::new() };
        let fin: Vec<(f64, f64)> = pts.into_iter().filter(|p| p.0.is_finite() && p.1.is_finite()).collect();
        if fin.is_empty() {
            return String::new();
        }
        let ext = |f: fn(&(f64, f64)) -> f64| fin.iter().map(f).fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), v| (a.min(v), b.max(v)));
        let ((x0, x1), (y0, y1)) = (ext(|p| p.0), ext(|p| p.1));
        let (px, py) = (0.01 * (x1 - x0).max(1e-9), 0.01 * (y1 - y0).max(1e-9));
        let grid = crate::gate_quality::DensityGrid::new(&fin, crate::density::Range { x0: x0 - px, x1: x1 + px, y0: y0 - py, y1: y1 + py });
        match grid.boundary_ratio(&g) {
            Some(r) => format!(" Outline: {} ({r:.2}).", crate::gate_quality::confidence_words(r)),
            None => String::new(),
        }
    }

    pub(super) fn pct_of_parent(&mut self, sample: usize, node: NodeId) -> (usize, f64) {
        let c = self.session.count(sample, node);
        let parent = self.session.tree(sample).parent(node).ok().flatten().map(|p| self.session.count(sample, p)).unwrap_or(self.session.sample(sample).n_events).max(1);
        (c, 100.0 * c as f64 / parent as f64)
    }

    // ---- reading ---------------------------------------------------------------------------------

    fn t_overview(&mut self) -> R<String> {
        self.need_samples()?;
        let mut out = format!("{} sample(s):\n", self.session.samples().len());
        for i in 0..self.session.samples().len() {
            let s = self.session.sample(i);
            let groups = self.session.groups_of(i).into_iter().filter(|g| g != crate::session::ALL_SAMPLES).collect::<Vec<_>>();
            out.push_str(&format!(
                "  {i}: {} - {} events{}{}{}\n",
                s.name,
                fmt_count(s.n_events),
                if s.comp.is_some() { ", compensated" } else { "" },
                if s.unmixed { ", unmixed" } else { "" },
                if groups.is_empty() { String::new() } else { format!(", groups: {}", groups.join(", ")) }
            ));
        }
        // a data file that is not the one the workspace was saved with
        self.compare_checksums(false);
        if !self.file.changed_files.is_empty() {
            let names: Vec<String> = self.file.changed_files.iter().map(|f| f.rsplit(['/', '\\']).next().unwrap_or(f).to_string()).collect();
            out.push_str(&format!("{}\n", super::workspace_file::changed_text(&names)));
        }
        if self.file.compare_sums {
            out.push_str("The data files are still being compared with the ones this workspace was saved with; call get_overview again in a moment to see whether one changed.\n");
        }
        // FlowJo applies a file's own $SPILLOVER on opening; StreamFLOW does not, so say so where it is seen first
        // files whose channels are already compensated or unmixed (FlowJo's FJComp- export) are not raw (ALTRA-2)
        let pre: Vec<usize> = (0..self.session.samples().len()).filter(|&i| self.session.sample(i).comp.is_none() && !self.session.sample(i).precompensated().is_empty()).collect();
        if let Some(&p0) = pre.first() {
            let ch = self.session.sample(p0).precompensated();
            out.push_str(&format!(
                "ALREADY COMPENSATED: {} of {} sample(s) carry channels compensated or unmixed by the software that wrote them ({} channel(s) such as {}). Gate on those; do not compensate them again. check_compensation judges them as they are (no matrix needed): where each negative population sits and whether it drifts as another marker rises.\n",
                pre.len(),
                self.session.samples().len(),
                ch.len(),
                ch.iter().take(3).cloned().collect::<Vec<_>>().join(", ")
            ));
        }
        // a sample made from images alone has no fluorescence to compensate
        let raw: Vec<usize> = (0..self.session.samples().len()).filter(|&i| self.session.sample(i).comp.is_none() && !self.session.sample(i).unmixed && !pre.contains(&i) && !self.session.sample(i).keywords.contains_key(crate::imaging::IMAGE_SOURCE_KEY)).collect();
        let with_matrix = raw.iter().filter(|&&i| matches!(self.session.sample(i).embedded_spillover(), Some(Ok(_)))).count();
        // nor has a mass cytometer
        let raw: Vec<usize> = raw.into_iter().filter(|&i| !self.session.sample(i).channels.iter().any(|c| crate::session::is_mass_channel(c))).collect();
        if !raw.is_empty() {
            out.push_str(&format!(
                "NOT COMPENSATED: {} of {} sample(s) show raw fluorescence{}. Compensate before gating on fluorescence (apply_compensation embedded uses the files' own matrices; compute_compensation builds one from single-stain controls).\n",
                raw.len(),
                self.session.samples().len(),
                if with_matrix > 0 { format!("; {with_matrix} of them carry a matrix in the file ($SPILLOVER) that is not applied") } else { String::new() }
            ));
        }
        let s0 = self.ws.tree_sample.min(self.session.samples().len() - 1);
        let (chs, ranges) = (self.session.sample(s0).channels.clone(), self.session.sample(s0).ranges.clone());
        if let Some(p) = self.panels_text() {
            out.push_str(&p);
            out.push('\n');
        }
        out.push_str(&format!("Channels (sample {s0}; name, marker, scale used for plots and gates):\n"));
        let classes = self.session.sample(s0).param_classes();
        let hide_raw = sf_core::paramclass::hide_raw_by_default(&classes);
        for (i, c) in chs.iter().enumerate() {
            let scale = match self.session.default_scale_of(s0, c) {
                ScaleSpec::Identity => "linear".to_string(),
                ScaleSpec::Logicle { .. } if !self.session.scale_defaults.contains_key(c) => "logicle".to_string(),
                other => other.to_text(),
            };
            use sf_core::paramclass::ParamClass as P;
            let kind = match classes.get(i) {
                Some(P::HwUnmixed) => " [unmixed by the instrument (BD), as written]",
                Some(P::RawDetector) if hide_raw => " [raw detector, hidden from parameter lists]",
                Some(P::Imaging) => " [imaging]",
                _ => "",
            };
            out.push_str(&format!("  {c}{} - {scale}, range {}{kind}\n", self.session.marker(c).map(|m| format!(" ({m})")).unwrap_or_default(), fmt_val(ranges[i])));
        }
        if !self.session.fmo_all().is_empty() {
            out.push_str("FMO / control thresholds set: ");
            out.push_str(&self.session.fmo_all().iter().map(|(c, f)| format!("{c} at {}", fmt_val(f.level))).collect::<Vec<_>>().join("; "));
            out.push('\n');
        }
        out.push_str(&format!("The app is showing the {} module", self.module.label()));
        if let super::workstation::Tab::Graph(id) = self.ws.tab {
            if let Some(w) = self.session.window(id) {
                let p = self.session.tree(w.sample).path(w.node).unwrap_or_default();
                out.push_str(&format!(", plot of sample {} {} on {} × {}", w.sample, path_text(&p), w.x_chan, w.y_chan));
            }
        }
        out.push('.');
        Ok(out)
    }

    fn t_tree(&mut self, input: &Json) -> R<String> {
        let si = self.sample_arg(input)?;
        let nodes = self.session.tree(si).self_and_descendants(GateTree::ROOT).map_err(|e| e.to_string())?;
        let mut out = format!("Sample {si} ({}), {} events:\n", self.session.sample(si).name, fmt_count(self.session.sample(si).n_events));
        if nodes.len() == 1 {
            out.push_str("  (no gates yet)\n");
        }
        // depth-first, parents before children, siblings in the order they were made
        let mut stack = vec![GateTree::ROOT];
        while let Some(n) = stack.pop() {
            let kids = self.session.tree(si).children(n).map(|c| c.to_vec()).unwrap_or_default();
            stack.extend(kids.iter().rev());
            if n == GateTree::ROOT {
                continue;
            }
            let depth = self.session.tree(si).depth(n).unwrap_or(1);
            let name = self.session.tree(si).name(n).unwrap_or("?").to_string();
            let what = match self.session.tree(si).kind(n) {
                Ok(NodeKind::Gate(g)) => describe_gate(g),
                Ok(_) => "boolean combination".into(),
                Err(_) => String::new(),
            };
            let (c, pct) = self.pct_of_parent(si, n);
            out.push_str(&format!("{}- {name}: {} events, {pct:.2}% of parent [{what}]\n", "  ".repeat(depth), fmt_count(c)));
        }
        Ok(out.trim_end().to_string())
    }

    fn t_view(&mut self, input: &Json) -> R<ToolOutput> {
        let si = self.sample_arg(input)?;
        let path = path_arg(input, "population")?;
        self.node_at(si, &path)?; // a clear error when the population is missing
        let x = self.channel_arg(si, text(input, "x_channel").ok_or("'x_channel' is required")?)?;
        let y = match text(input, "y_channel") {
            Some(y) => Some(self.channel_arg(si, y)?),
            None => None,
        };
        let own = self.axes_arg(input)?;
        let hist = y.is_none();
        let (req, common, cell, shared_note) = self.view_data(si, &path, &x, y.as_deref(), own, input.get("show_gates").and_then(Json::as_bool).unwrap_or(true))?;
        let yc = req.y_chan.clone();
        let xs = req.x_scale.clone();
        let cell = &cell;
        let pts = cell.points.as_ref().ok_or_else(|| cell.note.clone().unwrap_or_else(|| "nothing to plot".into()))?;
        // events piled on the chart's edges (FlowJo's "n % of events are on the chart edges")
        let (edge_text, edge_json) = self.edge_words(si, &path, &x, y.as_deref(), pts, &common.range, hist)?;
        let fig = plot_figure(&PlotSpec {
            width: 420.0,
            height: 380.0,
            captions: vec![format!("Sample {si}: {}", cell.sample.trim_end_matches(".fcs")), path_text(&path)],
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
            footer: Some(format!("{} events", fmt_count(cell.events))),
            text_scale: 1.0,
        });
        let dpi = 130.0;
        let png = crate::raster::to_png(&crate::raster::rasterize(&fig, dpi, false)?, dpi)?;
        let gates = if cell.gates.is_empty() { "no gates drawn on these axes".to_string() } else { format!("gates shown: {}", cell.gates.iter().filter_map(|g| g.label.clone()).map(|l| l.replace('\n', " ")).collect::<Vec<_>>().join(", ")) };
        let scale = |s: &ScaleSpec| match s {
            s if s.is_identity() => "linear",
            ScaleSpec::Arcsinh { .. } => "arcsinh",
            ScaleSpec::Log { .. } => "log",
            _ => "logicle",
        };
        let mut t = format!("Sample {si}, {}: {} events ({:.2}% of parent). ", path_text(&path), fmt_count(cell.events), cell.parent_pct);
        if hist {
            t.push_str(&format!("Histogram of {x} ({} axis). ", scale(&xs)));
        } else {
            t.push_str(&format!("{x} ({} axis) × {yc} ({} axis). ", scale(&xs), scale(&req.y_scale)));
        }
        t.push_str(&gates);
        t.push_str(&shared_note);
        t.push('\n');
        t.push_str(&edge_text);
        self.status = format!("AI agent looked at sample {si} {} ({x}{})", path_text(&path), y.map(|y| format!(" × {y}")).unwrap_or_default());
        Ok(ToolOutput { text: t, png: Some(png), is_error: false, data: Some(Json::obj().with("sample", Json::num(si as f64)).with("events", Json::num(cell.events as f64)).with("edges", edge_json)) })
    }

    /// view_plot's "axes" argument: shared (false, the default) or own (true).
    pub(super) fn axes_arg(&self, input: &Json) -> R<bool> {
        match text(input, "axes") {
            None | Some("shared") => Ok(false),
            Some("own") => Ok(true),
            Some(o) => Err(format!("'axes' is \"shared\" or \"own\", not \"{o}\"")),
        }
    }

    /// What view_plot draws for one sample: the request, the shared axes, the sample's points and gates, and a note
    /// on the shared range. One range per channel pair across the samples that have the population (ALTRA-13: each
    /// sample picked its own, so the same value sat at a different place on each picture); `own` fits this sample.
    pub(super) fn view_data(&mut self, si: usize, path: &[String], x: &str, y: Option<&str>, own: bool, show_gates: bool) -> R<(BatchRequest, crate::layout::PlotCommon, crate::layout::CellData, String)> {
        let hist = y.is_none();
        let yc = y.unwrap_or(x).to_string();
        let x = x.to_string();
        let (xs, ys) = (self.scale_of(si, &x), self.scale_of(si, &yc));
        let mut req = BatchRequest {
            population: path.to_vec(),
            x_chan: x.clone(),
            y_chan: yc.clone(),
            x_scale: xs,
            y_scale: ys,
            kind: if hist { PlotKind::Histogram } else { PlotKind::Pseudocolor },
            style: PlotStyle::default(),
            samples: vec![si],
            view: View::FitAll,
            show_gates,
            show_fmo: true,
        };
        let mut shared_note = String::new();
        if !own {
            let refs: Vec<&str> = path.iter().map(String::as_str).collect();
            let has = |s: &crate::sample::LoadedSample| s.channels.contains(&x) && s.channels.contains(&yc);
            let with: Vec<usize> = (0..self.session.samples().len()).filter(|&s| s != si && has(self.session.sample(s)) && (refs.is_empty() || self.session.tree(s).find(&refs).is_some())).collect();
            if !with.is_empty() {
                // at most 24 others, spread over the list, so a 90-sample workspace stays quick
                let step = with.len().div_ceil(24);
                let mut pick: Vec<usize> = with.iter().step_by(step).copied().collect();
                pick.push(si);
                if let Some(r) = self.session.shared_range(&pick, &refs, (&x, &req.x_scale), (&yc, &req.y_scale)) {
                    req.view = View::Fixed(r);
                    shared_note = format!(" Axes shared with {} other sample(s) of the workspace (axes \"own\" fits this sample alone).", pick.len() - 1);
                }
            }
        }
        let (common, mut cells) = collect(&mut self.session, &req)?;
        Ok((req, common, cells.remove(0), shared_note))
    }

    fn t_channels(&mut self, input: &Json) -> R<String> {
        let si = self.sample_arg(input)?;
        let path = path_arg(input, "population")?;
        let node = self.node_at(si, &path)?;
        let chans = input.get("channels").and_then(Json::as_arr).ok_or("'channels' is required (a list)")?;
        let mut out = format!("Sample {si}, {} ({} events):\n", path_text(&path), fmt_count(self.session.count(si, node)));
        for c in chans {
            let name = self.channel_arg(si, c.as_str().unwrap_or(""))?;
            let v: Vec<f64> = self.session.population_values(si, node, &name)?.into_iter().filter(|x| x.is_finite()).collect();
            if v.is_empty() {
                out.push_str(&format!("  {name}: no events\n"));
                continue;
            }
            let p = |q: f64| fmt_val(sf_core::stats::percentile(&v, q));
            // the valley is found on the plot's own scale (where populations separate), then given in data values
            let scale = self.scale_of(si, &name);
            let otsu = scale.build().ok().and_then(|t| {
                let d: Vec<f64> = v.iter().map(|&x| t.forward(x)).collect();
                sf_core::threshold::threshold(&d, sf_core::threshold::ThresholdMethod::Otsu).ok().map(|th| (t.inverse(th), 100.0 * sf_core::threshold::fraction_above(&d, th)))
            });
            out.push_str(&format!(
                "  {name}{}: P0.5 {} | P5 {} | P25 {} | median {} | P75 {} | P95 {} | P99.5 {} | mean {}{}\n",
                self.session.marker(&name).map(|m| format!(" ({m})")).unwrap_or_default(),
                p(0.5),
                p(5.0),
                p(25.0),
                p(50.0),
                p(75.0),
                p(95.0),
                p(99.5),
                fmt_val(sf_core::stats::mean(&v)),
                otsu.map(|(t, f)| format!(" | Otsu valley {} ({f:.1}% above)", fmt_val(t))).unwrap_or_default()
            ));
            if let Some(f) = self.session.fmo(&name) {
                let above = 100.0 * v.iter().filter(|&&x| x > f.level).count() as f64 / v.len() as f64;
                out.push_str(&format!("    control threshold {} ({}): {above:.1}% above\n", fmt_val(f.level), f.source));
            }
            // the distribution's shape on the plot's scale: peaks, the valleys between them and how deep they are
            if let Ok(t) = scale.build() {
                let d: Vec<f64> = v.iter().map(|&x| t.forward(x)).collect();
                let min_share = num(input, "min_peak_share").unwrap_or(1.0).clamp(0.0, 50.0) / 100.0;
                if let Ok(sh) = sf_core::shape::shape(&d, 1.0, min_share, 0.1) {
                    out.push_str(&format!("    {}\n", shape_text(&sh, &|x| fmt_val(t.inverse(x)))));
                }
            }
        }
        Ok(out.trim_end().to_string())
    }

    /// How much a gate's count depends on exactly where its edge was drawn, its count's confidence interval, and
    /// (with the same population in other samples) whether this sample's frequency stands out.
    fn t_review_gate(&mut self, input: &Json) -> R<String> {
        let si = self.sample_arg(input)?;
        let path = path_arg(input, "population")?;
        let r = self.review_report(si, &path)?;
        let mut out = format!(
            "{} in sample {si}: {} of {} parent events = {:.2}% of parent (95% CI {:.2}-{:.2}%, Clopper-Pearson: the counting error alone).\n",
            path_text(&path),
            fmt_count(r.n_in),
            fmt_count(r.n_parent),
            r.pct,
            r.ci.0,
            r.ci.1
        );
        out.push_str(&format!("Edge: {}.\n", r.verdict));
        let moved: Vec<String> = r.moved.iter().map(|&(m, p)| format!("{}{:.0}%: {:.2}%", if m > 0.0 { "out " } else { "in " }, 100.0 * m.abs(), p)).collect();
        out.push_str(&format!("Count with the edge moved (by % of the axis span; result as % of parent): {}.\n", moved.join(" | ")));
        out.push_str(&format!(
            "Within 1% of the edge: {:.2}% of parent events just inside, {:.2}% just outside{}.\n",
            r.edge_inside,
            r.edge_outside,
            if r.looked_at < r.parent_events { format!(" (from a seeded sample of {} of {} events)", fmt_count(r.looked_at), fmt_count(r.parent_events)) } else { String::new() }
        ));
        if let Some((med, mad)) = r.spread {
            let mine = r.freqs.iter().find(|f| f.0 == si).map_or(0.0, |f| f.2);
            let odd: Vec<String> = r.freqs.iter().filter(|f| f.2.abs() > 3.0).map(|f| format!("sample {} ({:.2}%, robust z {:+.1})", f.0, f.1, f.2)).collect();
            out.push_str(&format!(
                "Across {} samples with this population: median {:.2}% of parent (robust SD {:.2}); this sample's robust z {:+.1}. {}",
                r.freqs.len(),
                med,
                mad,
                mine,
                if odd.is_empty() { "No sample stands out (|z| > 3).".to_string() } else { format!("Standing out (|z| > 3): {}: look at their plots: the gate may not fit them.", odd.join(", ")) }
            ));
        }
        Ok(out.trim_end().to_string())
    }

    /// The numbers behind `review_gate` for the gate of `path` in sample `si`.
    pub(crate) fn review_report(&mut self, si: usize, path: &[String]) -> R<GateReview> {
        if path.is_empty() {
            return Err("All Events has no gate: name a gated population".into());
        }
        let node = self.node_at(si, path)?;
        let (gate, parent) = {
            let tree = self.session.tree(si);
            let gate = match tree.kind(node).map_err(|e| e.to_string())? {
                NodeKind::Gate(g) => g.clone(),
                NodeKind::Boolean(_) => return Err(format!("{} is a Boolean combination of other populations: review the gates it combines", path_text(path))),
                NodeKind::Root => return Err("All Events has no gate".into()),
            };
            (gate, tree.parent(node).map_err(|e| e.to_string())?.unwrap_or(GateTree::ROOT))
        };
        let on_scale = |app: &mut Self, chan: &str, spec: &ScaleSpec| -> R<Vec<f64>> {
            let t = spec.build()?;
            Ok(app.session.population_values(si, parent, chan)?.into_iter().map(|v| t.forward(v)).collect())
        };
        let xs = on_scale(self, &gate.x_chan, &gate.x_scale)?;
        let ys = match &gate.y_chan {
            Some(y) => Some(on_scale(self, y, &gate.y_scale)?),
            None => None,
        };
        let spread = |v: &[f64]| {
            let f: Vec<f64> = v.iter().copied().filter(|x| x.is_finite()).collect();
            if f.is_empty() { 0.0 } else { sf_core::stats::percentile(&f, 99.5) - sf_core::stats::percentile(&f, 0.5) }
        };
        let span = (spread(&xs), ys.as_deref().map_or(1.0, spread));
        let margins = [-0.04, -0.02, -0.01, 0.01, 0.02, 0.04];
        let r = sf_gating::review::review(&gate, &xs, ys.as_deref(), span, &margins, 200_000, 1)?;
        let (n_in, n_parent) = (self.session.count(si, node), self.session.count(si, parent));
        let pct = |c: f64| if n_parent > 0 { 100.0 * c / n_parent as f64 } else { 0.0 };
        let (lo, hi) = sf_core::ptest::clopper_pearson(n_in as u64, n_parent as u64, 0.95);
        let share = |c: usize| 100.0 * c as f64 / r.looked_at.max(1) as f64;
        // the same population across samples: does this one stand out?
        let refs: Vec<&str> = path.iter().map(String::as_str).collect();
        let mut freqs: Vec<(usize, f64, f64)> = Vec::new();
        for s in 0..self.session.samples().len() {
            let Some(n) = self.session.tree(s).find(&refs) else { continue };
            let p = self.session.tree(s).parent(n).ok().flatten().unwrap_or(GateTree::ROOT);
            let (c, cp) = (self.session.count(s, n), self.session.count(s, p));
            if cp > 0 {
                freqs.push((s, 100.0 * c as f64 / cp as f64, 0.0));
            }
        }
        let mut spread = None;
        if freqs.len() >= 3 {
            let v: Vec<f64> = freqs.iter().map(|f| f.1).collect();
            let med = sf_core::stats::median(&v);
            let mad = 1.4826 * sf_core::stats::median(&v.iter().map(|x| (x - med).abs()).collect::<Vec<_>>());
            freqs.iter_mut().for_each(|f| f.2 = if mad > 0.0 { (f.1 - med) / mad } else { 0.0 });
            spread = Some((med, mad));
        }
        Ok(GateReview {
            n_in,
            n_parent,
            pct: pct(n_in as f64),
            ci: (100.0 * lo, 100.0 * hi),
            verdict: sf_gating::review::verdict(&r).to_string(),
            moved: r.moved.iter().map(|&(m, c)| (m, pct(c))).collect(),
            edge_inside: share(r.edge_inside),
            edge_outside: share(r.edge_outside),
            looked_at: r.looked_at,
            parent_events: r.parent_events,
            freqs,
            spread,
        })
    }

    /// The samples as numbers (structuredContent of get_overview).
    fn overview_data(&self) -> Json {
        let samples = (0..self.session.samples().len())
            .map(|i| {
                let s = self.session.sample(i);
                let groups = self.session.groups_of(i).into_iter().filter(|g| g != crate::session::ALL_SAMPLES).map(Json::Str).collect();
                Json::obj()
                    .with("index", Json::num(i as f64))
                    .with("name", Json::Str(s.name.clone()))
                    .with("events", Json::num(s.n_events as f64))
                    .with("compensated", Json::Bool(s.comp.is_some()))
                    .with("unmixed", Json::Bool(s.unmixed))
                    .with("groups", Json::Arr(groups))
            })
            .collect();
        Json::obj().with("samples", Json::Arr(samples))
    }

    /// Every population of a sample as numbers (structuredContent of get_gating_tree): path, events, % of parent.
    fn tree_data(&mut self, input: &Json) -> R<Json> {
        let si = self.sample_arg(input)?;
        let nodes = self.session.tree(si).self_and_descendants(GateTree::ROOT).map_err(|e| e.to_string())?;
        let mut pops = Vec::new();
        for n in nodes.into_iter().filter(|&n| n != GateTree::ROOT) {
            let path = self.session.tree(si).path(n).map_err(|e| e.to_string())?;
            let gate = match self.session.tree(si).kind(n) {
                Ok(NodeKind::Gate(g)) => describe_gate(g),
                Ok(_) => "boolean combination".into(),
                Err(_) => String::new(),
            };
            let (c, pct) = self.pct_of_parent(si, n);
            pops.push(Json::obj().with("path", Json::Arr(path.into_iter().map(Json::Str).collect())).with("events", Json::num(c as f64)).with("pct_parent", Json::num(pct)).with("gate", Json::Str(gate)));
        }
        Ok(Json::obj().with("sample", Json::num(si as f64)).with("events", Json::num(self.session.sample(si).n_events as f64)).with("populations", Json::Arr(pops)))
    }

    fn t_stats(&mut self, input: &Json) -> R<ToolOutput> {
        let t = self.stats_rows(input)?;
        // the table as numbers too: undefined values are null, a population a sample lacks is "absent"
        let rows = t
            .rows
            .iter()
            .map(|(sample, pop, cells)| {
                let mut values = Json::obj();
                for (h, c) in t.header.iter().zip(cells) {
                    values = values.with(h, match c {
                        StatCell::Absent => Json::Str("absent".into()),
                        StatCell::Undefined => Json::Null,
                        StatCell::Value(v) => Json::num(*v),
                    });
                }
                Json::obj().with("sample", Json::Str(sample.clone())).with("population", Json::Str(pop.clone())).with("values", values)
            })
            .collect();
        let data = Json::obj().with("columns", Json::Arr(t.header.iter().cloned().map(Json::Str).collect())).with("rows", Json::Arr(rows));
        let mut out = format!("sample\tpopulation\t{}\n", t.header.join("\t"));
        for (sample, pop, cells) in &t.rows {
            let cells: Vec<String> = cells
                .iter()
                .zip(&t.is_count)
                .map(|(c, &count)| match c {
                    StatCell::Absent => "absent".to_string(),
                    StatCell::Undefined => "-".to_string(),
                    StatCell::Value(v) if count => fmt_count(*v as usize),
                    StatCell::Value(v) => format!("{v:.4}"),
                })
                .collect();
            out.push_str(&format!("{sample}\t{pop}\t{}\n", cells.join("\t")));
        }
        for n in &t.notes {
            out.push_str(&format!("note: {n}\n"));
        }
        Ok(ToolOutput::ok(out.trim_end()).with_data(data))
    }

    /// The numbers behind `population_stats` / `export_statistics`, unformatted.
    fn stats_rows(&mut self, input: &Json) -> R<StatRows> {
        self.need_samples()?;
        let n = self.session.samples().len();
        let samples: Vec<usize> = match input.get("samples").and_then(Json::as_arr) {
            Some(a) if !a.is_empty() => a.iter().map(|v| v.as_f64().filter(|&x| x >= 0.0 && (x as usize) < n).map(|x| x as usize).ok_or(format!("samples are numbered 0 to {}", n - 1))).collect::<R<_>>()?,
            _ => (0..n).collect(),
        };
        let pops: Vec<Vec<String>> = match input.get("populations").and_then(Json::as_arr) {
            Some(a) if !a.is_empty() => a.iter().map(|p| path_arg(&Json::obj().with("p", p.clone()), "p")).collect::<R<_>>()?,
            _ => return Err("'populations' is required: a list of population paths".into()),
        };
        let metrics: Vec<Metric> = input
            .get("metrics")
            .and_then(Json::as_arr)
            .ok_or("'metrics' is required")?
            .iter()
            .map(|m| parse_metric(m.as_str().unwrap_or("")))
            .collect::<R<_>>()?;
        let chan_names: Vec<String> = input.get("channels").and_then(Json::as_arr).map(|a| a.iter().filter_map(|c| c.as_str().map(str::to_string)).collect()).unwrap_or_default();
        if metrics.iter().any(|m| m.needs_channel()) && chan_names.is_empty() {
            return Err("a channel metric needs 'channels'".into());
        }
        let mut cols: Vec<(Metric, Option<String>)> = Vec::new();
        for &m in &metrics {
            if m.needs_channel() {
                for c in &chan_names {
                    cols.push((m, Some(self.channel_arg(samples[0], c)?)));
                }
            } else {
                cols.push((m, None));
            }
        }
        let header = cols
            .iter()
            .map(|(m, c)| match c {
                Some(c) => format!("{} {c}", m.label()),
                None => m.label(),
            })
            .collect();
        let is_count = cols.iter().map(|(m, _)| matches!(m, Metric::Count)).collect();
        let mut rows = Vec::new();
        let mut notes = Vec::new();
        for &si in &samples {
            let sname = self.session.sample(si).name.clone();
            let mut told: Vec<&String> = Vec::new();
            for (_, c) in &cols {
                let Some(c) = c.as_ref().filter(|c| !told.contains(c)) else { continue };
                told.push(c);
                if self.session.sample(si).channel_index(c).is_none() {
                    notes.push(format!("{sname} has no channel {c}: its cells are blank"));
                    continue;
                }
                for p in &pops {
                    let Ok(node) = self.node_at(si, p) else { continue };
                    let v = self.session.population_values(si, node, c).unwrap_or_default();
                    let (none, low) = (v.iter().filter(|x| !x.is_finite()).count(), v.iter().filter(|x| **x <= 0.0).count());
                    if none > 0 {
                        notes.push(format!("{sname} / {}: {none} of {} events have no value in {c} and were left out", path_text(p), v.len()));
                    }
                    if low > 0 && cols.iter().any(|(m, k)| *m == Metric::GeoMean && k.as_ref() == Some(c)) {
                        notes.push(format!("{sname} / {}: the geometric mean of {c} leaves out {low} of {} events (value 0 or below)", path_text(p), v.len()));
                    }
                }
            }
            for p in &pops {
                let refs: Vec<&str> = p.iter().map(String::as_str).collect();
                let node = if p.is_empty() { Some(GateTree::ROOT) } else { self.session.tree(si).find(&refs) };
                let cells: Vec<StatCell> = match node {
                    None => cols.iter().map(|_| StatCell::Absent).collect(),
                    Some(node) => cols.iter().map(|(m, c)| node_stat(&mut self.session, si, node, *m, c.as_deref().unwrap_or("")).map_or(StatCell::Undefined, StatCell::Value)).collect(),
                };
                rows.push((self.session.sample(si).name.clone(), path_text(p), cells));
            }
        }
        let chans: Vec<String> = cols.iter().filter_map(|(_, c)| c.clone()).collect();
        self.mirror_statistics_screen(&samples, &metrics, &chans, &pops);
        Ok(StatRows { header, is_count, rows, notes })
    }

    /// The Statistics screen shows the table an agent asked for (same samples, statistics, channels and
    /// populations), so the user can see and sort what was computed instead of a blank "press Compute".
    fn mirror_statistics_screen(&mut self, samples: &[usize], metrics: &[Metric], chans: &[String], pops: &[Vec<String>]) {
        let n = self.session.samples().len();
        self.stats.selected = (0..n).map(|i| samples.contains(&i)).collect();
        for (m, on) in self.stats.metrics.iter_mut() {
            *on = metrics.iter().any(|x| std::mem::discriminant(x) == std::mem::discriminant(m));
        }
        // the screen has one percentile setting: the first percentile asked for
        if let Some(Metric::Percentile(p)) = metrics.iter().find(|m| matches!(m, Metric::Percentile(_))) {
            self.stats.percentile = *p;
        }
        if let Some(first) = chans.first() {
            self.stats.channel = first.clone();
            self.stats.more_channels = chans.iter().skip(1).cloned().collect();
        }
        let wanted: Vec<String> = pops.iter().map(|p| crate::stats_table::pop_label(p)).collect();
        let all: Vec<String> = samples.first().map(|&s| self.session.tree(s).self_and_descendants(GateTree::ROOT).unwrap_or_default().into_iter().filter_map(|k| self.session.tree(s).path(k).ok()).map(|p| crate::stats_table::pop_label(&p)).collect()).unwrap_or_default();
        self.stats.hidden = all.into_iter().filter(|l| !wanted.contains(l)).collect();
        let keep = self.status.clone();
        self.compute_statistics();
        self.status = keep;
    }

    // ---- changing ---------------------------------------------------------------------------------

    /// The gate a tool's coordinates describe, in the display space of the channels' scales.
    fn gate_from(&self, si: usize, kind: &str, x: &str, y: Option<&str>, input: &Json) -> R<Gate> {
        let xs = self.scale_of(si, x);
        let tx = xs.build()?;
        let fx = |v: f64| tx.forward(v);
        let need_y = || y.ok_or_else(|| format!("a {kind} gate needs 'y_channel'"));
        let g = match kind {
            "interval" => Gate::interval(x, fx(need(input, "x_min")?), fx(need(input, "x_max")?)).map_err(|e| e.to_string())?.with_scales(xs.clone(), ScaleSpec::Identity),
            "rectangle" | "ellipse" | "polygon" | "quadrant" => {
                let yc = need_y()?;
                let ys = self.scale_of(si, yc);
                let ty = ys.build()?;
                let fy = |v: f64| ty.forward(v);
                let g = match kind {
                    "rectangle" => {
                        let (a, b, c, d) = (fx(need(input, "x_min")?), fx(need(input, "x_max")?), fy(need(input, "y_min")?), fy(need(input, "y_max")?));
                        Gate::rectangle(x, yc, a.min(b), a.max(b), c.min(d), c.max(d))
                    }
                    "ellipse" => {
                        let (a, b, c, d) = (fx(need(input, "x_min")?), fx(need(input, "x_max")?), fy(need(input, "y_min")?), fy(need(input, "y_max")?));
                        let angle = num(input, "angle_degrees").unwrap_or(0.0).to_radians();
                        Gate::ellipse(x, yc, (a + b) / 2.0, (c + d) / 2.0, (b - a).abs() / 2.0, (d - c).abs() / 2.0, angle)
                    }
                    "polygon" => {
                        let v = input.get("vertices").and_then(Json::as_arr).ok_or("a polygon needs 'vertices': [[x, y], ...]")?;
                        let pts: Vec<(f64, f64)> = v
                            .iter()
                            .map(|p| match p.as_arr() {
                                Some([a, b]) => a.as_f64().zip(b.as_f64()).map(|(a, b)| (fx(a), fy(b))).ok_or("each vertex is [x, y] numbers".to_string()),
                                _ => Err("each vertex is [x, y]".to_string()),
                            })
                            .collect::<R<_>>()?;
                        Gate::polygon(x, yc, &pts)
                    }
                    _ => unreachable!(),
                }
                .map_err(|e| e.to_string())?;
                g.with_scales(xs.clone(), ys)
            }
            other => return Err(format!("unknown gate type '{other}' (rectangle, interval, ellipse, polygon, quadrant)")),
        };
        Ok(g)
    }

    fn t_create(&mut self, input: &Json) -> R<String> {
        let si = self.sample_arg(input)?;
        let parent_path = path_arg(input, "parent")?;
        let parent = self.node_at(si, &parent_path)?;
        let kind = text(input, "type").ok_or("'type' is required")?.to_ascii_lowercase();
        let x = self.channel_arg(si, text(input, "x_channel").ok_or("'x_channel' is required")?)?;
        let y = match text(input, "y_channel") {
            Some(y) => Some(self.channel_arg(si, y)?),
            None => None,
        };
        // the gate goes where apply_to says, never silently to the app's draw target (which by default shares every
        // new gate with all samples, and so would put it on samples of another panel or other voltages)
        let saved = std::mem::replace(&mut self.session.draw_target, crate::session::DrawTarget::ThisSample);
        let made = self.create_nodes(si, parent, &parent_path, &kind, &x, y.as_deref(), input);
        self.session.draw_target = saved;
        let (made, note) = made?;
        let mut out = note.map(|n| format!("{n}\n")).unwrap_or_default();
        for &n in &made {
            let (c, pct) = self.pct_of_parent(si, n);
            let name = self.session.tree(si).name(n).unwrap_or("?").to_string();
            out.push_str(&format!("Created \"{name}\" on sample {si} under {}: {} events, {pct:.2}% of parent.{}\n", path_text(&parent_path), fmt_count(c), self.outline_note(si, n)));
            if c == 0 {
                out.push_str("  Warning: the gate holds no events; check the coordinates against the plot.\n");
            }
        }
        match text(input, "apply_to").unwrap_or("this_sample") {
            "this_sample" => {}
            target => {
                for &n in &made {
                    let p = self.session.tree(si).path(n).unwrap_or_default();
                    out.push_str(&self.apply_node(si, n, &p, target, false)?);
                    out.push('\n');
                }
            }
        }
        self.status = format!("AI agent drew a {kind} gate under {} on sample {si}. Ctrl+Z to undo.", path_text(&parent_path));
        Ok(out.trim_end().to_string())
    }

    /// The populations one create_gate call makes, in its own sample.
    #[allow(clippy::too_many_arguments)]
    fn create_nodes(&mut self, si: usize, parent: NodeId, parent_path: &[String], kind: &str, x: &str, y: Option<&str>, input: &Json) -> R<(Vec<NodeId>, Option<String>)> {
        // what the reply adds about how the gate was placed (fitted curliness, peaks, percentile edges)
        let mut note: Option<String> = None;
        let ids = if kind == "bisector" {
            let xs = self.scale_of(si, x);
            let cx = xs.build()?.forward(need(input, "x")?);
            self.session.add_bisector(si, parent, x, &xs, cx)?
        } else if kind == "quadrant" {
            let yc = y.ok_or("a quadrant needs 'y_channel'")?;
            let (xs, ys) = (self.scale_of(si, x), self.scale_of(si, yc));
            let (cx, cy) = (xs.build()?.forward(need(input, "x")?), ys.build()?.forward(need(input, "y")?));
            self.session.add_quadrants(si, parent, (x, &xs), (yc, &ys), cx, cy)?
        } else if kind == "curly_quadrant" {
            let yc = y.ok_or("a curly quadrant needs 'y_channel'")?;
            let (xs, ys) = (self.scale_of(si, x), self.scale_of(si, yc));
            let (cx, cy) = (xs.build()?.forward(need(input, "x")?), ys.build()?.forward(need(input, "y")?));
            let made = self.session.add_curly_quads(si, parent, (x, &xs), (yc, &ys), cx, cy, num(input, "curliness_x"), num(input, "curliness_y"))?;
            note = Some(curly_note(&made));
            made.nodes
        } else if kind == "auto_quadrant" {
            let yc = y.ok_or("an automatic quadrant needs 'y_channel'")?;
            let (xs, ys) = (self.scale_of(si, x), self.scale_of(si, yc));
            let curly = input.get("curly").and_then(Json::as_bool).unwrap_or(false);
            let (ids, (dx, dy), made) = self.session.auto_quadrant(si, parent, (x, &xs), (yc, &ys), curly)?;
            note = Some(format!("Crosshair at the valleys: {x} = {}, {yc} = {}.{}", fmt_val(dx), fmt_val(dy), made.as_ref().map(curly_note).map(|n| format!(" {n}")).unwrap_or_default()));
            ids
        } else if kind == "merged_quadrant" {
            let pair = input.get("bisectors").and_then(Json::as_arr).filter(|a| a.len() == 2).ok_or("a merged quadrant needs 'bisectors': [[path of a half of the x bisector], [path of a half of the y bisector]]")?;
            let mut nodes = Vec::new();
            for p in pair {
                let path: Vec<String> = p.as_arr().ok_or("each bisector is a population path (a list of names)")?.iter().filter_map(|s| s.as_str().map(str::to_string)).collect();
                nodes.push(self.node_at(si, &path)?);
            }
            let curly = input.get("curly").and_then(Json::as_bool).unwrap_or(false);
            let (ids, made) = self.session.merge_bisectors(si, nodes[0], nodes[1], curly)?;
            if let Some(m) = made {
                note = Some(curly_note(&m));
            }
            ids
        } else if kind == "peaks" {
            let xs = self.scale_of(si, x);
            let max = num(input, "max_peaks").unwrap_or(8.0).clamp(2.0, 32.0) as usize;
            let (ids, peaks) = self.session.add_peak_gates(si, parent, x, &xs, max)?;
            note = Some(format!("{} peak(s) at {} (data values); gates meet at the valleys between them and hold every event.", peaks.len(), peaks.iter().map(|&p| fmt_val(p)).collect::<Vec<_>>().join(", ")));
            ids
        } else if kind == "percentile" || kind == "tethered" {
            let name = text(input, "name").ok_or("'name' is required")?.to_string();
            let xs = self.scale_of(si, x);
            let id = if kind == "percentile" {
                self.session.add_percentile_gate(si, parent, x, &xs, num(input, "low_percentile").unwrap_or(0.0), num(input, "high_percentile").unwrap_or(100.0), &name)?
            } else {
                self.session.add_tethered_gate(si, parent, x, &xs, need(input, "percentile")?, num(input, "factor").unwrap_or(1.0), &name)?
            };
            let g = self.session.gate_of(si, id).ok_or("the gate is gone")?;
            let t = g.x_scale.build()?;
            let edge = |v: f64| if v.abs() >= 1e250 { "open".to_string() } else { fmt_val(t.inverse(v)) };
            let mut n = format!("Edges on this sample: {} to {} (data values); they are recomputed from the parent on every sample it is applied to.", edge(g.xs[0]), edge(g.xs[1]));
            // a factor times a percentile at or below zero moves the edge the wrong way: 2 x a median of -31.6 is -63.2,
            // below the median, and the gate keeps more than half the events, not fewer (uncompensated BV421 on a
            // Treg tube, 2026-12-10)
            if kind == "tethered" {
                let factor = num(input, "factor").unwrap_or(1.0);
                let lo = g.xs[0];
                if lo.abs() < 1e250 && factor != 1.0 && t.inverse(lo) <= 0.0 {
                    n.push_str(&format!(" Note: the parent's P{} on this sample is at or below zero, so {factor} x it lies {} it, not {}; a tethered gate is meant for a percentile above zero (compensate first, or tie it to a higher percentile).", fmt_val(num(input, "percentile").unwrap_or(50.0)), if factor > 1.0 { "below" } else { "above" }, if factor > 1.0 { "above" } else { "below" }));
                }
            }
            note = Some(n);
            vec![id]
        } else {
            let name = text(input, "name").ok_or("'name' is required")?.to_string();
            let taken = self.session.tree(si).children(parent).map(|c| c.iter().any(|&k| self.session.tree(si).name(k).ok() == Some(name.as_str()))).unwrap_or(false);
            if taken {
                return Err(format!("\"{name}\" already exists under {}; choose another name, or use edit_gate to change it", path_text(parent_path)));
            }
            let gate = self.gate_from(si, kind, x, y, input)?;
            vec![self.session.paste_gate(si, parent, gate, &name)?]
        };
        Ok((ids, note))
    }

    /// A curly quad moves by its centre (`x`, `y`, data values) and re-bends by `curliness_x` / `curliness_y`; its
    /// four populations change together (one undo step).
    fn edit_curly(&mut self, si: usize, node: NodeId, path: &[String], old: &Gate, input: &Json) -> R<String> {
        let (tx, ty) = (old.x_scale.build()?, old.y_scale.build()?);
        let (cx, cy) = (num(input, "x").map(|v| tx.forward(v)), num(input, "y").map(|v| ty.forward(v)));
        let (kx, ky) = (num(input, "curliness_x"), num(input, "curliness_y"));
        if [cx, cy, kx, ky].iter().all(Option::is_none) {
            return Err("a curly quadrant is changed by its centre 'x', 'y' (data values) and/or 'curliness_x', 'curliness_y' (0 = straight)".into());
        }
        let set = self.session.curly_set(si, node);
        let before: Vec<usize> = set.iter().map(|&k| self.session.count(si, k)).collect();
        self.agent_edit(si, node, input, |s| s.edit_curly_quads(si, node, cx, cy, kx, ky))?;
        let now = self.session.gate_of(si, node).ok_or("the curly quadrant is gone")?;
        let parent = path[..path.len().saturating_sub(1)].to_vec();
        let mut out = format!("Changed the curly quadrant under \"{}\" on sample {si}: centre {} = {}, {} = {}; curliness {} (upper arm), {} (right arm).\n", path_text(&parent), old.x_chan, fmt_val(tx.inverse(now.xs[0])), old.y_chan.clone().unwrap_or_default(), fmt_val(ty.inverse(now.ys[0])), fmt_val(now.xs[1]), fmt_val(now.ys[1]));
        for (&k, b) in set.iter().zip(before) {
            let name = self.session.tree(si).name(k).unwrap_or("?").to_string();
            let (_, pct) = self.pct_of_parent(si, k);
            out.push_str(&format!("  \"{name}\": {} → {} events ({pct:.2}% of parent)\n", fmt_count(b), fmt_count(self.session.count(si, k))));
        }
        self.status = format!("AI agent changed a curly quadrant under '{}' on sample {si}. Ctrl+Z to undo.", path_text(&parent));
        out.push_str(self.reach_note(si, node, input).unwrap_or_default().trim_start());
        Ok(out.trim_end().to_string())
    }

    /// A percentile gate takes new `low_percentile` / `high_percentile`; a tethered gate a new `percentile` / `factor`.
    fn edit_dynamic(&mut self, si: usize, node: NodeId, path: &[String], old: &Gate, input: &Json) -> R<String> {
        let mut g = old.clone();
        g.kind = match old.kind {
            GateKind::Percentile { lo, hi } => GateKind::Percentile { lo: num(input, "low_percentile").unwrap_or(lo), hi: num(input, "high_percentile").unwrap_or(hi) },
            GateKind::Tethered { pct, factor } => GateKind::Tethered { pct: num(input, "percentile").unwrap_or(pct), factor: num(input, "factor").unwrap_or(factor) },
            _ => unreachable!(),
        };
        if g.kind == old.kind {
            return Err("give the new 'low_percentile' / 'high_percentile' (percentile gate) or 'percentile' / 'factor' (tethered gate)".into());
        }
        let before = self.session.count(si, node);
        let after = self.agent_edit(si, node, input, |s| s.edit_gate(si, node, g))?;
        let (_, pct) = self.pct_of_parent(si, node);
        let now = self.session.gate_of(si, node).ok_or("the gate is gone")?;
        let t = now.x_scale.build()?;
        let edge = |v: f64| if v.abs() >= 1e250 { "open".to_string() } else { fmt_val(t.inverse(v)) };
        self.status = format!("AI agent changed '{}' on sample {si}: {before} → {after} events. Ctrl+Z to undo.", path_text(path));
        Ok(format!("Changed \"{}\" on sample {si}: {} → {} events ({pct:.2}% of parent); edges here {} to {} (data values).", path_text(path), fmt_count(before), fmt_count(after), edge(now.xs[0]), edge(now.xs[1])) + &self.reach_note(si, node, input).unwrap_or_default())
    }

    fn t_edit(&mut self, input: &Json) -> R<String> {
        let si = self.sample_arg(input)?;
        let path = path_arg(input, "population")?;
        let node = self.node_at(si, &path)?;
        let old = self.session.gate_of(si, node).ok_or("that population has no gate to edit (All Events or a boolean)")?;
        if input.get("clone_same_named").and_then(Json::as_bool) == Some(true) {
            let geometry = ["x", "y", "x_min", "x_max", "y_min", "y_max", "vertices", "angle_degrees", "curliness_x", "curliness_y", "low_percentile", "high_percentile", "percentile", "factor"];
            if geometry.iter().any(|k| input.get(k).is_some()) {
                return Err("clone_same_named copies the gate as it is now: call edit_gate once to change it, then again with only clone_same_named".into());
            }
            let changed = self.session.sync_same_named(si, node)?;
            if changed.is_empty() {
                return Ok(format!("No other gate named \"{}\" with the same type and channels differs from it in sample {si}; nothing changed.", path.last().map_or("", String::as_str)));
            }
            let lines: Vec<String> = changed
                .iter()
                .map(|&k| {
                    let p = self.session.tree(si).path(k).unwrap_or_default();
                    let (c, pct) = self.pct_of_parent(si, k);
                    format!("  {}: {} events ({pct:.2}% of parent)", path_text(&p), fmt_count(c))
                })
                .collect();
            self.status = format!("AI agent cloned '{}' onto {} same-named gate(s) on sample {si}. Ctrl+Z to undo.", path_text(&path), changed.len());
            return Ok(format!("Cloned \"{}\" onto {} same-named gate(s) in sample {si} (one undo step):\n{}", path_text(&path), changed.len(), lines.join("\n")));
        }
        let kind = match old.kind {
            GateKind::Rectangle => "rectangle",
            GateKind::Interval => "interval",
            GateKind::Ellipse => "ellipse",
            GateKind::Polygon => "polygon",
            GateKind::Quadrant(_) => return self.edit_quadrant(si, node, &path, &old, input),
            GateKind::CurlyQuad(_) => return self.edit_curly(si, node, &path, &old, input),
            GateKind::Percentile { .. } | GateKind::Tethered { .. } => return self.edit_dynamic(si, node, &path, &old, input),
            GateKind::Indexed(_) => return Err("an event-list population has no geometry to edit".into()),
        };
        let mut g = self.gate_from(si, kind, &old.x_chan.clone(), old.y_chan.clone().as_deref(), input)?;
        // it keeps the scales it was drawn on when those differ from the defaults
        if g.x_scale != old.x_scale || g.y_scale != old.y_scale && old.y_chan.is_some() {
            return Err("this gate was drawn on a non-default axis scale; edit it in the app instead".into());
        }
        g.invert = old.invert;
        g.edges = old.edges;
        let copies = self.gate_copies(si, &path, &old);
        let before = self.session.count(si, node);
        let after = self.agent_edit(si, node, input, |s| s.edit_gate(si, node, g.clone()))?;
        let (_, pct) = self.pct_of_parent(si, node);
        self.status = format!("AI agent changed '{}' on sample {si}: {before} → {after} events. Ctrl+Z to undo.", path_text(&path));
        let mut out = format!("Changed \"{}\" on sample {si}: {} → {} events ({pct:.2}% of parent).{}", path_text(&path), fmt_count(before), fmt_count(after), self.outline_note(si, node));
        if let Some(note) = self.reach_note(si, node, input) {
            out.push_str(&note);
            return Ok(out);
        }
        if input.get("all_samples").and_then(Json::as_bool).unwrap_or(false) {
            let mut done = Vec::new();
            for (s, n) in copies {
                // a group-owned copy already followed through its group
                if self.session.gate_of(s, n).as_ref() == Some(&g) {
                    continue;
                }
                let b = self.session.count(s, n);
                let a = self.session.edit_gate(s, n, g.clone())?;
                done.push(format!("{s}: {} → {}", fmt_count(b), fmt_count(a)));
            }
            out.push_str(&format!("\nThe same change on {} other sample(s) with this gate{}", done.len(), if done.is_empty() { ".".to_string() } else { format!(" (events): {}", done.join(", ")) }));
        } else {
            out.push_str(&self.copies_note(si, &copies, &g));
        }
        Ok(out)
    }

    /// Other samples holding a copy of the gate at `path` (same population path, same gate type, same channels),
    /// e.g. made by apply_to_samples: an edit on one sample does not reach them unless the agent asks for it.
    ///
    /// A group-owned gate's copies are that group's members only; a sample whose gate another group owns keeps its
    /// own on purpose (batch-specific positions) and is never a "copy left" (ALTRA-23).
    fn gate_copies(&self, si: usize, path: &[String], old: &Gate) -> Vec<(usize, NodeId)> {
        let refs: Vec<&str> = path.iter().map(String::as_str).collect();
        let owner = self.session.tree(si).find(&refs).and_then(|n| self.session.gate_owner(si, n)).map(|o| o.group);
        let members = owner.as_deref().map(|g| self.session.member_indices(g));
        (0..self.session.samples().len())
            .filter(|&s| s != si)
            .filter(|s| members.as_ref().map_or(true, |m| m.contains(s)))
            .filter(|&s| match self.session.tree(s).find(&refs).and_then(|n| self.session.gate_owner(s, n)) {
                Some(o) => Some(&o.group) == owner.as_ref(),
                None => owner.is_none(),
            })
            .filter_map(|s| {
                let n = self.session.tree(s).find(&refs)?;
                let g = self.session.gate_of(s, n)?;
                (std::mem::discriminant(&g.kind) == std::mem::discriminant(&old.kind) && g.x_chan == old.x_chan && g.y_chan == old.y_chan).then_some((s, n))
            })
            .collect()
    }

    /// An agent's edit of a gate: it reaches every sample that shares the gate (ALTRA-22; one with its own position
    /// keeps it, as when a person drags), only this one with `only_this_sample`, and every copy with `all_samples`.
    /// One undo step.
    fn agent_edit<T>(&mut self, si: usize, node: NodeId, input: &Json, f: impl FnOnce(&mut crate::session::Session) -> R<T>) -> R<T> {
        let on = |k: &str| input.get(k).and_then(Json::as_bool).unwrap_or(false);
        if on("only_this_sample") {
            return self.session.only_here(f);
        }
        let all = on("all_samples");
        self.session.wherever_shared(|s| {
            let out = f(s)?;
            if all && s.gate_owner(si, node).is_some() {
                s.update_group_from(si, node)?;
            }
            Ok(out)
        })
    }

    /// What [`App::agent_edit`] reached, for a gate a group owns: the line to add to the answer.
    fn reach_note(&self, si: usize, node: NodeId, input: &Json) -> Option<String> {
        let h = self.session.sharing(si, node)?;
        let name = if h.group == crate::session::ALL_SAMPLES { "all samples".to_string() } else { format!("group '{}'", h.group) };
        let list = |v: &[usize]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>().join(", ");
        if input.get("only_this_sample").and_then(Json::as_bool).unwrap_or(false) {
            return Some(format!("\nOnly sample {si} changed (only_this_sample): it now has its own position of this gate, shared by {name}. Pass all_samples true to use a position everywhere."));
        }
        if h.own.contains(&si) {
            return Some(format!("\nOnly sample {si} changed: it has its own position of this gate, shared by {name}. Pass all_samples true to use this position on every member."));
        }
        let n = h.samples.len() - 1 - h.own.len();
        let kept = if h.own.is_empty() { String::new() } else { format!(" Sample(s) {} have their own position and keep it (all_samples true changes them too).", list(&h.own)) };
        Some(format!("\nThe gate belongs to {name}: the same change was made on its {n} other member(s).{kept} Read their counts with population_stats."))
    }

    /// "Only sample N changed": the copies on other samples that still differ from the edited gate.
    fn copies_note(&self, si: usize, copies: &[(usize, NodeId)], now: &Gate) -> String {
        let left: Vec<String> = copies.iter().filter(|&&(s, n)| self.session.gate_of(s, n).as_ref() != Some(now)).map(|(s, _)| s.to_string()).collect();
        if left.is_empty() {
            return String::new();
        }
        format!("\nOnly sample {si} changed: sample(s) {} have their own copy of this gate and keep the old position. Pass all_samples true to make the same change on them, or apply_to_samples again.", left.join(", "))
    }

    /// A quadrant moves as a whole: its crosshair goes to the data values `x`, `y` (on the scales it was drawn on)
    /// and its four populations keep their names and what is gated below them (one undo step).
    fn edit_quadrant(&mut self, si: usize, node: NodeId, path: &[String], old: &Gate, input: &Json) -> R<String> {
        let (x, y) = match (input.get("x").and_then(Json::as_f64), input.get("y").and_then(Json::as_f64)) {
            (Some(x), Some(y)) => (x, y),
            _ => return Err("a quadrant is moved by its crosshair: give 'x' and 'y' (data values); its four populations move together".into()),
        };
        let (cx, cy) = (old.x_scale.build()?.forward(x), old.y_scale.build()?.forward(y));
        let set = self.session.quadrant_set(si, node);
        let before: Vec<usize> = set.iter().map(|&k| self.session.count(si, k)).collect();
        let copies = self.gate_copies(si, path, old);
        self.agent_edit(si, node, input, |s| s.move_quadrants(si, node, cx, cy))?;
        let parent = path[..path.len().saturating_sub(1)].to_vec();
        let mut out = format!("Moved the quadrant under \"{}\" on sample {si} to x = {x}, y = {y}:\n", path_text(&parent));
        for (&k, b) in set.iter().zip(before) {
            let name = self.session.tree(si).name(k).unwrap_or("?").to_string();
            let (_, pct) = self.pct_of_parent(si, k);
            out.push_str(&format!("  \"{name}\": {} → {} events ({pct:.2}% of parent)\n", fmt_count(b), fmt_count(self.session.count(si, k))));
        }
        self.status = format!("AI agent moved a quadrant under '{}' on sample {si}. Ctrl+Z to undo.", path_text(&parent));
        let now = self.session.gate_of(si, node).ok_or("the quadrant is gone")?;
        if let Some(note) = self.reach_note(si, node, input) {
            out.push_str(note.trim_start());
            return Ok(out.trim_end().to_string());
        }
        if input.get("all_samples").and_then(Json::as_bool).unwrap_or(false) {
            let mut done = Vec::new();
            for (s, n) in copies {
                if self.session.gate_of(s, n).as_ref() == Some(&now) {
                    continue;
                }
                self.session.move_quadrants(s, n, cx, cy)?;
                done.push(s.to_string());
            }
            out.push_str(&format!("The same crosshair on {} other sample(s){}", done.len(), if done.is_empty() { ".".to_string() } else { format!(": {}. Read their counts with population_stats.", done.join(", ")) }));
        } else {
            out.push_str(&self.copies_note(si, &copies, &now));
        }
        Ok(out.trim_end().to_string())
    }

    fn t_rename(&mut self, input: &Json) -> R<String> {
        let si = self.sample_arg(input)?;
        let path = path_arg(input, "population")?;
        let node = self.node_at(si, &path)?;
        if node == GateTree::ROOT {
            return Err("All Events cannot be renamed".into());
        }
        let new = text(input, "new_name").ok_or("'new_name' is required")?.to_string();
        self.session.rename(si, node, &new)?;
        self.status = format!("AI agent renamed '{}' to '{new}' on sample {si}.", path_text(&path));
        Ok(format!("Renamed \"{}\" to \"{new}\" on sample {si}.", path_text(&path)))
    }

    fn t_delete(&mut self, input: &Json) -> R<String> {
        // the same population in every sample that has it (copies left in many samples took one call each)
        if input.get("all_samples").and_then(Json::as_bool).unwrap_or(false) {
            let path = path_arg(input, "population")?;
            if path.is_empty() {
                return Err("All Events cannot be deleted".into());
            }
            let refs: Vec<&str> = path.iter().map(String::as_str).collect();
            // counted before and after: deleting a group-owned copy removes it from the whole group at once, and
            // counting the calls reported 3 samples for a gate on 90 (ALTRA-24)
            let had: Vec<usize> = (0..self.session.samples().len()).filter(|&s| self.session.tree(s).find(&refs).is_some()).collect();
            if had.is_empty() {
                return Err(format!("no sample has \"{}\"", path_text(&path)));
            }
            let release = match text(input, "group") {
                Some("release") => true,
                Some("delete") | None => false,
                Some(o) => return Err(format!("'group' is \"delete\" or \"release\", not \"{o}\"")),
            };
            let mut refused = Vec::new();
            for s in had.clone() {
                let Some(node) = self.session.tree(s).find(&refs) else { continue };
                let r = match self.session.gate_owner(s, node) {
                    Some(o) if release => {
                        self.session.delete_from_group(s, node, crate::session::GroupDelete::ToSamples)?;
                        self.status = format!("AI agent: '{}' released to the samples of group '{}'.", path_text(&path), o.group);
                        return Ok(format!("\"{}\" is no longer owned by the group '{}': every sample keeps its own copy. Nothing was deleted; call again to delete the copies.", path_text(&path), o.group));
                    }
                    Some(_) => self.session.delete_from_group(s, node, crate::session::GroupDelete::Entirely).map(|_| ()),
                    None => self.session.delete(s, node).map(|_| ()),
                };
                if let Err(e) = r {
                    refused.push(e);
                }
            }
            refused.dedup();
            if had.iter().all(|&s| self.session.tree(s).find(&refs).is_some()) && !refused.is_empty() {
                return Err(refused.join("; "));
            }
            let gone: Vec<usize> = had.into_iter().filter(|&s| self.session.tree(s).find(&refs).is_none()).collect();
            self.status = format!("AI agent deleted '{}' from {} sample(s).", path_text(&path), gone.len());
            let left = if refused.is_empty() { String::new() } else { format!(" Not deleted: {}", refused.join("; ")) };
            return Ok(format!("Deleted \"{}\" (and what was gated below it) from {} sample(s): {:?}. Each sample can undo its own.{left}", path_text(&path), gone.len(), gone));
        }
        let si = self.sample_arg(input)?;
        let path = path_arg(input, "population")?;
        let node = self.node_at(si, &path)?;
        if node == GateTree::ROOT {
            return Err("All Events cannot be deleted".into());
        }
        // a gate given to a group (apply_to) belongs to the group: the agent says what happens to every copy
        if let Some(owner) = self.session.gate_owner(si, node) {
            use crate::session::GroupDelete;
            let (mode, what) = match text(input, "group") {
                Some("delete") => (GroupDelete::Entirely, "deleted from every sample of"),
                Some("release") => (GroupDelete::ToSamples, "released to the samples of"),
                Some(o) => return Err(format!("'group' is \"delete\" or \"release\", not \"{o}\"")),
                None => {
                    return Err(format!(
                        "\"{}\" belongs to the group '{}' (it was applied to it). Pass group \"delete\" to remove it, and what is gated below it, from every sample of the group, or group \"release\" to leave every sample its own copy, which can then be deleted or edited on its own.",
                        path_text(&path),
                        owner.group
                    ))
                }
            };
            let removed = self.session.delete_from_group(si, node, mode)?;
            self.status = format!("AI agent: '{}' {what} group '{}'.", path_text(&path), owner.group);
            return Ok(match mode {
                GroupDelete::ToSamples => format!("\"{}\" is no longer owned by the group '{}': every sample keeps its own copy.", path_text(&path), owner.group),
                _ => format!("Deleted \"{}\" from {removed} sample(s) of the group '{}' (each sample can undo its own copy); it is kept where a sample had changed it.", path_text(&path), owner.group),
            });
        }
        let removed = self.session.delete(si, node)?;
        self.status = format!("AI agent deleted '{}' on sample {si}. Ctrl+Z to undo.", path_text(&path));
        Ok(format!("Deleted \"{}\" from sample {si} ({removed} population(s) including those below it). Undo brings it back.", path_text(&path)))
    }

    fn apply_node(&mut self, si: usize, node: NodeId, path: &[String], target: &str, children: bool) -> R<String> {
        let group = match target {
            "all" | "all_samples" | "All Samples" => crate::session::ALL_SAMPLES.to_string(),
            g if self.session.groups.iter().any(|x| x.name == g) => g.to_string(),
            g => return Err(format!("no sample group \"{g}\"; groups: {}", self.session.groups.iter().map(|x| x.name.clone()).collect::<Vec<_>>().join(", "))),
        };
        // a subtree reports how many gates it copied; the agent is told how many samples received them
        let (n, what, skipped) = if children {
            let (gates, skipped) = self.session.apply_subtree_to_group(si, node, &group)?;
            let members = self.session.member_indices(&group);
            let samples = members.into_iter().filter(|&s| s != si && self.node_at(s, path).is_ok()).count();
            (samples, format!(" and the gates below it ({gates} gate(s))"), skipped)
        } else {
            (self.session.apply_to_group(si, node, &group)?, String::new(), vec![])
        };
        self.session.evaluate_all(&self.session.member_indices(&group));
        let mut out = format!("Applied \"{}\"{what} to {n} sample(s) of {}.", path_text(path), if group == crate::session::ALL_SAMPLES { "all samples".to_string() } else { format!("group {group}") });
        if !skipped.is_empty() {
            out.push_str(&format!(" Not placed: {}.", skipped.join("; ")));
        }
        // members that did not receive it: they lack the parent population (ALTRA-37: skipped silently)
        let parent = &path[..path.len().saturating_sub(1)];
        let missing: Vec<String> = self.session.member_indices(&group).into_iter().filter(|&s| s != si && self.node_at(s, path).is_err()).map(|s| format!("{s} {}", self.session.sample(s).name)).collect();
        if !missing.is_empty() {
            out.push_str(&format!(
                " {} member(s) did not receive it because they have no \"{}\" to put it under: {}{}. Apply the parent first (apply_to_samples with include_children), or gate them on their own.",
                missing.len(),
                if parent.is_empty() { "All Events".to_string() } else { path_text(parent) },
                missing.iter().take(10).cloned().collect::<Vec<_>>().join(", "),
                if missing.len() > 10 { ", ..." } else { "" }
            ));
        }
        // the copies whose share of the parent is far from the source's: a control tube, another panel, or a gate
        // that does not fit that sample (validation 2026-12-06: CD69 tubes at 9% against 65% went unnoticed)
        let mut paths = vec![path.to_vec()];
        if children {
            let tree = self.session.tree(si);
            let mut stack = tree.children(node).map(|c| c.to_vec()).unwrap_or_default();
            while let Some(c) = stack.pop() {
                if let Ok(p) = tree.path(c) {
                    paths.push(p);
                }
                stack.extend(tree.children(c).map(|k| k.to_vec()).unwrap_or_default());
            }
        }
        let members = self.session.member_indices(&group);
        let far = self.share_outliers(si, &paths, &members);
        if !far.is_empty() {
            const SHOWN: usize = 12;
            let more = if far.len() > SHOWN { format!(" and {} more", far.len() - SHOWN) } else { String::new() };
            out.push_str(&format!(
                " Check these copies: their share of the parent is far from sample {si}'s (20 points or 3-fold apart): {}{more}. A control tube, another panel or a gate that does not fit the sample are the usual causes; view_plot them.",
                far.into_iter().take(SHOWN).collect::<Vec<_>>().join("; ")
            ));
        }
        Ok(out)
    }

    /// For each population path, the member samples where it holds a share of its parent far from the source
    /// sample's: 20 percentage points apart, or 3-fold apart when the larger share is at least 1%.
    fn share_outliers(&mut self, si: usize, paths: &[Vec<String>], members: &[usize]) -> Vec<String> {
        let mut out = Vec::new();
        for p in paths {
            let Ok(src) = self.node_at(si, p) else { continue };
            let (_, ref_pct) = self.pct_of_parent(si, src);
            for &s in members {
                if s == si {
                    continue;
                }
                let Ok(n) = self.node_at(s, p) else { continue };
                let (_, pct) = self.pct_of_parent(s, n);
                let (hi, lo) = (pct.max(ref_pct), pct.min(ref_pct));
                if (pct - ref_pct).abs() >= 20.0 || (hi >= 1.0 && hi / lo.max(0.01) >= 3.0) {
                    out.push(format!("sample {s} ({}) {} {pct:.1}% against {ref_pct:.1}%", self.session.sample(s).name, path_text(p)));
                }
            }
        }
        out
    }

    fn t_apply(&mut self, input: &Json) -> R<String> {
        let si = self.sample_arg(input)?;
        let path = path_arg(input, "population")?;
        let node = self.node_at(si, &path)?;
        if node == GateTree::ROOT {
            return Err("pick a gated population to apply".into());
        }
        let target = text(input, "target").unwrap_or("all_samples").to_string();
        let out = self.apply_node(si, node, &path, &target, input.get("include_children").and_then(Json::as_bool).unwrap_or(false))?;
        self.status = format!("AI agent: {out}");
        Ok(out)
    }

    fn t_open(&mut self, input: &Json) -> R<String> {
        let si = self.sample_arg(input)?;
        let path = path_arg(input, "population")?;
        let node = self.node_at(si, &path)?;
        let x = match text(input, "x_channel") {
            Some(c) => Some(self.channel_arg(si, c)?),
            None => None,
        };
        let y = match text(input, "y_channel") {
            Some(c) => Some(self.channel_arg(si, c)?),
            None => None,
        };
        self.module = super::Module::Workstation;
        let id = self.open_tab(si, node)?;
        let (xs, ys) = (x.as_ref().map(|c| self.scale_of(si, c)), y.as_ref().map(|c| self.scale_of(si, c)));
        if let Some(w) = self.session.window_mut(id) {
            if let (Some(c), Some(s)) = (x, xs) {
                w.x_chan = c;
                w.x_scale = s;
            }
            if let (Some(c), Some(s)) = (y, ys) {
                w.y_chan = c;
                w.y_scale = s;
            }
        }
        self.ws.tree_sample = si;
        if let Some(g) = self.ws.graphs.get_mut(&id) {
            g.range = None; // refit to the new axes
        }
        Ok(format!("Opened sample {si} {} in the app.", path_text(&path)))
    }

    // ---- files ----------------------------------------------------------------------------------------

    fn t_open_files(&mut self, input: &Json) -> R<String> {
        let paths: Vec<std::path::PathBuf> = input.get("paths").and_then(Json::as_arr).ok_or("'paths' is required (a list of file paths)")?.iter().filter_map(|p| p.as_str().map(std::path::PathBuf::from)).collect();
        if paths.is_empty() {
            return Err("give at least one path".into());
        }
        if let Some(missing) = paths.iter().find(|p| !p.is_file()) {
            return Err(format!("no such file: {}", missing.display()));
        }
        let before = self.session.samples().len();
        let tables = paths.iter().filter(|p| crate::csv_events::is_table(p)).count();
        let (wsp, fcs): (Vec<_>, Vec<_>) = paths.into_iter().partition(|p| p.extension().map_or(false, |e| e.eq_ignore_ascii_case("wsp")));
        let mut notes = Vec::new();
        if !fcs.is_empty() {
            self.load_files(&fcs);
            notes.push(self.status.clone());
        }
        for w in &wsp {
            // the FCS files a FlowJo workspace names are read only from the folders agents may read
            let folders = self.ai.folders.clone().unwrap_or_else(crate::assist::agent_folders);
            self.session.load_guard = Some(Box::new(move |p: &std::path::Path| folders.check(p, false)));
            self.import_flowjo_path(w);
            self.session.load_guard = None;
            notes.push(self.status.clone());
        }
        let after = self.session.samples().len();
        let mut out = format!("{} Samples now: {after} (new: {}).", notes.join(" "), (before..after).map(|i| format!("{i} {}", self.session.sample(i).name)).collect::<Vec<_>>().join(", "));
        if tables > 0 {
            out.push_str(" A CSV or TSV table carries no keywords, compensation matrix or channel ranges: the ranges are assumed (2^18, or more where the data need it), and nothing in the file says whether its values were already compensated or transformed. Check with the user if it matters.");
            for i in before..after {
                self.session.sample(i).repairs.iter().filter(|r| r.starts_with("CSV: ")).for_each(|r| out.push_str(&format!("\n{}: {}.", self.session.sample(i).name, &r[5..])));
            }
        }
        // files of more than one panel in the first batch: say which samples carry which channels
        if before == 0 && after > 0 {
            if let Some(p) = self.panels_text() {
                out.push_str(&format!("\n{p}"));
            }
        }
        // another experiment added to an open one: one workspace holds one experiment (markers, gates, groups and
        // the log belong to it), so say so before the two get mixed
        if before > 0 && after > before {
            let fluor = |s: &crate::sample::LoadedSample| -> Vec<String> { super::comp_view::fluor_detectors(s.base_channels()) };
            let old: Vec<Vec<String>> = (0..before).map(|i| fluor(self.session.sample(i))).collect();
            let foreign: Vec<String> = (before..after).filter(|&i| !old.contains(&fluor(self.session.sample(i)))).map(|i| self.session.sample(i).name.clone()).collect();
            if !foreign.is_empty() {
                out.push_str(&format!(" Note: {} of the new file(s) have other fluorescence channels than the samples already open ({}...). If they are another experiment, analyse it in its own workspace: save_workspace, then new_workspace, then open_files — markers, gates, groups and the log then stay with their own data.", foreign.len(), foreign.first().cloned().unwrap_or_default()));
            }
        }
        Ok(out)
    }

    /// The fluorescence detector sets (panels) of the open samples, when there is more than one: which samples carry
    /// which channels. None for a single panel. A batch of files read on two cytometers or with two naming schemes
    /// (FITC-A vs Alexa Fluor 488-A) must be gated per panel, and nothing else told the agent so.
    pub(super) fn panels_text(&self) -> Option<String> {
        let mut sets: Vec<(Vec<String>, Vec<usize>)> = Vec::new();
        for i in 0..self.session.samples().len() {
            let d = super::comp_view::fluor_detectors(self.session.sample(i).base_channels());
            match sets.iter_mut().find(|(k, _)| *k == d) {
                Some((_, v)) => v.push(i),
                None => sets.push((d, vec![i])),
            }
        }
        if sets.len() < 2 {
            return None;
        }
        let ranges = |v: &[usize]| -> String {
            let mut out: Vec<String> = Vec::new();
            let mut k = 0;
            while k < v.len() {
                let mut e = k;
                while e + 1 < v.len() && v[e + 1] == v[e] + 1 {
                    e += 1;
                }
                out.push(if e == k { v[k].to_string() } else { format!("{}-{}", v[k], v[e]) });
                k = e + 1;
            }
            out.join(", ")
        };
        Some(format!(
            "The samples have {} different fluorescence channel sets (panels or naming schemes); gate and compensate each on its own channels:\n{}",
            sets.len(),
            sets.iter().enumerate().map(|(k, (d, v))| format!("  panel {}: samples {} - {}", k + 1, ranges(v), if d.is_empty() { "no fluorescence channels".to_string() } else { d.join(", ") })).collect::<Vec<_>>().join("\n")
        ))
    }

    /// An FMO tube's percentile as the channel's positivity threshold, recorded for the app (plots draw it, get_overview
    /// lists it, cluster naming uses it), with the share above it in the same population of every stained sample.
    /// A positivity threshold from a group of control tubes pooled (e.g. the unstimulated tubes), per stratum (e.g. per
    /// batch), and optionally a bisector at it in every sample of that stratum (ALTRA-16: done by hand per tube).
    fn t_threshold_group(&mut self, input: &Json) -> R<String> {
        let group = text(input, "group").ok_or("'group' is required: the sample group of control tubes (e.g. the unstimulated tubes)")?.to_string();
        if self.session.group(&group).is_none() {
            return Err(format!("there is no sample group '{group}'"));
        }
        let controls = self.session.member_indices(&group);
        if controls.is_empty() {
            return Err(format!("the group '{group}' has no loaded samples"));
        }
        let path = path_arg(input, "population")?;
        let refs: Vec<&str> = path.iter().map(String::as_str).collect();
        let ch = self.channel_arg(controls[0], text(input, "channel").ok_or("'channel' is required")?)?;
        let pct = input.get("percentile").and_then(Json::as_f64).unwrap_or(99.0);
        if !(0.0..=100.0).contains(&pct) {
            return Err("the percentile must be between 0 and 100".into());
        }
        let place = input.get("place_bisectors").and_then(Json::as_bool).unwrap_or(false);
        let all: Vec<usize> = (0..self.session.samples().len()).collect();
        let strata: Vec<(String, Vec<usize>)> = match input.get("strata").and_then(Json::as_arr) {
            Some(a) if !a.is_empty() => a
                .iter()
                .map(|v| {
                    let g = v.as_str().ok_or("strata are sample group names")?;
                    if self.session.group(g).is_none() {
                        return Err(format!("there is no sample group '{g}'"));
                    }
                    Ok((g.to_string(), self.session.member_indices(g)))
                })
                .collect::<R<_>>()?,
            _ => vec![("all samples".to_string(), all.clone())],
        };
        for i in 0..strata.len() {
            for j in i + 1..strata.len() {
                if let Some(s) = strata[i].1.iter().find(|s| strata[j].1.contains(s)) {
                    return Err(format!("sample {s} is in both '{}' and '{}': strata must not overlap", strata[i].0, strata[j].0));
                }
            }
        }
        let label = self.session.channel_label(&ch);
        let mut out = format!("{label} threshold = the {pct}th percentile of \"{}\" pooled over the '{group}' tubes{}:\n", path_text(&path), if strata.len() > 1 { ", per stratum" } else { "" });
        let mut placed = 0;
        let mut problems: Vec<String> = Vec::new();
        for (name, members) in &strata {
            let tubes: Vec<usize> = controls.iter().copied().filter(|c| members.contains(c)).collect();
            let mut pooled = Vec::new();
            let mut used = 0;
            for &t in &tubes {
                if !self.session.sample(t).channels.contains(&ch) {
                    continue;
                }
                let node = if refs.is_empty() { Some(GateTree::ROOT) } else { self.session.tree(t).find(&refs) };
                if let Some(nd) = node {
                    if let Ok(v) = self.session.population_values(t, nd, &ch) {
                        if !v.is_empty() {
                            pooled.extend(v.into_iter().filter(|x| x.is_finite()));
                            used += 1;
                        }
                    }
                }
            }
            if pooled.len() < 100 {
                out.push_str(&format!("  {name}: not set: {} event(s) from {used} of {} control tube(s), fewer than 100\n", pooled.len(), tubes.len()));
                continue;
            }
            let level = sf_core::stats::percentile(&pooled, pct);
            out.push_str(&format!("  {name}: {} (from {} events of {used} tube(s))\n", fmt_val(level), fmt_count(pooled.len())));
            if place {
                for &s in members {
                    let node = if refs.is_empty() { Some(GateTree::ROOT) } else { self.session.tree(s).find(&refs) };
                    let Some(nd) = node else { continue };
                    if !self.session.sample(s).channels.contains(&ch) {
                        continue;
                    }
                    let sc = self.scale_of(s, &ch);
                    let at = sc.build()?.forward(level);
                    // each sample gets its own stratum's cut: not copied to the draw target's group, which would put
                    // the first sample's cut in every sample
                    let target = std::mem::replace(&mut self.session.draw_target, crate::session::DrawTarget::ThisSample);
                    let r = self.session.add_bisector(s, nd, &ch, &sc, at);
                    self.session.draw_target = target;
                    match r {
                        Ok(_) => placed += 1,
                        Err(e) => problems.push(format!("{s} {}: {e}", self.session.sample(s).name)),
                    }
                }
            }
        }
        if place {
            let outside: Vec<usize> = all.iter().copied().filter(|s| !strata.iter().any(|(_, m)| m.contains(s))).collect();
            out.push_str(&format!("Bisectors placed under \"{}\" in {placed} sample(s), each at its own stratum's threshold.", path_text(&path)));
            if !problems.is_empty() {
                out.push_str(&format!(" Not placed: {}.", problems.join("; ")));
            }
            if !outside.is_empty() && strata.len() > 1 {
                out.push_str(&format!(" Not in any stratum, so not gated: sample(s) {}.", outside.iter().map(|s| s.to_string()).collect::<Vec<_>>().join(", ")));
            }
            self.status = format!("AI agent placed {label} bisectors from the '{group}' tubes in {placed} sample(s).");
        } else {
            out.push_str("Nothing was changed; place_bisectors true puts a bisector at each stratum's threshold in its samples.");
        }
        Ok(out.trim_end().to_string())
    }

    fn t_set_fmo(&mut self, input: &Json) -> R<String> {
        let si = self.sample_arg(input)?;
        let path = path_arg(input, "population")?;
        let node = self.node_at(si, &path)?;
        let ch = self.channel_arg(si, text(input, "channel").ok_or("'channel' is required")?)?;
        let pct = input.get("percentile").and_then(Json::as_f64).unwrap_or(99.5);
        let name = self.session.sample(si).name.clone();
        let fmo_like = crate::positivity::is_fmo_name(&name) || crate::positivity::looks_like_control_tube(&name);
        let level = self.session.set_fmo_from_population(si, node, &ch, pct)?;
        let mut out = format!("FMO threshold for {} = {} (the {pct}th percentile of {} events of \"{}\" in sample {si} {name}).", self.session.channel_label(&ch), fmt_val(level), fmt_count(self.session.count(si, node)), path_text(&path));
        if !fmo_like {
            out.push_str(" Caution: this sample is not named as an FMO or control tube; a threshold from a stained sample is not an FMO threshold.");
        }
        let refs: Vec<&str> = path.iter().map(String::as_str).collect();
        // each gate's share of its parent along the path, in percent
        let shares = |session: &mut crate::session::Session, s: usize| -> Option<Vec<(f64, usize)>> {
            let nodes: Vec<_> = (0..=refs.len()).map(|k| session.tree(s).find(&refs[..k])).collect::<Option<_>>()?;
            let counts: Vec<usize> = nodes.iter().map(|&n| session.count(s, n)).collect();
            Some(counts.windows(2).map(|w| (if w[0] > 0 { 100.0 * w[1] as f64 / w[0] as f64 } else { 0.0 }, w[0])).collect())
        };
        let mine = shares(&mut self.session, si);
        let (mut rows, mut settings, mut misfit) = (Vec::new(), Vec::new(), Vec::new());
        for s in 0..self.session.samples().len() {
            if s == si || crate::positivity::is_control_sample(self.session.sample(s)) || !self.session.sample(s).channels.contains(&ch) {
                continue;
            }
            let Some(n) = self.session.tree(s).find(&refs) else { continue };
            let sname = self.session.sample(s).name.trim_end_matches(".fcs").to_string();
            if let Some(f) = self.session.fraction_above_fmo(s, n, &ch) {
                rows.push(format!("  {s} {sname}: {:.2} %", 100.0 * f));
            }
            // validation M-3: a control recorded at other detector settings does not describe this sample
            if let Some(d) = crate::fcs_diag::settings_differ(self.session.sample(si), self.session.sample(s)).filter(|d| !d.is_empty()) {
                let more = if d.len() > 4 { format!(", and {} more", d.len() - 4) } else { String::new() };
                settings.push(format!("{s} {sname} ({}{more})", d[..d.len().min(4)].join(", ")));
            }
            // ... and gates that hold a very different share of their parent in the control do not fit it
            if let (Some(a), Some(b)) = (&mine, shares(&mut self.session, s)) {
                for (k, ((pa, na), (pb, nb))) in a.iter().zip(&b).enumerate() {
                    let (hi, lo) = (pa.max(*pb), pa.min(*pb));
                    if *na >= 50 && *nb >= 50 && hi >= 5.0 && hi >= 2.0 * lo {
                        misfit.push(format!("\"{}\" holds {pa:.1} % of its parent here, {pb:.1} % in {s} {sname}", refs[k]));
                        break;
                    }
                }
            }
        }
        if !settings.is_empty() {
            out.push_str(&format!(
                "\nCAUTION: this control was recorded at different detector settings from {} stained sample(s): {}. A threshold from it does not carry over to them; use a control recorded with the samples (fcs_diagnostics lists the settings).",
                settings.len(),
                settings.join("; ")
            ));
        }
        if !misfit.is_empty() {
            out.push_str(&format!("\nCAUTION: the gates may not fit this control tube: {}. View the gates on this tube before trusting the threshold.", misfit.join("; ")));
        }
        if !rows.is_empty() {
            out.push_str(&format!("\nAbove it, in \"{}\" of each stained sample:\n{}", path_text(&path), rows.join("\n")));
        }
        self.status = format!("AI agent set the FMO threshold of {ch} from sample {si}.");
        Ok(out)
    }

    /// Close everything and start an empty workspace (each experiment in its own). Refused while there is unsaved
    /// work unless the agent says to discard it.
    fn t_new_workspace(&mut self, input: &Json) -> R<String> {
        let discard = input.get("discard_unsaved").and_then(Json::as_bool).unwrap_or(false);
        if self.has_unsaved_changes() && !discard {
            return Err("the open workspace has unsaved changes: save_workspace (and save_analysis_log) first, or pass discard_unsaved true if the user agreed to lose them".into());
        }
        let had = self.session.samples().len();
        self.new_workspace_now();
        self.status = "New workspace (opened by an AI agent).".into();
        Ok(format!("Started an empty workspace ({had} sample(s) closed). The Analysis Log starts afresh too. Load the next experiment with open_files or open_workspace."))
    }

    fn t_open_workspace(&mut self, input: &Json) -> R<String> {
        let path = std::path::PathBuf::from(text(input, "path").ok_or("'path' is required")?);
        if self.has_unsaved_changes() {
            return Err("the open workspace has unsaved changes; save them first (save_workspace) or ask the user".into());
        }
        if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("wsp")) {
            return Err(format!("{} is a FlowJo workspace: load the FCS files it names and then it with open_files (paths: the .fcs files and the .wsp)", path.display()));
        }
        // a file that cannot be read or is not a workspace leaves the open one as it was
        let text = std::fs::read_to_string(&path).map_err(|e| format!("could not read {}: {e}", path.display()))?;
        super::workspace_file::readable_workspace(&text).map_err(|e| format!("could not open {}: {e}", path.display()))?;
        // a workspace replaces what is open, as File > Open does
        self.new_workspace_now();
        // the FCS files the workspace names are read only from the folders agents may read
        let folders = self.ai.folders.clone().unwrap_or_else(crate::assist::agent_folders);
        self.session.load_guard = Some(Box::new(move |p: &std::path::Path| folders.check(p, false)));
        let opened = self.open_workspace_path(&path);
        self.session.load_guard = None;
        let notes = opened?;
        let n = self.session.samples().len();
        Ok(format!("Opened {}: {n} sample(s).{}", path.display(), if notes.is_empty() { String::new() } else { format!(" Notes: {}", notes.join("; ")) }))
    }

    fn t_save_workspace(&mut self, input: &Json) -> R<String> {
        let path = match text(input, "path") {
            Some(p) => std::path::PathBuf::from(p),
            None => self.file.path.clone().ok_or("this workspace has never been saved; give a 'path' ending in .sfw")?,
        };
        if path.extension().map_or(true, |e| !e.eq_ignore_ascii_case("sfw")) {
            return Err("a StreamFLOW workspace file ends in .sfw".into());
        }
        self.write_workspace(&path)?;
        Ok(format!("Saved the workspace to {}.", path.display()))
    }

    fn t_export_stats(&mut self, input: &Json) -> R<String> {
        let path = std::path::PathBuf::from(text(input, "path").ok_or("'path' is required")?);
        let table = self.stats_rows(input)?;
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        let bytes = if ext == "xlsx" { crate::office::xlsx_sheets(&self.stats_workbook(input, &table)?)? } else { table.to_csv().into_bytes() };
        std::fs::write(&path, bytes).map_err(|e| format!("could not write {}: {e}", path.display()))?;
        Ok(format!(
            "Wrote {} row(s) to {}{}.",
            table.rows.len(),
            path.display(),
            if ext == "xlsx" { " (sheets: Statistics, Definitions, Samples with each file's SHA-256, Hierarchy, About with the methods)" } else { "" }
        ))
    }

    /// The sheets of an exported statistics workbook (plan A9): the numbers, what each statistic is, the files they
    /// came from (with SHA-256, so a reader can check they have the same data), every population's gate, and the
    /// methods.
    fn stats_workbook(&mut self, input: &Json, table: &StatRows) -> R<Vec<(String, Vec<Vec<crate::office::Cell>>)>> {
        use crate::office::Cell;
        let t = |s: &str| Cell::Text(s.to_string());
        let n = self.session.samples().len();
        let samples: Vec<usize> = match input.get("samples").and_then(Json::as_arr) {
            Some(a) if !a.is_empty() => a.iter().filter_map(|v| v.as_f64()).filter(|&x| x >= 0.0 && (x as usize) < n).map(|x| x as usize).collect(),
            _ => (0..n).collect(),
        };
        let mut defs = vec![vec![t("statistic"), t("code"), t("definition")]];
        for m in input.get("metrics").and_then(Json::as_arr).unwrap_or(&[]) {
            if let Ok(metric) = parse_metric(m.as_str().unwrap_or("")) {
                defs.push(vec![Cell::Text(metric.label()), Cell::Text(metric.code().unwrap_or_default()), Cell::Text(metric.definition())]);
            }
        }
        let mut files = vec![vec![t("sample"), t("name"), t("file"), t("events"), t("SHA-256")]];
        for &si in &samples {
            let s = self.session.sample(si);
            let (file, hash) = match &s.path {
                Some(p) => (p.display().to_string(), crate::methods_refs::file_sha256(p).unwrap_or_else(|| "could not read the file".into())),
                None => ("(not from a file)".to_string(), String::new()),
            };
            files.push(vec![Cell::Num(si as f64), Cell::Text(s.name.clone()), Cell::Text(file), Cell::Num(s.n_events as f64), Cell::Text(hash)]);
        }
        let mut hier = vec![vec![t("sample"), t("population"), t("gate"), t("x channel"), t("y channel"), t("count"), t("% of parent")]];
        for &si in &samples {
            let name = self.session.sample(si).name.clone();
            let nodes = self.session.tree(si).self_and_descendants(sf_gating::GateTree::ROOT).map_err(|e| e.to_string())?;
            for node in nodes.into_iter().skip(1) {
                let tree = self.session.tree(si);
                let path = tree.path(node).unwrap_or_default().join(" > ");
                let (kind, x, y) = match tree.kind(node) {
                    Ok(sf_gating::NodeKind::Gate(g)) => (
                        match &g.kind {
                            sf_gating::GateKind::Rectangle => "rectangle".to_string(),
                            sf_gating::GateKind::Interval => "interval".to_string(),
                            sf_gating::GateKind::Ellipse => "ellipse".to_string(),
                            sf_gating::GateKind::Polygon => "polygon".to_string(),
                            sf_gating::GateKind::Quadrant(_) => "quadrant".to_string(),
                            sf_gating::GateKind::CurlyQuad(_) => "curly quadrant".to_string(),
                            sf_gating::GateKind::Percentile { lo, hi } => format!("percentile range {lo}-{hi}"),
                            sf_gating::GateKind::Tethered { pct, factor } => format!("tethered range {factor} x P{pct}"),
                            sf_gating::GateKind::Indexed(_) => "event list (clusters, rules)".to_string(),
                        },
                        g.x_chan.clone(),
                        g.y_chan.clone().unwrap_or_default(),
                    ),
                    Ok(sf_gating::NodeKind::Boolean(_)) => ("boolean".to_string(), String::new(), String::new()),
                    _ => (String::new(), String::new(), String::new()),
                };
                let (c, pct) = self.pct_of_parent(si, node);
                hier.push(vec![Cell::Text(name.clone()), Cell::Text(path), Cell::Text(kind), Cell::Text(x), Cell::Text(y), Cell::Num(c as f64), Cell::Num(pct)]);
            }
        }
        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let mut about = vec![vec![t("item"), t("value")]];
        about.push(vec![t("program"), Cell::Text(format!("StreamFLOW {}", env!("CARGO_PKG_VERSION")))]);
        about.push(vec![t("written (seconds since 1970, UTC)"), Cell::Num(secs as f64)]);
        if let Some(w) = &self.file.path {
            about.push(vec![t("workspace"), Cell::Text(w.display().to_string())]);
        }
        for line in self.methods_text().lines().filter(|l| !l.trim().is_empty()) {
            about.push(vec![t("methods"), Cell::Text(line.to_string())]);
        }
        Ok(vec![("Statistics".into(), table.to_cells()), ("Definitions".into(), defs), ("Samples".into(), files), ("Hierarchy".into(), hier), ("About".into(), about)])
    }

    /// The whole Analysis Log as a file: the methods paragraph (files, compensation, markers, gating hierarchy, every
    /// step with its time, the agent's calls included) and the app's warnings.
    /// Check a certificate in a fresh session of its own (the open analysis is not touched); the FCS files it reads
    /// must be in the folders agents may read.
    fn t_verify_certificate(&mut self, input: &Json) -> R<String> {
        let path = text_path(input).ok_or("'path' is required (the certificate, .json)")?;
        let data = text(input, "data_folder").map(std::path::PathBuf::from);
        let mut fresh = super::App::new();
        fresh.set_headless();
        if !self.ai.script {
            if let Some(d) = data.as_ref().filter(|d| !crate::session::is_plain_local_path(d)) {
                return Err(format!("refused: data_folder must be a full path on this computer, not '{}'", d.display()));
            }
            let folders = self.ai.folders.clone().unwrap_or_else(crate::assist::agent_folders);
            fresh.session.load_guard = Some(Box::new(move |p: &std::path::Path| folders.check(p, false)));
        }
        let v = fresh.verify_certificate(&path, data.as_deref())?;
        Ok(v.report)
    }

    fn t_save_log(&mut self, input: &Json) -> R<String> {
        let path = std::path::PathBuf::from(text(input, "path").ok_or("'path' is required (.md, .txt or .html)")?);
        let mut doc = String::from("StreamFLOW analysis log\n=======================\n\n");
        if !self.ai.clients.is_empty() {
            doc.push_str(&format!("AI agents in this session (as their MCP clients named themselves): {}\n\n", self.ai.clients.join(", ")));
        }
        let methods = self.methods_text();
        doc.push_str(&methods);
        doc.push_str(&crate::methods_refs::miflowcyt_checklist(&self.session, &methods));
        if !self.session.log.is_empty() {
            doc.push_str("\nWarnings and notes from the app:\n");
            for l in &self.session.log {
                doc.push_str(&format!("  {l}\n"));
            }
        }
        doc.push_str(&self.steps_log_block());
        if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("html")) {
            doc = self.report_page(&methods, &doc)?;
        }
        std::fs::write(&path, &doc).map_err(|e| format!("could not write {}: {e}", path.display()))?;
        Ok(format!("Saved the analysis log ({} steps) to {}.", self.journal.len(), path.display()))
    }

    /// Name a whole panel in one call: {"markers": {"FITC-A": "CD3", "PE-A": "CD4", ...}}. Every channel is checked
    /// before any is named, so a typo changes nothing.
    fn t_set_panel(&mut self, input: &Json) -> R<String> {
        self.need_samples()?;
        let Some(Json::Obj(m)) = input.get("markers") else {
            return Err("'markers' is required: {\"channel\": \"marker\", ...} (an empty marker clears it)".into());
        };
        let mut plan = Vec::new();
        for (asked, marker) in m.iter() {
            let chan = match (0..self.session.samples().len()).find_map(|i| self.channel_arg(i, asked).ok()) {
                Some(c) => c,
                None => self.channel_arg(0, asked)?,
            };
            plan.push((chan, marker.as_str().unwrap_or("").trim().to_string()));
        }
        let mut out = Vec::new();
        for (chan, marker) in plan {
            self.session.set_marker(&chan, if marker.is_empty() { None } else { Some(&marker) });
            out.push(if marker.is_empty() { format!("{chan}: cleared") } else { format!("{chan} = {marker}") });
        }
        self.status = format!("AI agent named {} channel(s).", out.len());
        Ok(format!("Panel set: {}.", out.join(", ")))
    }

    fn t_set_marker(&mut self, input: &Json) -> R<String> {
        self.need_samples()?;
        let asked = text(input, "channel").ok_or("'channel' is required")?;
        // markers are named per channel across the workspace; the channel may belong to any loaded panel, not only
        // sample 0's (sample 0's error lists its channels when no sample has it)
        let chan = match (0..self.session.samples().len()).find_map(|i| self.channel_arg(i, asked).ok()) {
            Some(c) => c,
            None => self.channel_arg(0, asked)?,
        };
        let marker = input.get("marker").and_then(Json::as_str).unwrap_or("").trim().to_string();
        self.session.set_marker(&chan, if marker.is_empty() { None } else { Some(&marker) });
        Ok(if marker.is_empty() { format!("{chan} has no marker name now.") } else { format!("{chan} is now labelled {marker}.") })
    }

    fn t_boolean(&mut self, input: &Json) -> R<String> {
        let si = self.sample_arg(input)?;
        let samples: Vec<usize> = if input.get("all_samples").and_then(Json::as_bool).unwrap_or(false) { (0..self.session.samples().len()).collect() } else { vec![si] };
        if let Some(e) = text(input, "expression") {
            if input.get("op").is_some() || input.get("populations").is_some() {
                return Err("give either 'expression', or 'op' with 'populations', not both".into());
            }
            let parent = input.get("parent").map(|_| path_arg(input, "parent")).transpose()?;
            return self.make_expression(si, &samples, parent, e, text(input, "name"));
        }
        let op = text(input, "op").and_then(super::boolean_view::Op::parse).ok_or("'op' must be and, or, not or combinations (or give an 'expression')")?;
        let pops: Vec<Vec<String>> = input.get("populations").and_then(Json::as_arr).ok_or("'populations' is required: a list of population paths")?.iter().map(|p| path_arg(&Json::obj().with("p", p.clone()), "p")).collect::<R<_>>()?;
        for p in &pops {
            self.node_at(si, p)?; // a clear error naming what is there instead
        }
        let parent = match input.get("parent") {
            Some(_) => path_arg(input, "parent")?,
            None => super::boolean_view::default_parent(&pops),
        };
        self.node_at(si, &parent)?;
        self.make_boolean(&samples, &parent, op, &pops, text(input, "name"), input.get("include_all_negative").and_then(Json::as_bool).unwrap_or(false))
    }

    fn t_strategy(&mut self, input: &Json) -> R<ToolOutput> {
        let si = self.sample_arg(input)?;
        let steps = self.strategy_steps(si);
        let fig = self.strategy_figure(si, 4, 200.0)?;
        let dpi = super::assistant_export::max_dpi(fig.width, fig.height).min(90.0).floor().max(10.0);
        let png = crate::raster::to_png(&crate::raster::rasterize(&fig, dpi, false)?, dpi)?;
        let mut text = format!("Gating strategy of sample {si}, {} step(s):
", steps.len());
        for (i, s) in steps.iter().enumerate() {
            text.push_str(&format!("  {}. {} on {}{}: {}
", i + 1, path_text(&s.parent), s.x.0, s.y.as_ref().map(|y| format!(" × {}", y.0)).unwrap_or_default(), s.gates.join(", ")));
        }
        if let Some(p) = text_path(input) {
            text.push_str(&self.save_strategy_for_agent(si, &p)?);
        }
        Ok(ToolOutput { text: text.trim_end().to_string(), png: Some(png), is_error: false, data: None })
    }

    fn t_undo(&mut self, input: &Json) -> R<String> {
        // without a sample: the newest change of the session, wherever it was made (the sample shown in the app's
        // tree is often not the one the agent just changed)
        let si = if input.get("sample").is_none() {
            self.need_samples()?;
            self.session.last_changed_sample().ok_or("nothing to undo: no sample has a change to take back")?
        } else {
            self.sample_arg(input)?
        };
        if !self.session.can_undo(si) {
            return Err(format!("nothing to undo on sample {si}"));
        }
        self.do_undo(si);
        Ok(format!("Undid the last change on sample {si} (a change of several samples goes back in all of them). {}", self.status))
    }
}

pub fn parse_metric(m: &str) -> R<Metric> {
    Metric::from_code(m)
}

/// Counts as the tools print them (for tests).
#[cfg(test)]
pub fn fmt_count_for_tests(n: usize) -> String {
    fmt_count(n)
}

#[cfg(test)]
mod export_statistics_tests {
    use super::*;

    #[test]
    fn exported_statistics_have_plain_numbers_and_names_that_cannot_run_as_formulas() {
        let mut app = App::new();
        let ev: Vec<f32> = (0..3000).flat_map(|i| [(i % 1000) as f32 * 100.0, 1.0]).collect();
        app.session.add_sample(crate::sample::LoadedSample::synthetic("=evil.fcs", &["FSC-A", "SSC-A"], vec![262_144.0; 2], ev));
        let g = app.run_tool("create_gate", &Json::parse(r#"{"parent":[],"name":"+SUM(A1)","type":"interval","x_channel":"FSC-A","x_min":-1,"x_max":1000000}"#).unwrap());
        assert!(!g.is_error, "{}", g.text);
        let dir = std::env::temp_dir().join(format!("sf-xstats-{}", crate::assist::bridge::new_token()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("s.csv");
        let args = |p: &std::path::Path| Json::parse(&format!(r#"{{"path":{},"populations":[["+SUM(A1)"]],"metrics":["count","mean"],"channels":["FSC-A"]}}"#, Json::Str(p.display().to_string()).write())).unwrap();
        let r = app.run_tool("export_statistics", &args(&path));
        assert!(!r.is_error, "{}", r.text);
        let csv = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = csv.lines().collect();
        assert_eq!(lines[0], "sample,population,Count,Mean FSC-A");
        assert!(lines[1].starts_with("'=evil.fcs,'+SUM(A1),3000,"), "{csv}");
        assert!(!csv.contains("3,000") && !csv.contains('"'), "a count is a plain number: {csv}");
        // the chat text keeps its readable thousands separator
        let shown = app.run_tool("population_stats", &Json::parse(r#"{"populations":[["+SUM(A1)"]],"metrics":["count","mean"],"channels":["FSC-A"]}"#).unwrap());
        assert!(shown.text.contains("3,000"), "{}", shown.text);
        // Excel: the count is a number cell, the names are text
        let x = dir.join("s.xlsx");
        assert!(!app.run_tool("export_statistics", &args(&x)).is_error);
        let sheet = String::from_utf8_lossy(&std::fs::read(&x).unwrap()).into_owned();
        assert!(sheet.contains("<v>3000</v>") && sheet.contains("=evil.fcs</t>"), "{sheet}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// One line on a distribution's shape: its peaks with their share of events, the valleys between neighbouring
/// peaks (where to cut, how deep the dip is, the share below) and the bimodality coefficient. `at` turns a
/// position on the plot's scale into data values.
pub(crate) fn shape_text(sh: &sf_core::shape::Shape, at: &dyn Fn(f64) -> String) -> String {
    let peaks: Vec<String> = sh.peaks.iter().map(|p| format!("{} ({:.1}%)", at(p.at), 100.0 * p.share)).collect();
    let mut t = format!("shape: {} peak{} at {}", sh.peaks.len(), if sh.peaks.len() == 1 { "" } else { "s" }, peaks.join(", "));
    for v in &sh.valleys {
        t.push_str(&format!("; valley at {} ({} dip, depth {:.2}; {:.1}% below)", at(v.at), sf_core::shape::depth_word(v.depth), v.depth, 100.0 * v.below));
    }
    t.push_str(&format!("; skewness {:.2}; bimodality coefficient {:.2} ({})", sh.skewness, sh.bimodality, if sh.bimodality > 5.0 / 9.0 { "above 0.555: two modes or a heavy tail" } else { "below 0.555: one mode" }));
    t
}

/// `review_gate`'s numbers for one gate in one sample.
#[derive(Clone, Debug)]
pub(crate) struct GateReview {
    pub n_in: usize,
    pub n_parent: usize,
    /// % of parent, and its exact 95% interval (Clopper-Pearson), in %.
    pub pct: f64,
    pub ci: (f64, f64),
    pub verdict: String,
    /// (edge move as a share of the axis span, + = outward; % of parent with the edge there).
    pub moved: Vec<(f64, f64)>,
    /// % of the parent events looked at lying within 1% of the edge, inside and outside.
    pub edge_inside: f64,
    pub edge_outside: f64,
    pub looked_at: usize,
    pub parent_events: usize,
    /// Every sample with this population: (sample, % of parent, robust z; 0 when fewer than 3 samples).
    pub freqs: Vec<(usize, f64, f64)>,
    /// (median % of parent, robust SD) across samples, when 3 or more have the population.
    pub spread: Option<(f64, f64)>,
}
