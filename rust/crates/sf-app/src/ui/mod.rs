//! The egui front end: a left navigation rail (collapsible, like the original app's sidebar), a module
//! host, and a status strip. All state lives in [`Session`]; each module draws it and forwards input.

mod comp_view;
mod analysis_view;
mod activity;
mod comp_wizard_view;
mod compare_view;
mod cross_view;
mod discover_view;
mod map_compare_view;
mod positivity_view;
mod layout_editor;
mod gate_menu;
mod group_export;
mod plot_export;
mod plot_style_ui;
mod layout_view;
mod longitudinal_view;
mod scatter3d_view;
mod export_view;
mod graph;
mod modules;
mod spectral_view;
mod stats_view;
mod theme;
mod workspace_file;
mod workstation;

#[cfg(test)]
mod tests;

pub use discover_view::ColorBy;
pub use graph::Mapper;

use crate::session::Session;
use sf_gating::{GateTree, NodeId};
use eframe::egui::{self, Align, Color32, Layout, RichText};
use sf_core::json::Json;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Module {
    Workstation,
    Compensation,
    Statistics,
    DimReduction,
    Clustering,
    Spectral,
    CellCycle,
    Proliferation,
    Apoptosis,
    StatsComparison,
    Kinetic,
    Classifier,
    CrossSample,
    Longitudinal,
    Scatter3d,
    Export,
    Layout,
    Plugins,
    AnalysisLog,
}

impl Module {
    pub const GROUPS: [(&'static str, &'static [Module]); 4] = [
        ("Workspace", &[Module::Workstation, Module::Compensation, Module::Statistics]),
        ("Discovery", &[Module::DimReduction, Module::Clustering, Module::Spectral]),
        (
            "Analyses",
            &[Module::CellCycle, Module::Proliferation, Module::Apoptosis, Module::StatsComparison, Module::Kinetic, Module::Classifier, Module::CrossSample, Module::Longitudinal, Module::Scatter3d],
        ),
        ("Output", &[Module::Export, Module::Layout, Module::Plugins, Module::AnalysisLog]),
    ];

    pub fn label(self) -> &'static str {
        match self {
            Module::Workstation => "Workstation",
            Module::Compensation => "Compensation",
            Module::Statistics => "Statistics",
            Module::DimReduction => "Dim. Reduction",
            Module::Clustering => "Clustering",
            Module::Spectral => "Spectral Unmixing",
            Module::CellCycle => "Cell Cycle",
            Module::Proliferation => "Proliferation",
            Module::Apoptosis => "Apoptosis",
            Module::StatsComparison => "Stats Comparison",
            Module::Kinetic => "Kinetic",
            Module::Classifier => "Classifier",
            Module::CrossSample => "Cross-Sample",
            Module::Longitudinal => "Longitudinal",
            Module::Scatter3d => "3D Scatter",
            Module::Export => "Export",
            Module::Layout => "Layout",
            Module::Plugins => "Plugins",
            Module::AnalysisLog => "Analysis Log",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Module::Workstation => "▦",
            Module::Compensation => "⇄",
            Module::Statistics => "∑",
            Module::DimReduction => "✺",
            Module::Clustering => "◍",
            Module::Spectral => "≋",
            Module::CellCycle => "◔",
            Module::Proliferation => "⤴",
            Module::Apoptosis => "✕",
            Module::StatsComparison => "≠",
            Module::Kinetic => "∿",
            Module::Classifier => "◈",
            Module::CrossSample => "⊞",
            Module::Longitudinal => "⌇",
            Module::Scatter3d => "◇",
            Module::Export => "⇪",
            Module::Layout => "▤",
            Module::Plugins => "⚙",
            Module::AnalysisLog => "☰",
        }
    }
}

pub struct App {
    pub session: Session,
    pub(crate) module: Module,
    nav_expanded: bool,
    pub(crate) ws: workstation::State,
    pub(crate) stats: stats_view::State,
    pub(crate) comp: comp_view::State,
    pub(crate) export: export_view::State,
    pub(crate) pexp: plot_export::State,
    pub(crate) dlg: gate_menu::Dialogs,
    pub(crate) gx: group_export::State,
    pub disc: discover_view::State,
    pub long: longitudinal_view::State,
    pub s3d: scatter3d_view::State,
    pub ana: analysis_view::State,
    pub cmp: compare_view::State,
    pub xs: cross_view::State,
    pub lay: layout_view::State,
    pub(crate) disc_last_click: Option<(f64, eframe::egui::Pos2)>,
    pub spec: spectral_view::State,
    pub(crate) act: activity::State,
    pub(crate) status: String,
    /// Everything the app reported doing, in order: `(UTC time, message)`. Fed from the status line, so no action
    /// can forget to log itself.
    pub journal: Vec<(String, String)>,
    journal_last: String,
    themed: bool,
    /// The workspace file, unsaved changes and recovery copies.
    pub file: workspace_file::FileState,
    shot: Option<Shot>,
    capture: Option<Capture>,
}

/// A request to save this app's own rendering as a PNG and quit (for documentation and checks); it only ever
/// captures the app window, never the desktop.
struct Shot {
    path: std::path::PathBuf,
    wait_frames: u32,
    requested: bool,
}

impl Default for App {
    fn default() -> Self {
        App::new()
    }
}

impl App {
    pub fn new() -> App {
        App {
            session: {
                let mut s = Session::new();
                s.draw_target = crate::session::DrawTarget::app_default();
                s
            },
            module: Module::Workstation,
            nav_expanded: true,
            ws: workstation::State::default(),
            stats: stats_view::State::default(),
            comp: comp_view::State::default(),
            export: export_view::State::default(),
            pexp: plot_export::State::default(),
            dlg: gate_menu::Dialogs::default(),
            gx: group_export::State::default(),
            disc: discover_view::State::default(),
            long: Default::default(),
            s3d: Default::default(),
            ana: analysis_view::State::default(),
            cmp: compare_view::State::default(),
            xs: cross_view::State::default(),
            lay: layout_view::State::default(),
            disc_last_click: None,
            spec: spectral_view::State::default(),
            act: activity::State::default(),
            status: "Open FCS files from the File menu (Ctrl+O).".into(),
            journal: Vec::new(),
            journal_last: "Open FCS files from the File menu (Ctrl+O).".into(),
            themed: false,
            file: Default::default(),
            shot: None,
            capture: None,
        }
    }

    /// Save a PNG of the app's window after `wait_frames` frames, then quit.
    /// Save or copy the pixels of `rect` (in points) as the app shows them, a couple of frames from now (so a
    /// closing menu is gone).
    pub(crate) fn begin_capture(&mut self, rect: egui::Rect, dest: CaptureDest) {
        self.capture = Some(Capture { rect, dest, frames: 3, requested: false });
    }

    pub fn request_screenshot(&mut self, path: std::path::PathBuf, wait_frames: u32) {
        self.shot = Some(Shot { path, wait_frames, requested: false });
    }

    pub fn set_status(&mut self, s: impl Into<String>) {
        self.status = s.into();
    }

    pub fn module(&self) -> Module {
        self.module
    }

    pub fn set_module(&mut self, m: Module) {
        self.module = m;
    }

    /// Start-up view options (used by the command line and screenshots).
    pub fn set_nav_expanded(&mut self, expanded: bool) {
        self.nav_expanded = expanded;
    }

    /// Show the Workstation Overview tab.
    pub fn show_overview(&mut self) {
        self.ws.tab = workstation::Tab::Overview;
    }

    // ---- file actions -------------------------------------------------------------------------

    pub(crate) fn open_fcs(&mut self) {
        let Some(files) = rfd::FileDialog::new().add_filter("FCS files", &["fcs"]).set_title("Open FCS files").pick_files() else { return };
        self.run_busy(format!("Loading {} file(s)…", files.len()), move |app| app.load_files(&files));
    }

    /// Every .fcs file in a folder (and its sub-folders when `recursive`), sorted by path. Iterative, so a deep
    /// folder tree is no problem.
    pub fn fcs_in_folder(dir: &std::path::Path, recursive: bool) -> Vec<std::path::PathBuf> {
        let mut out = Vec::new();
        let mut stack = vec![dir.to_path_buf()];
        while let Some(d) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&d) else { continue };
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    if recursive {
                        stack.push(p);
                    }
                } else if p.extension().map_or(false, |x| x.eq_ignore_ascii_case("fcs")) {
                    out.push(p);
                }
            }
        }
        out.sort();
        out
    }

    pub(crate) fn open_folder(&mut self, recursive: bool) {
        let Some(dir) = rfd::FileDialog::new().set_title(if recursive { "Load every FCS file in a folder and its sub-folders" } else { "Load every FCS file in a folder" }).pick_folder() else { return };
        let files = App::fcs_in_folder(&dir, recursive);
        if files.is_empty() {
            self.status = format!("No .fcs file in {}{}.", dir.display(), if recursive { " or its sub-folders" } else { "" });
            return;
        }
        self.run_busy(format!("Loading {} file(s)…", files.len()), move |app| app.load_files(&files));
    }

    pub fn load_files(&mut self, files: &[std::path::PathBuf]) {
        let (mut ok, mut failed) = (0, Vec::new());
        for f in files {
            match self.session.load_fcs(f) {
                Ok(_) => ok += 1,
                Err(e) => failed.push(e),
            }
        }
        self.status = if failed.is_empty() { format!("Loaded {ok} file(s).") } else { format!("Loaded {ok}; {} failed: {}", failed.len(), failed.join(" | ")) };
    }

    /// Everything a workspace file holds: samples, gates, compensation, FMO levels and the layout.
    pub fn workspace_document(&mut self) -> Json {
        let journal = Json::Arr(self.journal.iter().map(|(t, m)| Json::Arr(vec![Json::Str(t.clone()), Json::Str(m.clone())])).collect());
        self.workspace_content().with("journal", journal)
    }

    /// The workspace without its analysis log: what "unsaved changes" compares (saving is itself logged, so the log
    /// would make every saved workspace look changed).
    pub(crate) fn workspace_content(&mut self) -> Json {
        for w in self.session.windows.iter().map(|w| w.id).collect::<Vec<_>>() {
            self.session.remember_view(w);
        }
        let mut doc = self.session.to_workspace_json();
        if !self.lay.ed.doc.tiles.is_empty() || !self.lay.ed.doc.texts.is_empty() {
            doc = doc.with("layout", self.lay.ed.doc.to_json());
        }
        doc
    }

    /// Load the FCS files a workspace lists that are not loaded yet: from the saved path, or, when the folder has
    /// moved, from beside the workspace file (`base`). Returns a note for every file that could not be found or read.
    pub fn load_workspace_samples(&mut self, j: &Json, base: Option<&std::path::Path>) -> Vec<String> {
        let mut notes = Vec::new();
        let Some(list) = j.get("samples").and_then(Json::as_arr) else { return notes };
        for s in list {
            let Some(name) = s.get("name").and_then(|n| n.as_str()) else { continue };
            if self.session.samples().iter().any(|l| l.name == name) {
                continue;
            }
            let saved = s.get("file").and_then(|f| f.as_str()).map(std::path::PathBuf::from);
            let beside = saved.as_ref().and_then(|p| p.file_name()).or(Some(std::ffi::OsStr::new(name))).and_then(|f| base.map(|b| b.join(f)));
            match saved.iter().chain(beside.iter()).find(|p| p.is_file()) {
                Some(p) => {
                    if let Err(e) = self.session.load_fcs(p) {
                        notes.push(format!("{name}: could not be read ({e})"));
                    }
                }
                None => notes.push(format!("{name}: file not found{} — load it and open the workspace again to restore its gates", saved.map_or(String::new(), |p| format!(" at {}", p.display())))),
            }
        }
        notes
    }

    /// Restore a workspace document; returns the notes (things that could not be restored exactly).
    pub fn apply_workspace_document(&mut self, j: &Json) -> Result<Vec<String>, String> {
        let mut notes = self.session.apply_workspace_json(j)?;
        self.lay.ed = Default::default();
        if let Some(l) = j.get("layout") {
            match crate::layout_doc::LayoutDoc::from_json(l) {
                Ok(d) => self.lay.ed.doc = d,
                Err(e) => notes.push(format!("the saved layout could not be read and was ignored: {e}")),
            }
        }
        // the analysis log of the saved workspace (the methods text is built from it)
        if let Some(entries) = j.get("journal").and_then(Json::as_arr) {
            self.journal = entries
                .iter()
                .filter_map(|e| {
                    let a = e.as_arr()?;
                    Some((a.first()?.as_str()?.to_string(), a.get(1)?.as_str()?.to_string()))
                })
                .collect();
        }
        Ok(notes)
    }

    // ---- frame ----------------------------------------------------------------------------------

    /// One frame of UI. Separate from `eframe::App::update` so it can be run headlessly in tests.
    pub fn show(&mut self, ctx: &egui::Context) {
        if !self.themed {
            theme::apply(ctx);
            self.themed = true;
        }
        self.record_activity();
        self.shortcuts(ctx);
        self.title_bar(ctx);
        self.status_bar(ctx);
        self.nav_rail(ctx);
        egui::CentralPanel::default().frame(egui::Frame::none().fill(theme::BG)).show(ctx, |ui| match self.module {
            Module::Workstation => self.workstation(ui, ctx),
            Module::Compensation => self.compensation(ui),
            Module::Statistics => self.statistics(ui),
            Module::DimReduction => self.dimred(ui, ctx),
            Module::Clustering => self.clustering(ui, ctx),
            Module::Spectral => self.spectral(ui),
            Module::CellCycle => self.cell_cycle_screen(ui),
            Module::Proliferation => self.proliferation_screen(ui),
            Module::Apoptosis => self.apoptosis_screen(ui),
            Module::StatsComparison => self.comparison_screen(ui),
            Module::Kinetic => self.kinetic_screen(ui),
            Module::CrossSample => self.cross_sample_screen(ui),
            Module::Classifier => self.classifier_screen(ui),
            Module::Export => self.export_module(ui),
            Module::Layout => self.layout_screen(ui, ctx),
            Module::AnalysisLog => self.analysis_log(ui),
            Module::Longitudinal => self.longitudinal_screen(ui),
            Module::Scatter3d => self.scatter3d_screen(ui),
            other => modules::placeholder(ui, other),
        });
        self.plot_export_window(ctx);
        self.context_dialogs(ctx);
        self.group_export_window(ctx);
        self.comp_wizard_window(ctx);
        self.activity(ctx);
        self.workspace_file_frame(ctx);
        // a plot asked to be copied or saved (analysis screens)
        let req: Option<CaptureRequest> = ctx.data_mut(|d| d.remove_temp(egui::Id::new(PLOT_CAPTURE)));
        if let Some((rect, dest)) = req.and_then(|r| r.lock().ok().and_then(|mut g| g.take())) {
            self.begin_capture(rect, dest);
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.wants_keyboard_input() {
            return;
        }
        let ctrl = |ctx: &egui::Context, k: egui::Key| ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, k));
        if ctrl(ctx, egui::Key::B) {
            self.nav_expanded = !self.nav_expanded;
        }
        if ctrl(ctx, egui::Key::O) {
            self.open_fcs();
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::S)) {
            self.save_workspace_as();
        }
        if ctrl(ctx, egui::Key::S) {
            self.save_workspace();
        }
    }

    fn title_bar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("titlebar").frame(egui::Frame::none().fill(theme::PANEL).inner_margin(egui::Margin::symmetric(10.0, 6.0))).show(ctx, |ui| {
            ui.horizontal(|ui| {
                if ui.add(egui::Button::new(RichText::new("☰").size(16.0)).frame(false)).on_hover_text("Show / hide the navigation (Ctrl+B)").clicked() {
                    self.nav_expanded = !self.nav_expanded;
                }
                ui.label(RichText::new("StreamFLOW").strong().size(16.0).color(theme::ACCENT));
                ui.add_space(14.0);
                ui.menu_button("File", |ui| {
                    if ui.button("Load FCS…        Ctrl+O").clicked() {
                        ui.close_menu();
                        self.open_fcs();
                    }
                    if ui.button("Load folder…").on_hover_text("Every .fcs file in one folder").clicked() {
                        ui.close_menu();
                        self.open_folder(false);
                    }
                    if ui.button("Load folder with sub-folders…").on_hover_text("Every .fcs file in a folder and all folders inside it (a plate or run folder)").clicked() {
                        ui.close_menu();
                        self.open_folder(true);
                    }
                    ui.separator();
                    if ui.button("New workspace").clicked() {
                        ui.close_menu();
                        self.request(workspace_file::Pending::New, ctx);
                    }
                    if ui.button("Open workspace…").clicked() {
                        ui.close_menu();
                        self.request(workspace_file::Pending::Open, ctx);
                    }
                    if ui.button("Import FlowJo workspace…").clicked() {
                        ui.close_menu();
                        self.import_flowjo();
                    }
                    if ui.button("Save workspace              Ctrl+S").clicked() {
                        ui.close_menu();
                        self.save_workspace();
                    }
                    if ui.button("Save workspace as…   Ctrl+Shift+S").clicked() {
                        ui.close_menu();
                        self.save_workspace_as();
                    }
                    ui.checkbox(&mut self.file.autosave, format!("Recovery copy every {} min", workspace_file::AUTOSAVE_MINUTES)).on_hover_text("While there are unsaved changes, a copy is written beside the workspace file (name.autosave.sfw), or to %APPDATA%\\StreamFLOW for a workspace never saved. Your workspace file itself is only written when you save.");
                    if ui.button("Export group…").on_hover_text("Events, statistics and layout pages of a group of samples").clicked() {
                        ui.close_menu();
                        self.gx.group = self.ws.cur_group.clone().unwrap_or_else(|| crate::session::ALL_SAMPLES.to_string());
                        self.gx.open = true;
                    }
                    ui.separator();
                    if ui.button("Quit").clicked() {
                        ui.close_menu();
                        self.request(workspace_file::Pending::Close, ctx);
                    }
                });
                ui.menu_button("View", |ui| {
                    if ui.button(if self.nav_expanded { "Collapse navigation" } else { "Expand navigation" }).clicked() {
                        ui.close_menu();
                        self.nav_expanded = !self.nav_expanded;
                    }
                    if ui.button(if self.ws.pops_open { "Hide populations panel" } else { "Show populations panel" }).clicked() {
                        ui.close_menu();
                        self.ws.pops_open = !self.ws.pops_open;
                    }
                    if ui.button(if self.ws.options_open { "Hide plot options" } else { "Show plot options" }).clicked() {
                        ui.close_menu();
                        self.ws.options_open = !self.ws.options_open;
                    }
                });
                ui.menu_button("Help", |ui| {
                    ui.label("Double-click a population to open it.");
                    ui.label("P R E I Q  – gate tools,  N – pointer");
                    ui.label("Ctrl+Z / Ctrl+Y – undo / redo");
                    ui.label("Ctrl+B – hide / show navigation");
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if let Some(job) = self.disc.job_label() {
                        ui.label(RichText::new(format!("⏳ {job}")).color(theme::WARN).size(12.0));
                        ui.add(egui::Spinner::new().size(14.0));
                        ui.add_space(8.0);
                    }
                    let n = self.session.samples().len();
                    let ev: usize = self.session.samples().iter().map(|s| s.n_events).sum();
                    ui.label(RichText::new(format!("{n} sample{}  ·  {ev} events", if n == 1 { "" } else { "s" })).color(theme::MUTED).size(12.0));
                });
            });
        });
    }

    fn status_bar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::bottom("status").frame(egui::Frame::none().fill(theme::PANEL).inner_margin(egui::Margin::symmetric(12.0, 4.0))).show(ctx, |ui| {
            let w = ui.available_width();
            ui.horizontal(|ui| {
                ui.allocate_ui_with_layout(egui::vec2(w * 0.68, 18.0), Layout::left_to_right(Align::Center), |ui| {
                    ui.add(egui::Label::new(RichText::new(&self.status).size(12.0)).truncate()).on_hover_text(&self.status);
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if let Some(l) = self.session.log.last() {
                        ui.add(egui::Label::new(RichText::new(l).size(11.0).color(theme::WARN)).truncate()).on_hover_text(l);
                    }
                });
            });
        });
    }

    fn nav_rail(&mut self, ctx: &egui::Context) {
        let target = if self.nav_expanded { 214.0 } else { 54.0 };
        let w = ctx.animate_value_with_time(egui::Id::new("nav_width"), target, 0.12);
        egui::SidePanel::left("nav").exact_width(w).resizable(false).frame(egui::Frame::none().fill(theme::PANEL).inner_margin(egui::Margin::symmetric(6.0, 8.0))).show(ctx, |ui| {
            let expanded = self.nav_expanded && w > 120.0;
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                for (gi, (group, items)) in Module::GROUPS.iter().enumerate() {
                    if gi > 0 {
                        ui.add_space(6.0);
                    }
                    if expanded {
                        ui.label(RichText::new(group.to_uppercase()).size(10.0).strong().color(theme::MUTED));
                    } else if gi > 0 {
                        theme::rule(ui);
                    }
                    for &m in items.iter() {
                        let r = theme::nav_item(ui, m.icon(), m.label(), self.module == m, expanded);
                        if r.clicked() {
                            self.module = m;
                        }
                    }
                }
            });
        });
    }

    fn import_flowjo(&mut self) {
        let Some(path) = rfd::FileDialog::new().add_filter("FlowJo workspace", &["wsp"]).set_title("Import FlowJo workspace").pick_file() else { return };
        self.import_flowjo_path(&path);
    }

    pub fn import_flowjo_path(&mut self, path: &std::path::Path) {
        let dir = path.parent().map(|p| p.to_path_buf()).unwrap_or_default();
        self.status = match std::fs::read_to_string(path).map_err(|e| e.to_string()).and_then(|t| self.session.import_wsp(&t, &dir)) {
            Ok(r) => {
                self.ws.reset();
                r.summary()
            }
            Err(e) => format!("Could not import {}: {e}", path.display()),
        };
    }

    // ---- analysis log -----------------------------------------------------------------------------

    /// Keep every finished action the status line reported (progress messages ending in "…" are not actions).
    pub(crate) fn record_activity(&mut self) {
        if self.status == self.journal_last {
            return;
        }
        self.journal_last = self.status.clone();
        let text = self.status.trim();
        if text.is_empty() || text.ends_with('…') {
            return;
        }
        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()) % 86_400;
        self.journal.push((format!("{:02}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60), text.to_string()));
        if self.journal.len() > 5000 {
            self.journal.drain(..1000);
        }
    }

    /// A methods paragraph written from what is actually in the session: files, compensation, markers, the gating
    /// hierarchy with its axes and scales, and the analysis steps in the order they were run.
    pub fn methods_text(&mut self) -> String {
        let s = &self.session;
        let n = s.samples().len();
        let mut out = format!("Flow cytometry data were analysed with StreamFLOW {}.\n\n", env!("CARGO_PKG_VERSION"));
        if n == 0 {
            out += "No samples are loaded.\n";
            return out;
        }
        let events: usize = s.samples().iter().map(|x| x.n_events).sum();
        out += &format!("Data: {n} FCS file(s), {events} events in total.\n");
        let mut comp: std::collections::BTreeMap<String, usize> = Default::default();
        for x in s.samples() {
            *comp.entry(x.comp.as_ref().map_or("none".to_string(), |c| c.source.clone())).or_default() += 1;
        }
        out += &format!("Compensation: {}.\n", comp.iter().map(|(k, v)| format!("{k} ({v} file(s))")).collect::<Vec<_>>().join("; "));
        let marked: Vec<String> = s.sample(0).channels.iter().filter(|c| s.marker(c).is_some() && !c.starts_with(crate::sample::COMP_PREFIX)).map(|c| s.channel_label(c)).collect();
        if !marked.is_empty() {
            out += &format!("Markers: {}.\n", marked.join(", "));
        }
        if let Some(m) = &s.map_info {
            out += &format!("Map (channels Map-1 / Map-2, population '{}'): {m}.\n", crate::embed::MAP_POPULATION);
        }
        // the gating hierarchy: every distinct population path, with the gate that defines it (first sample that has it)
        let mut seen: Vec<Vec<String>> = Vec::new();
        let mut lines: Vec<String> = Vec::new();
        for si in 0..n {
            let t = s.tree(si);
            let mut stack: Vec<NodeId> = t.children(GateTree::ROOT).map(|c| c.iter().rev().copied().collect()).unwrap_or_default();
            while let Some(node) = stack.pop() {
                if let Ok(kids) = t.children(node) {
                    stack.extend(kids.iter().rev().copied());
                }
                let Ok(path) = t.path(node) else { continue };
                if seen.contains(&path) {
                    continue;
                }
                seen.push(path.clone());
                let what = match t.kind(node) {
                    Ok(sf_gating::NodeKind::Gate(g)) => {
                        let kind = match &g.kind {
                            sf_gating::GateKind::Rectangle => "rectangle",
                            sf_gating::GateKind::Polygon => "polygon",
                            sf_gating::GateKind::Ellipse => "ellipse",
                            sf_gating::GateKind::Interval => "interval",
                            sf_gating::GateKind::Quadrant(_) => "quadrant",
                            sf_gating::GateKind::Indexed(_) => "event set (cluster, subsample or import)",
                        };
                        match &g.y_chan {
                            Some(y) => format!("{kind} gate on {} ({}) vs {} ({})", s.channel_label(&g.x_chan), g.x_scale.to_text(), s.channel_label(y), g.y_scale.to_text()),
                            None => format!("{kind} gate on {} ({})", s.channel_label(&g.x_chan), g.x_scale.to_text()),
                        }
                    }
                    _ => "Boolean combination of populations".to_string(),
                };
                lines.push(format!("  {}{}: {what}", "  ".repeat(path.len().saturating_sub(1)), path.last().cloned().unwrap_or_default()));
            }
        }
        if lines.is_empty() {
            out += "Gating: no gates were drawn.\n";
        } else {
            out += &format!("Gating hierarchy ({} populations):\n{}\n", lines.len(), lines.join("\n"));
        }
        if !self.journal.is_empty() {
            out += "\nSteps performed, in order (UTC):\n";
            for (t, m) in &self.journal {
                out += &format!("  {t}  {m}\n");
            }
        }
        out
    }

    fn analysis_log(&mut self, ui: &mut egui::Ui) {
        egui::Frame::none().inner_margin(16.0).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.heading("Analysis log");
                if ui.button("Copy log").on_hover_text("Every step, with its time, as text").clicked() {
                    let t: String = self.journal.iter().map(|(t, m)| format!("{t}\t{m}\n")).collect();
                    ui.ctx().copy_text(t);
                }
                if ui.button("Copy methods").on_hover_text("Files, compensation, markers, gating hierarchy and the steps performed, written out for a methods section").clicked() {
                    let t = self.methods_text();
                    ui.ctx().copy_text(t);
                    self.status = "Methods text copied.".into();
                }
                if ui.button("Save methods…").clicked() {
                    if let Some(p) = rfd::FileDialog::new().add_filter("Text", &["txt"]).set_file_name("streamflow_methods.txt").save_file() {
                        let t = self.methods_text();
                        self.status = match std::fs::write(&p, t) {
                            Ok(()) => format!("Saved {}", p.display()),
                            Err(e) => format!("Could not save: {e}"),
                        };
                    }
                }
                if ui.button("Clear").clicked() {
                    self.journal.clear();
                    self.session.log.clear();
                }
            });
            theme::caption(ui, "Every action the app completed, newest first, and below it the warnings from loading, evaluation and imports. Nothing is hidden: a gate that could not be evaluated is reported here.");
            ui.add_space(8.0);
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                theme::section(ui, "Steps");
                if self.journal.is_empty() {
                    ui.label(RichText::new("Nothing has been done yet.").color(theme::MUTED));
                }
                for (t, m) in self.journal.iter().rev() {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(t).color(theme::MUTED).monospace());
                        let bad = m.contains("failed") || m.contains("Could not") || m.contains("Cannot") || m.contains("Nothing was");
                        ui.label(RichText::new(m).color(if bad { theme::WARN } else { Color32::LIGHT_GRAY }));
                    });
                }
                ui.add_space(10.0);
                theme::section(ui, "Warnings");
                if self.session.log.is_empty() {
                    ui.label(RichText::new("Nothing to report.").color(theme::MUTED));
                }
                for (i, l) in self.session.log.iter().enumerate().rev() {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(format!("{:>3}", i + 1)).color(theme::MUTED).monospace());
                        ui.label(RichText::new(l).color(if l.contains("skipped") || l.contains("not in this") || l.contains("CHECK") { theme::WARN } else { Color32::LIGHT_GRAY }));
                    });
                }
            });
        });
    }
}

impl App {
    /// Advance a pending capture: ask for a screenshot after a few frames and, when it arrives, crop it to the
    /// region and save it (or copy it).
    pub(crate) fn poll_capture(&mut self, ctx: &egui::Context) {
        if let Some(c) = self.capture.as_mut() {
            ctx.request_repaint();
            if c.frames > 0 {
                c.frames -= 1;
            } else if !c.requested {
                c.requested = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot);
            }
            let image = ctx.input(|i| i.events.iter().find_map(|e| if let egui::Event::Screenshot { image, .. } = e { Some(image.clone()) } else { None }));
            if let Some(img) = image {
                let c = self.capture.take().unwrap();
                let region = img.region(&c.rect, Some(ctx.pixels_per_point()));
                self.status = match c.dest {
                    CaptureDest::File(p) => match write_png(&p, &region) {
                        Ok(()) => format!("Saved the plot as {} ({} x {} px, as shown on screen).", p.display(), region.width(), region.height()),
                        Err(e) => format!("Could not save the image: {e}"),
                    },
                    CaptureDest::Clipboard => match copy_to_clipboard(&region) {
                        Ok(()) => format!("Copied the plot to the clipboard ({} x {} px).", region.width(), region.height()),
                        Err(e) => format!("Could not copy the image: {e}"),
                    },
                };
            }
        }
    }
}

/// Where a captured region goes.
pub(crate) enum CaptureDest {
    File(std::path::PathBuf),
    Clipboard,
}

/// egui temp-data key where a plot's "Copy image" / "Save PNG…" leaves its request for the app (see `plot_area`).
pub(crate) const PLOT_CAPTURE: &str = "streamflow_plot_capture";
type CaptureRequest = std::sync::Arc<std::sync::Mutex<Option<(egui::Rect, CaptureDest)>>>;

struct Capture {
    rect: egui::Rect,
    dest: CaptureDest,
    frames: u32,
    requested: bool,
}

/// Put straight RGBA pixels on the clipboard as an image.
pub(crate) fn copy_rgba_to_clipboard(width: usize, height: usize, rgba: &[u8]) -> Result<(), String> {
    arboard::Clipboard::new().and_then(|mut c| c.set_image(arboard::ImageData { width, height, bytes: std::borrow::Cow::Borrowed(rgba) })).map_err(|e| e.to_string())
}

fn copy_to_clipboard(img: &egui::ColorImage) -> Result<(), String> {
    let bytes: Vec<u8> = img.pixels.iter().flat_map(|c| c.to_array()).collect();
    arboard::Clipboard::new().and_then(|mut c| c.set_image(arboard::ImageData { width: img.width(), height: img.height(), bytes: std::borrow::Cow::Owned(bytes) })).map_err(|e| e.to_string())
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.show(ctx);
        self.poll_capture(ctx);
        if let Some(s) = self.shot.as_mut() {
            ctx.request_repaint();
            if s.wait_frames > 0 {
                s.wait_frames -= 1;
            } else if !s.requested {
                s.requested = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot);
            }
            let image = ctx.input(|i| i.events.iter().find_map(|e| if let egui::Event::Screenshot { image, .. } = e { Some(image.clone()) } else { None }));
            if let Some(img) = image {
                let path = s.path.clone();
                if let Err(e) = write_png(&path, &img) {
                    eprintln!("screenshot failed: {e}");
                }
                // a command-line screenshot run ends without asking about unsaved changes
                self.file.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }
}

fn write_png(path: &std::path::Path, img: &egui::ColorImage) -> Result<(), String> {
    let file = std::fs::File::create(path).map_err(|e| e.to_string())?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), img.width() as u32, img.height() as u32);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut w = enc.write_header().map_err(|e| e.to_string())?;
    let bytes: Vec<u8> = img.pixels.iter().flat_map(|c| c.to_array()).collect();
    w.write_image_data(&bytes).map_err(|e| e.to_string())
}
