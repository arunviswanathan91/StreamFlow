//! The egui front end: a left navigation rail (collapsible, like the original app's sidebar), a module
//! host, and a status strip. All state lives in [`Session`]; each module draws it and forwards input.

pub mod classic;
mod classic_graph;
mod comp_panels;
mod comp_view;
mod analysis_view;
mod plot_panel;
mod assistant_adapt;
mod assistant_analysis;
mod assistant_panel;
mod assistant_positivity;
mod assistant_qc;
mod assistant_pseudotime;
mod assistant_ds;
mod assistant_speclib;
mod assistant_dose;
mod assistant_stain;
mod assistant_hyper;
mod assistant_masc;
mod assistant_counts;
mod assistant_input;
mod assistant_formula;
mod assistant_multiverse;
mod assistant_wand;
mod assistant_transform;
mod assistant_plate;
mod assistant_gatepath;
mod assistant_ep17;
mod assistant_vfmo;
mod assistant_investigate;
mod assistant_autogate;
mod assistant_beadarray;
mod asks;
mod explore;
mod glance;
mod linked;
mod shared;
mod assistant_beadqc;
mod assistant_cytoglm;
mod assistant_gatingtree;
mod assistant_batch;
mod assistant_composition;
mod assistant_ot;
mod assistant_comp;
mod assistant_refcheck;
mod assistant_edges;
mod assistant_indexsort;
mod assistant_discover;
mod assistant_export;
mod assistant_modules;
mod assistant_ready;
mod assistant_scaling;
mod assistant_hyperfinder;
mod assistant_annotate;
pub use assistant_discover::MAX_WAIT_S;
mod boolean_view;
mod range_gate;
mod agent_dock;
mod proposals;
mod assistant_replay;
mod assistant_tools;
mod assistant_view;
mod activity;
mod comp_wizard_view;
mod compare_view;
mod diff_view;
mod cross_view;
mod assays_view;
mod measure_view;
mod panel_builder;
mod panel_result;
mod panel_room;
mod rehearse_view;
mod panel_view;
mod batches_view;
mod discover_view;
mod discover_save;
mod cluster_look;
mod discover_panels;
mod map_compare_view;
mod positivity_view;
mod qc_charts;
mod qc_run;
mod qc_rule;
mod qc_view;
mod layout_editor;
mod gate_menu;
mod gate_tools_menu;
mod banner;
mod group_export;
mod plot_export;
mod plot_style_ui;
mod layout_view;
mod plate_view;
mod longitudinal_view;
mod scatter3d_view;
mod export_view;
mod gate_review;
mod graph;
mod modules;
mod spectral_view;
mod strategy;
mod report_page;
mod stats_view;
mod theme;
pub mod icons;
mod shell;
pub(crate) mod docks;
mod graph_area;
pub mod image_wall;
mod assistant_imaging;
mod assistant_deep;
mod workspace_file;
mod workstation;
pub mod windows;
mod certificate;
mod about_samples;
mod sheet;
mod sheet_forms;
mod sheet_full;
mod sheet_more;
mod tells;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod science_tests;
#[cfg(test)]
mod sheet_tests;
#[cfg(test)]
mod glyph_tests;
#[cfg(test)]
mod layout_tests;
#[cfg(test)]
pub(crate) mod snapshot;

pub use discover_view::ColorBy;
pub use graph::Mapper;

use crate::session::Session;
use sf_gating::{GateTree, NodeId};
use eframe::egui::{self, Align, Layout, RichText};
use sf_core::json::Json;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Module {
    Workstation,
    Compensation,
    Statistics,
    Qc,
    DimReduction,
    Clustering,
    Spectral,
    PanelDesigner,
    CellCycle,
    Proliferation,
    Apoptosis,
    StatsComparison,
    Kinetic,
    Assays,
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
        ("Workspace", &[Module::Workstation, Module::Compensation, Module::Statistics, Module::Qc]),
        ("Discovery", &[Module::DimReduction, Module::Clustering, Module::Spectral, Module::PanelDesigner]),
        (
            "Analyses",
            &[Module::CellCycle, Module::Proliferation, Module::Apoptosis, Module::StatsComparison, Module::Kinetic, Module::Assays, Module::Classifier, Module::CrossSample, Module::Longitudinal, Module::Scatter3d],
        ),
        ("Output", &[Module::Export, Module::Layout, Module::AnalysisLog]),
    ];

    pub fn label(self) -> &'static str {
        match self {
            Module::Workstation => "Workstation",
            Module::Compensation => "Compensation",
            Module::Statistics => "Statistics",
            Module::Qc => "QC",
            Module::DimReduction => "Dim. Reduction",
            Module::Clustering => "Clustering",
            Module::Spectral => "Spectral Unmixing",
            Module::PanelDesigner => "Panel Builder",
            Module::CellCycle => "Cell Cycle",
            Module::Proliferation => "Proliferation",
            Module::Apoptosis => "Apoptosis",
            Module::StatsComparison => "Stats Comparison",
            Module::Kinetic => "Kinetic",
            Module::Assays => "Assays",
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
            Module::Qc => "✓",
            Module::DimReduction => "✺",
            Module::Clustering => "◍",
            Module::Spectral => "≋",
            Module::PanelDesigner => "⊞",
            Module::CellCycle => "◔",
            Module::Proliferation => "⤴",
            Module::Apoptosis => "✕",
            Module::StatsComparison => "≠",
            Module::Kinetic => "∿",
            Module::Assays => "⌒",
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
    pub qc: qc_view::State,
    pub assays: assays_view::State,
    pub pd: panel_view::State,
    pub pb: panel_builder::State,
    pub(crate) status: String,
    /// Everything the app reported doing, in order: `(UTC time, message)`. Fed from the status line, so no action
    /// can forget to log itself.
    pub journal: Vec<(String, String)>,
    journal_last: String,
    /// The status text that reports a problem (shown as one, with Close, for as long as it is the status).
    problem: Option<String>,
    /// The status text that reported a gating change, and the undo number from before it: shown with an Undo link.
    undo_offer: Option<(String, u64)>,
    undo_seen: u64,
    /// The Inspector's "Can I trust it?" numbers, for one state of every sample.
    trust: Option<graph_area::TrustCache>,
    /// The app's warnings already on screen when the module last changed: the status bar shows only newer ones.
    log_seen: usize,
    /// The screen and the status line as the last frame ended (to tell a stale message from a new one).
    shown: (Module, String),
    /// The theme in effect (dark = true), once applied.
    themed: Option<(bool, theme::Look)>,
    /// How the program is arranged (View > Look).
    pub look: theme::Look,
    /// Graphs, screens and dialogs in windows of their own.
    pub(crate) own: windows::State,
    /// The user's theme preference (View ▸ Theme), saved between runs.
    pub theme_choice: theme::Choice,
    /// Help ▸ Keyboard shortcuts.
    pub shortcuts_open: bool,
    /// Open state of every module's docks.
    pub docks: std::collections::HashMap<Module, docks::DockState>,
    /// Focus mode: every dock and the module bar folded (F11).
    pub focus: bool,
    /// Pixels the toolbar's module tools ran past their room last frame (0 when everything fits).
    pub(crate) toolbar_overflow: f32,
    /// The workspace file, unsaved changes and recovery copies.
    pub file: workspace_file::FileState,
    shot: Option<Shot>,
    capture: Option<Capture>,
    /// The AI assistant: its panel, chat, settings and the Claude Desktop link.
    pub ai: assistant_view::State,
    /// The agent's Activity and Jobs tabs.
    pub agent: agent_dock::State,
    /// Agent changes waiting for the user to accept or reject (plan E9).
    pub proposals: proposals::State,
    /// Gate > Boolean population dialog.
    pub(crate) bool_dlg: boolean_view::State,
    /// Gate ▸ Range gate from percentiles… while it is open.
    pub(crate) range_dlg: Option<range_gate::Dlg>,
    /// The open sheet and the settings and answers of the others.
    pub(crate) sheets: sheet::State,
    pub(crate) tells: tells::State,
    pub(crate) about: about_samples::State,
    /// The standard curves of the last bead array, one per analyte.
    pub(crate) bead_curves: Vec<BeadCurve>,
    /// Image Walls, the seeker and the picked event (plan I2).
    pub img: image_wall::State,
}

/// A request to save this app's own rendering as a PNG and quit (for documentation and checks); it only ever
/// captures the app window, never the desktop.
struct Shot {
    path: std::path::PathBuf,
    wait_frames: u32,
    /// When the first of the frames before the picture was drawn, and how many there were.
    began: Option<(std::time::Instant, u32)>,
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
                s.all_synced = true;
                s
            },
            module: Module::Workstation,
            own: windows::State::default(),
            nav_expanded: !shell::load_names_off(),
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
            qc: qc_view::State::new(),
            assays: assays_view::State::default(),
            pd: panel_view::State::default(),
            pb: panel_builder::State::default(),
            status: "Open FCS files from the File menu (Ctrl+O).".into(),
            journal: Vec::new(),
            journal_last: "Open FCS files from the File menu (Ctrl+O).".into(),
            problem: None,
            undo_offer: None,
            undo_seen: 0,
            trust: None,
            log_seen: 0,
            shown: (Module::Workstation, String::new()),
            themed: None,
            look: theme::load_look(),
            theme_choice: theme::load_choice(),
            shortcuts_open: false,
            docks: Default::default(),
            focus: false,
            toolbar_overflow: 0.0,
            file: Default::default(),
            shot: None,
            capture: None,
            ai: assistant_view::State::default(),
            agent: agent_dock::State::default(),
            proposals: proposals::State::default(),
            bool_dlg: boolean_view::State::default(),
            range_dlg: None,
            sheets: Default::default(),
            tells: Default::default(),
            about: Default::default(),
            bead_curves: Vec::new(),
            img: image_wall::State::default(),
        }
    }

    /// Save a PNG of the app's window after `wait_frames` frames, then quit.
    /// Save or copy the pixels of `rect` (in points) as the app shows them, a couple of frames from now (so a
    /// closing menu is gone).
    pub(crate) fn begin_capture(&mut self, rect: egui::Rect, dest: CaptureDest) {
        self.capture = Some(Capture { rect, dest, frames: 3, requested: false, window: self.own.here });
    }

    pub fn request_screenshot(&mut self, path: std::path::PathBuf, wait_frames: u32) {
        self.shot = Some(Shot { path, wait_frames, began: None, requested: false });
    }

    /// The status line's text (what the last action reported).
    pub fn status_text(&self) -> &str {
        &self.status
    }

    pub fn set_status(&mut self, s: impl Into<String>) {
        self.status = s.into();
    }

    /// Report a problem: the status line shows it as one until the user closes it or another action reports.
    pub(crate) fn fail(&mut self, s: impl Into<String>) {
        self.status = s.into();
        self.problem = Some(self.status.clone());
    }

    /// Whether the status line now shows a problem.
    pub fn status_is_problem(&self) -> bool {
        self.problem.as_ref().is_some_and(|p| *p == self.status)
    }

    /// The undo number to go back to when the status line reports a gating change that can still be taken back.
    pub fn status_undo(&self) -> Option<u64> {
        self.undo_offer.as_ref().filter(|(t, seq)| *t == self.status && self.session.changed_since(*seq)).map(|(_, seq)| *seq)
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
        let Some(files) = rfd::FileDialog::new().add_filter("FCS files", &["fcs"]).add_filter("Event tables (CSV, TSV)", &["csv", "tsv"]).add_filter("List-mode files (LMD)", &["lmd"]).set_title("Open FCS files").pick_files() else { return };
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
        let (mut ok, mut failed, mut repaired, mut several) = (0, Vec::new(), Vec::new(), Vec::new());
        for f in files {
            // a folder of images or an Amnis file: opened as open_images does, with a population per class folder
            let ext = f.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
            if f.is_dir() || ext == "cif" || ext == "rif" {
                match self.im_open_images(&sf_core::json::Json::obj().with("path", sf_core::json::Json::Str(f.display().to_string()))) {
                    Ok(_) => ok += 1,
                    Err(e) => failed.push(e),
                }
                continue;
            }
            let (before, said) = (self.session.samples().len(), self.session.log.len());
            match self.session.load_fcs(f) {
                Ok(_) => {
                    ok += 1;
                    // a file with more than one run in it
                    several.extend(self.session.log[said..].iter().filter(|l| !l.contains(": FCS-R") && l.contains("the file")).cloned());
                    for s in self.session.samples()[before..].iter().filter(|s| !s.repairs.is_empty()) {
                        repaired.push(format!("{} ({})", s.name, s.repairs.iter().map(|r| r.split(':').next().unwrap_or("")).collect::<Vec<_>>().join(", ")));
                    }
                }
                Err(e) => failed.push(e),
            }
        }
        self.status = if failed.is_empty() { format!("Loaded {ok} file(s).") } else { format!("Loaded {ok}; {} failed: {}", failed.len(), failed.join(" | ")) };
        if !several.is_empty() {
            self.status.push_str(&format!(" {}.", several.join("; ")));
        }
        if !repaired.is_empty() {
            self.status.push_str(&format!(" Repaired on reading: {}; Samples ▸ FCS diagnostics says what.", repaired.join("; ")));
        }
    }

    /// Everything a workspace file holds: samples, gates, compensation, FMO levels and the layout.
    pub fn workspace_document(&mut self) -> Json {
        let journal = Json::Arr(self.journal.iter().map(|(t, m)| Json::Arr(vec![Json::Str(t.clone()), Json::Str(m.clone())])).collect());
        self.workspace_content().with("journal", journal).with("agent_steps", self.steps_json()).with("open_graphs", self.open_graphs_json())
    }

    /// The workspace without its analysis log: what "unsaved changes" compares (saving is itself logged, so the log
    /// would make every saved workspace look changed).
    pub(crate) fn workspace_content(&mut self) -> Json {
        // the user's own graphs are what is remembered, not what is only being looked at
        self.end_looks();
        self.swap_across();
        for w in self.session.windows.iter().map(|w| w.id).collect::<Vec<_>>() {
            self.session.remember_view(w);
        }
        self.swap_across();
        let mut doc = self.session.to_workspace_json();
        if !self.lay.ed.doc.tiles.is_empty() || !self.lay.ed.doc.texts.is_empty() {
            doc = doc.with("layout", self.lay.ed.doc.to_json());
        }
        let named = self.named_layouts_for_save();
        if !named.is_empty() {
            doc = doc.with("layouts", crate::layout_doc::layouts_to_json(&named));
        }
        self.screens_json(doc)
    }

    /// Load the FCS files a workspace lists that are not loaded yet: from beside the workspace file (`base`), by
    /// bare file name, or else from the saved path when that is a plain local path (never a network share or a
    /// device path: opening a workspace someone sent must not make Windows contact their server). Every candidate
    /// is put to the session's load guard before it is touched. Returns a note for every file that could not be
    /// found, was refused, or could not be read.
    pub fn load_workspace_samples(&mut self, j: &Json, base: Option<&std::path::Path>) -> Vec<String> {
        let mut notes = Vec::new();
        let Some(list) = j.get("samples").and_then(Json::as_arr) else { return notes };
        for s in list {
            let Some(name) = s.get("name").and_then(|n| n.as_str()) else { continue };
            if self.session.samples().iter().any(|l| l.name == name) {
                continue;
            }
            let saved_text = s.get("file").and_then(|f| f.as_str());
            let saved = saved_text.map(std::path::PathBuf::from);
            let bare = saved_text.and_then(sf_gating::wsp::bare_file_name).or_else(|| sf_gating::wsp::bare_file_name(name));
            let beside = bare.and_then(|f| base.map(|b| b.join(f)));
            let mut refused = Vec::new();
            let mut found = None;
            let candidates = beside.iter().map(|p| (p, false)).chain(saved.iter().map(|p| (p, true)));
            for (p, from_text) in candidates {
                // the folder the user opened the workspace from is theirs; a path written inside the file is not
                if from_text && !crate::session::is_plain_local_path(p) {
                    refused.push(format!("{} is not a local file path", p.display()));
                    continue;
                }
                if let Err(e) = self.session.guard_load(p) {
                    refused.push(e);
                    continue;
                }
                if p.is_file() || p.is_dir() {
                    found = Some(p.clone());
                    break;
                }
            }
            match found {
                Some(p) => {
                    if let Err(e) = self.session.load_any(&p, name) {
                        notes.push(format!("{name}: could not be read ({e})"));
                    }
                }
                None if !refused.is_empty() => notes.push(format!("{name}: not opened: {}", refused.join("; "))),
                None => notes.push(format!("{name}: file not found{} — its gates are kept; open the file and they come back", saved.map_or(String::new(), |p| format!(" at {}", p.display())))),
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
        let (named, bad) = crate::layout_doc::layouts_from_json(j.get("layouts"));
        self.lay.ed.named = named;
        notes.extend(bad);
        notes.extend(self.read_screens(j));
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
        // the agent steps (replay_analysis)
        self.restore_steps(&j);
        Ok(notes)
    }

    // ---- frame ----------------------------------------------------------------------------------

    /// Change the theme now and keep the choice for the next start (not from tests: they must not touch the
    /// user's preferences).
    pub fn set_theme(&mut self, c: theme::Choice) {
        self.theme_choice = c;
        self.status = if cfg!(test) {
            format!("Theme: {}.", c.label())
        } else {
            match theme::save_choice(c) {
                Ok(()) => format!("Theme: {}.", c.label()),
                Err(e) => format!("Theme: {}. It could not be saved for the next start: {e}", c.label()),
            }
        };
    }

    /// Change how the program is arranged, now and for the next start. Nothing of the workspace changes.
    pub fn set_look(&mut self, l: theme::Look) {
        self.look = l;
        self.ws.maxed = None;
        self.own_settle();
        let text = match l {
            theme::Look::StreamFlow => "StreamFLOW look.",
            theme::Look::Classic => "Classic look. View ▸ Look changes it back; gates and results are the same in both.",
        };
        self.status = if cfg!(test) { text.into() } else { theme::save_look(l).map_or_else(|e| format!("{text} It could not be saved for the next start: {e}"), |()| text.into()) };
    }

    /// One frame of UI. Separate from `eframe::App::update` so it can be run headlessly in tests.
    pub fn show(&mut self, ctx: &egui::Context) {
        let status_at_start = self.status.clone();
        self.show_frame(ctx);
        // a screen change with nothing new to say leaves no stale message behind: the message is cleared when it is
        // the one the previous screen ended with and nothing changed it since (an action that switched screens and
        // reported something keeps its message); older warnings are not shown on the new screen either
        if self.module != self.shown.0 {
            if self.status == status_at_start && self.status == self.shown.1 {
                self.status.clear();
            }
            self.log_seen = self.session.log.len();
        }
        self.shown = (self.module, self.status.clone());
    }

    fn show_frame(&mut self, ctx: &egui::Context) {
        // re-applied when the preference or the system's theme changes
        let dark = theme::resolve(self.theme_choice, ctx.input(|i| i.raw.system_theme));
        if self.themed != Some((dark, self.look)) {
            theme::apply_look(ctx, dark, self.look);
            self.themed = Some((dark, self.look));
        }
        let classic = self.look == theme::Look::Classic;
        self.own_start(ctx);
        self.linked_frame(ctx);
        if self.has_keys() {
            self.look_frame(ctx);
        }
        self.record_activity();
        if !self.qc_idle() {
            self.qc_step(ctx); // cleaning goes on while another screen is open
        }
        self.assistant_frame(ctx);
        self.dock_shortcuts(ctx);
        self.shortcuts(ctx);
        self.menu_bar(ctx);
        if classic {
            self.ribbon(ctx);
        }
        self.own_send_out();
        // in the Classic look each graph window has its own tools
        if !classic || self.module != Module::Workstation {
            self.toolbar(ctx);
        }
        self.status_bar(ctx);
        if !self.focus && !classic {
            self.module_bar(ctx);
        }
        self.assistant_panel(ctx);
        if self.hosts() {
            self.floats(ctx);
        }
        egui::CentralPanel::default().frame(egui::Frame::none().fill(theme::bg())).show(ctx, |ui| {
            self.screen_body(ui, ctx);
        });
        if self.hosts() {
            self.floats_after(ctx);
            self.own.floating = Self::dialog_shown(ctx);
        }
        self.own_windows(ctx);
        self.plot_windows(ctx);
        self.apoptosis_dragged(ctx);
        self.workspace_file_frame(ctx);
        self.plot_request(ctx);
        if self.has_keys() {
            self.late_keys(ctx);
        }
        self.keep_place();
    }

    /// The dialogs, drawn in the window they were opened from.
    fn floats(&mut self, ctx: &egui::Context) {
        self.shortcuts_window(ctx);
        self.proposals_window(ctx);
        self.boolean_window(ctx);
        self.range_gate_window(ctx);
        self.about_window(ctx);
        self.sheet_window(ctx);
    }

    fn floats_after(&mut self, ctx: &egui::Context) {
        self.plot_export_window(ctx);
        self.context_dialogs(ctx);
        self.group_export_window(ctx);
        self.comp_wizard_window(ctx);
        self.activity(ctx);
    }

    fn screen(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        match self.module {
            Module::Workstation => self.workstation(ui, ctx),
            Module::Compensation => self.compensation(ui),
            Module::Statistics => self.statistics(ui),
            Module::Qc => self.qc_screen(ui),
            Module::DimReduction => self.dimred(ui, ctx),
            Module::Clustering => self.clustering(ui, ctx),
            Module::Spectral => self.spectral(ui),
            Module::PanelDesigner => self.pb_screen(ui),
            Module::CellCycle => self.cell_cycle_screen(ui),
            Module::Proliferation => self.proliferation_screen(ui),
            Module::Apoptosis => self.apoptosis_screen(ui),
            Module::StatsComparison => self.comparison_screen(ui),
            Module::Kinetic => self.kinetic_screen(ui),
            Module::Assays => self.assays_screen(ui),
            Module::CrossSample => self.cross_sample_screen(ui),
            Module::Classifier => self.classifier_screen(ui),
            Module::Export => self.export_module(ui),
            Module::Layout => self.layout_screen(ui, ctx),
            Module::AnalysisLog => self.analysis_log(ui),
            Module::Longitudinal => self.longitudinal_screen(ui),
            Module::Scatter3d => self.scatter3d_screen(ui),
            other => modules::placeholder(ui, other),
        }
    }

    /// Whose last gating step Undo (or Redo) takes: the sample of the graph in front, or elsewhere the sample the
    /// last step was made on. `None` on a screen that has nothing to do with gates.
    pub(super) fn undo_sample(&self, redo: bool) -> Option<usize> {
        if matches!(self.module, Module::PanelDesigner | Module::Layout) {
            return None;
        }
        if self.module == Module::Workstation {
            if let Some(w) = self.active_graph().and_then(|id| self.session.window(id)) {
                return Some(w.sample);
            }
        }
        let steps = (0..self.session.samples().len()).filter_map(|s| self.session.next_step(s, redo).map(|q| (q, s)));
        // the newest step is undone first, and done again last
        if redo { steps.min().map(|x| x.1) } else { steps.max().map(|x| x.1) }
    }

    /// Undo, redo and delete on the screens that did not take the keys themselves.
    fn late_keys(&mut self, ctx: &egui::Context) {
        if ctx.wants_keyboard_input() || self.layout_editor_active() {
            return;
        }
        let (undo, redo, del) = ctx.input_mut(|i| {
            let z = i.consume_key(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::Z);
            let y = i.consume_key(egui::Modifiers::COMMAND, egui::Key::Y);
            (i.consume_key(egui::Modifiers::COMMAND, egui::Key::Z), y || z, i.key_pressed(egui::Key::Delete))
        });
        if undo || redo {
            if matches!(self.module, Module::DimReduction | Module::Clustering) {
                self.disc_undo(redo);
            } else if let Some(s) = self.undo_sample(redo) {
                if redo { self.do_redo(s) } else { self.do_undo(s) }
            }
        }
        if del && self.module == Module::Workstation && self.active_graph().is_none() {
            if let Some((s, n)) = self.session.selected.filter(|(_, n)| *n != sf_gating::GateTree::ROOT) {
                self.gate_delete(s, n);
            }
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.wants_keyboard_input() {
            return;
        }
        let ctrl = |ctx: &egui::Context, k: egui::Key| ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, k));
        if ctx.input(|i| i.key_pressed(egui::Key::F1)) {
            self.shortcuts_open = !self.shortcuts_open;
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

    fn status_bar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::bottom("status").frame(egui::Frame::none().fill(theme::panel()).inner_margin(egui::Margin::symmetric(12.0, 4.0))).show(ctx, |ui| {
            let w = ui.available_width();
            ui.horizontal(|ui| {
                ui.allocate_ui_with_layout(egui::vec2(w * 0.68, 18.0), Layout::left_to_right(Align::Center), |ui| {
                    if let Some(t) = self.peek_text().or_else(|| self.look_text()) {
                        ui.add(egui::Label::new(RichText::new(t).size(12.0)).truncate());
                        return;
                    }
                    let (bad, undo) = (self.status_is_problem(), self.status_undo());
                    // the links keep their room: a long message is cut before them
                    let other = self.share_offer().filter(|_| undo.is_some());
                    let wide = |t: &str| ui.fonts(|f| f.layout_no_wrap(t.to_string(), eframe::egui::FontId::proportional(12.0), theme::text()).size().x);
                    let room = ui.available_width() - if bad || undo.is_some() { 70.0 } else { 0.0 } - other.as_ref().map_or(0.0, |t| wide(t) + 14.0);
                    let text = RichText::new(theme::keys(&self.status)).size(12.0);
                    let text = if bad { text.color(theme::warn()).strong() } else { text };
                    ui.scope(|ui| {
                        ui.set_max_width(room.max(60.0));
                        ui.add(egui::Label::new(text).truncate()).on_hover_text(theme::keys(&self.status));
                    });
                    if let Some(seq) = undo {
                        if ui.link(RichText::new("Undo").size(12.0)).on_hover_text("Take this change back, on every sample it touched").clicked() {
                            self.session.undo_since(seq);
                            self.status = format!("Undone: {}.", linked::step_name(&self.status));
                        }
                    }
                    if let Some(t) = other {
                        if ui.link(RichText::new(t).size(12.0)).clicked() {
                            self.take_share_offer();
                        }
                    }
                    if bad && ui.link(RichText::new("Close").size(12.0)).clicked() {
                        self.status.clear();
                        self.problem = None;
                    }
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if let Some(a) = self.agent_line() {
                        if ui.add(egui::Label::new(RichText::new(&a).size(11.0).color(theme::muted())).sense(egui::Sense::click())).on_hover_text("Show it in Activity").clicked() {
                            let n = self.ai.activity.last().map(|a| a.n);
                            self.open_activity(n);
                        }
                        ui.add_space(10.0);
                    }
                    if let Some(l) = self.session.log.last().filter(|_| self.session.log.len() > self.log_seen) {
                        ui.add(egui::Label::new(RichText::new(l).size(11.0).color(theme::warn())).truncate()).on_hover_text(l);
                    }
                });
            });
        });
    }

    fn import_flowjo(&mut self) {
        let Some(path) = rfd::FileDialog::new().add_filter("FlowJo workspace", &["wsp"]).set_title("Import FlowJo workspace").pick_file() else { return };
        self.import_flowjo_path(&path);
    }

    pub fn import_flowjo_path(&mut self, path: &std::path::Path) {
        let _ = self.try_import_flowjo_path(path);
    }

    /// Import a FlowJo workspace; the status line says what happened either way. `Err` when the file could not
    /// be read or imported.
    pub fn try_import_flowjo_path(&mut self, path: &std::path::Path) -> Result<crate::session::ImportReport, String> {
        let dir = path.parent().map(|p| p.to_path_buf()).unwrap_or_default();
        match std::fs::read_to_string(path).map_err(|e| e.to_string()).and_then(|t| self.session.import_wsp(&t, &dir)) {
            Ok(r) => {
                self.ws.reset();
                self.status = r.summary();
                Ok(r)
            }
            Err(e) => {
                self.fail(format!("Could not import {}: {e}", path.display()));
                Err(self.status.clone())
            }
        }
    }

    // ---- analysis log -----------------------------------------------------------------------------

    /// Keep every finished action the status line reported (progress messages ending in "…" are not actions).
    pub(crate) fn record_activity(&mut self) {
        let seq = self.session.undo_seq();
        if seq != self.undo_seen {
            // a change of the gating, reported by the status text set in the same frame
            let told = self.status != self.journal_last && !self.status.starts_with("Redone") && !self.status_is_problem();
            self.undo_offer = told.then(|| (self.status.clone(), self.undo_seen));
            if told {
                let status = self.status.clone();
                self.name_steps(self.undo_seen, &status);
            }
            self.undo_seen = seq;
        }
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
        /// A Boolean population as words: "CD4+ AND NOT CD8+", with each population by its path.
        fn bool_text(t: &GateTree, e: &sf_gating::BoolExpr) -> String {
            sf_gating::expr::to_text(e, &|r| t.path(r).map(|p| p.join("/")).unwrap_or_else(|_| "?".into()))
        }
        let s = &self.session;
        let n = s.samples().len();
        let mass = n > 0 && s.samples().iter().all(|x| x.channels.iter().any(|c| crate::session::is_mass_channel(c)));
        let mut out = format!("{} cytometry data were analysed with StreamFLOW {}.\n\n", if mass { "Mass" } else { "Flow" }, env!("CARGO_PKG_VERSION"));
        if n == 0 {
            out += "No samples are loaded.\n";
            return out;
        }
        let events: usize = s.samples().iter().map(|x| x.n_events).sum();
        out += &format!("Data: {n} FCS file(s), {events} events in total.\n");
        // the exact inputs (plan E4): a reader can check they hold the same files
        out += "Input files (SHA-256):\n";
        for x in s.samples() {
            let h = x.path.as_deref().map(|p| crate::methods_refs::file_sha256(p).unwrap_or_else(|| format!("not readable now ({})", p.display())));
            out += &format!("  {}  {}\n", h.unwrap_or_else(|| "not from a file".into()), x.name);
        }
        let mut comp: std::collections::BTreeMap<String, usize> = Default::default();
        for x in s.samples() {
            *comp.entry(x.comp.as_ref().map_or("none".to_string(), |c| c.source.clone())).or_default() += 1;
        }
        out += &format!("Compensation: {}.\n", comp.iter().map(|(k, v)| format!("{k} ({v} file(s))")).collect::<Vec<_>>().join("; "));
        // the markers of every panel (FR-21: only sample 0's panel was described)
        let mut panels: Vec<(Vec<String>, Vec<String>)> = Vec::new(); // markers, sample names
        for x in s.samples() {
            let marked: Vec<String> = x.base_channels().iter().filter(|c| s.marker(c).is_some() && !c.starts_with(crate::sample::COMP_PREFIX)).map(|c| s.channel_label(c)).collect();
            match panels.iter_mut().find(|p| p.0 == marked) {
                Some(p) => p.1.push(x.name.clone()),
                None => panels.push((marked, vec![x.name.clone()])),
            }
        }
        panels.retain(|p| !p.0.is_empty());
        match panels.as_slice() {
            [] => {}
            [one] => out += &format!("Markers: {}.\n", one.0.join(", ")),
            many => {
                out += &format!("Markers, {} panels:\n", many.len());
                for (k, (m, names)) in many.iter().enumerate() {
                    out += &format!("  Panel {} ({} file(s): {}{}): {}.\n", k + 1, names.len(), names.iter().take(3).cloned().collect::<Vec<_>>().join(", "), if names.len() > 3 { ", ..." } else { "" }, m.join(", "));
                }
            }
        }
        if let Some(m) = &s.map_info {
            out += &format!("Map (channels Map-1 / Map-2, population '{}'): {m}.\n", crate::embed::MAP_POPULATION);
        }
        // the gating hierarchy: every distinct population path, with the gate that defines it (first sample that has
        // it); a path first met in a later sample goes under its parent, not at the end (FR-23)
        let mut entries: Vec<(Vec<String>, String)> = Vec::new();
        for si in 0..n {
            let t = s.tree(si);
            let mut stack: Vec<NodeId> = t.children(GateTree::ROOT).map(|c| c.iter().rev().copied().collect()).unwrap_or_default();
            while let Some(node) = stack.pop() {
                if let Ok(kids) = t.children(node) {
                    stack.extend(kids.iter().rev().copied());
                }
                let Ok(path) = t.path(node) else { continue };
                if entries.iter().any(|e| e.0 == path) {
                    continue;
                }
                let what = match t.kind(node) {
                    Ok(sf_gating::NodeKind::Gate(g)) => {
                        let kind = match &g.kind {
                            sf_gating::GateKind::Rectangle => "rectangle",
                            sf_gating::GateKind::Polygon => "polygon",
                            sf_gating::GateKind::Ellipse => "ellipse",
                            sf_gating::GateKind::Interval => "interval",
                            sf_gating::GateKind::Quadrant(_) => "quadrant",
                            sf_gating::GateKind::CurlyQuad(_) => "curly quadrant",
                            sf_gating::GateKind::Percentile { .. } => "percentile range",
                            sf_gating::GateKind::Tethered { .. } => "tethered range",
                            sf_gating::GateKind::Indexed(_) => "event set (cluster, subsample or import)",
                        };
                        match &g.y_chan {
                            Some(y) => format!("{kind} gate on {} ({}) vs {} ({})", s.channel_label(&g.x_chan), g.x_scale.to_text(), s.channel_label(y), g.y_scale.to_text()),
                            None => format!("{kind} gate on {} ({})", s.channel_label(&g.x_chan), g.x_scale.to_text()),
                        }
                    }
                    Ok(sf_gating::NodeKind::Boolean(e)) => format!("Boolean: {}", bool_text(t, e)),
                    _ => "population".to_string(),
                };
                // after the last entry below its parent; a top-level population at the end
                let parent = &path[..path.len() - 1];
                let at = match entries.iter().position(|e| e.0 == parent) {
                    Some(p) => p + 1 + entries[p + 1..].iter().take_while(|e| e.0.starts_with(parent) && e.0.len() > parent.len()).count(),
                    None => entries.len(),
                };
                entries.insert(at, (path, what));
            }
        }
        let lines: Vec<String> = entries.iter().map(|(path, what)| format!("  {}{}: {what}", "  ".repeat(path.len().saturating_sub(1)), path.last().cloned().unwrap_or_default())).collect();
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
        // the papers behind the methods that were used (only those)
        let names: Vec<String> = self.session.samples().iter().map(|x| x.name.clone()).collect();
        let done: String = out.lines().filter(|l| !l.contains(" → ERROR: ")).map(|l| format!("{l}\n")).collect();
        out += &crate::methods_refs::reference_list(&crate::methods_refs::used(&crate::methods_refs::without_file_names(&done, &names)));
        out
    }

    fn analysis_log(&mut self, ui: &mut egui::Ui) {
        egui::Frame::none().inner_margin(16.0).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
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
                if ui.button("Save the whole log…").on_hover_text("Methods, every step, and the MIFlowCyt checklist. Its steps can be run again. Saved as a web page (.html) it also shows the gates and every count, for a reader without StreamFLOW.").clicked() {
                    if let Some(p) = rfd::FileDialog::new().add_filter("Text", &["md", "txt"]).add_filter("Web page with the gates and counts", &["html"]).set_file_name("analysis log.md").save_file() {
                        let input = sf_core::json::Json::obj().with("path", sf_core::json::Json::Str(p.display().to_string())).with("overwrite", sf_core::json::Json::Bool(true));
                        let out = self.run_as_user("save_analysis_log", &input);
                        if out.is_error {
                            self.fail(out.text);
                        }
                    }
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
                ui.separator();
                for (w, label) in [(sheet::Work::Certificate, "Certificate…"), (sheet::Work::CheckCertificate, "Check a certificate…"), (sheet::Work::Replay, "Run earlier work again…")] {
                    if ui.button(label).on_hover_text(w.about().why).clicked() {
                        self.open_sheet(w, 0, vec![]);
                    }
                }
                if ui.button("Clear").clicked() {
                    self.journal.clear();
                    self.session.log.clear();
                }
            });
            theme::caption(ui, "Every action the app completed, newest first, and below it the warnings from loading, evaluation and imports. Nothing is hidden: a gate that could not be evaluated is reported here.");
            ui.add_space(8.0);
            theme::panel_scroll(ui, |ui| {
                theme::section(ui, "Steps");
                if self.journal.is_empty() {
                    ui.label(RichText::new("Nothing has been done yet.").color(theme::muted()));
                }
                for (t, m) in self.journal.iter().rev() {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(t).color(theme::muted()).monospace());
                        let bad = m.contains("failed") || m.contains("Could not") || m.contains("Cannot") || m.contains("Nothing was");
                        ui.label(RichText::new(m).color(if bad { theme::warn() } else { theme::text() }));
                    });
                }
                ui.add_space(10.0);
                theme::section(ui, "Warnings");
                if self.session.log.is_empty() {
                    ui.label(RichText::new("Nothing to report.").color(theme::muted()));
                }
                for (i, l) in self.session.log.iter().enumerate().rev() {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(format!("{:>3}", i + 1)).color(theme::muted()).monospace());
                        ui.label(RichText::new(l).color(if l.contains("skipped") || l.contains("not in this") || l.contains("CHECK") { theme::warn() } else { theme::text() }));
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
        if let Some(c) = self.capture.as_mut().filter(|c| c.window == egui::ViewportId::ROOT) {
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
                self.finish_capture(c, &img, ctx.pixels_per_point());
            }
        }
    }

    fn finish_capture(&mut self, c: Capture, img: &egui::ColorImage, points: f32) {
        let region = img.region(&c.rect, Some(points));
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

    /// The command line's picture is taken in a moment: where it goes.
    fn shot_soon(&self) -> Option<std::path::PathBuf> {
        self.shot.as_ref().filter(|s| s.wait_frames == 1).map(|s| s.path.clone())
    }
}

/// One analyte's standard curve as it is drawn: concentration against the beads' median.
#[derive(Debug, Clone)]
pub(crate) struct BeadCurve {
    pub name: String,
    pub line: Vec<(f64, f64)>,
    pub dots: Vec<(f64, f64)>,
    pub range: Option<(f64, f64)>,
}

/// Where a captured region goes.
pub(crate) enum CaptureDest {
    File(std::path::PathBuf),
    Clipboard,
}

/// egui temp-data key where a plot's "Copy image" / "Save PNG…" leaves its request for the app (see `plot_panel`).
pub(crate) const PLOT_CAPTURE: &str = "streamflow_plot_capture";
type CaptureRequest = std::sync::Arc<std::sync::Mutex<Option<(egui::Rect, CaptureDest)>>>;

struct Capture {
    rect: egui::Rect,
    dest: CaptureDest,
    frames: u32,
    requested: bool,
    /// The window it is taken of.
    window: egui::ViewportId,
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
        self.own.keep_pace();
        self.show(ctx);
        self.poll_capture(ctx);
        if let Some(s) = self.shot.as_mut() {
            ctx.request_repaint();
            let (from, n) = *s.began.get_or_insert((std::time::Instant::now(), s.wait_frames));
            if s.wait_frames == 1 {
                eprintln!("{n} frames in {} ms", from.elapsed().as_millis());
            }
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
