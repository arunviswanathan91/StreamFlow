//! The frame every screen shares: the menu bar (File, Edit, View, Gate, Plot, Samples, Analysis, Help) and the
//! module bar of icons on the left. Every menu item calls the same code as its button or key elsewhere, and shows
//! its shortcut. Items that act on a graph use the ACTIVE graph: the Workstation tab that is showing.

use super::icons::{self, Icon};
use super::workstation::Tab;
use super::{theme, workspace_file, App, Module};
use crate::density::PlotKind;
use crate::drawing::Tool;
use crate::session::ALL_SAMPLES;
use eframe::egui::{self, Align, Layout, RichText, Vec2};
use sf_gating::GateTree;

impl Module {
    pub fn icon_shape(self) -> Icon {
        match self {
            Module::Workstation => Icon::Workstation,
            Module::Compensation => Icon::Compensation,
            Module::Statistics => Icon::Statistics,
            Module::Qc => Icon::Qc,
            Module::DimReduction => Icon::DimReduction,
            Module::Clustering => Icon::Clustering,
            Module::Spectral => Icon::Spectral,
            Module::PanelDesigner => Icon::Panel,
            Module::CellCycle => Icon::CellCycle,
            Module::Proliferation => Icon::Proliferation,
            Module::Apoptosis => Icon::Apoptosis,
            Module::StatsComparison => Icon::StatsComparison,
            Module::Kinetic => Icon::Kinetic,
            Module::Assays => Icon::Assays,
            Module::Classifier => Icon::Classifier,
            Module::CrossSample => Icon::CrossSample,
            Module::Longitudinal => Icon::Longitudinal,
            Module::Scatter3d => Icon::N3dScatter,
            Module::Export => Icon::Export,
            Module::Layout => Icon::Page,
            Module::Plugins => Icon::Plugin,
            Module::AnalysisLog => Icon::Log,
        }
    }
}

/// A menu entry with its shortcut on the right; `enabled` greys it out.
pub(super) fn item(ui: &mut egui::Ui, enabled: bool, label: &str, key: &str) -> bool {
    let b = egui::Button::new(label).shortcut_text(theme::keys(key)).min_size(Vec2::new(230.0, 0.0));
    ui.add_enabled(enabled, b).clicked()
}

/// A checkable menu entry.
pub(super) fn check(ui: &mut egui::Ui, on: bool, label: &str, key: &str) -> bool {
    let b = egui::Button::new(format!("{}  {label}", if on { "✓" } else { "    " })).shortcut_text(theme::keys(key)).min_size(Vec2::new(230.0, 0.0));
    ui.add(b).clicked()
}

/// What the Classic look adds to the keys.
const CLASSIC_KEYS: [(&str, &str); 6] = [
    ("Samples table: open the row · rename it", "Enter · F2"),
    ("Samples table: fold · unfold", "← · →"),
    ("Close the active graph window", "Ctrl+W"),
    ("Step the sample in every graph window", "Shift+click ‹ or ›"),
    ("Make a graph window large, and back", "double-click its title"),
    ("Fold the ribbon", "double-click a tab"),
];

impl App {
    /// The graph window the Workstation is showing, if any.
    pub fn active_graph(&self) -> Option<u64> {
        match self.ws.tab {
            Tab::Graph(id) if self.session.window(id).is_some() => Some(id),
            _ => None,
        }
    }

    pub(super) fn set_tool(&mut self, id: u64, t: Tool) {
        if let Some(w) = self.session.window_mut(id) {
            w.tool = t;
            w.drawing.cancel();
        }
    }

    /// Change the active graph's plot type (as the graph's own selector does).
    pub fn set_plot_kind(&mut self, id: u64, kind: PlotKind) {
        if let Some(win) = self.session.window_mut(id) {
            win.kind = kind;
            if kind == PlotKind::Histogram && !matches!(win.tool, Tool::Interval | Tool::Pointer) {
                win.tool = Tool::Interval; // a histogram has no second axis
            }
        }
        if let Some(g) = self.ws.graphs.get_mut(&id) {
            g.refit = true;
        }
    }

    pub(super) fn menu_bar(&mut self, ctx: &egui::Context) {
        let active = self.active_graph();
        let w = active.and_then(|id| self.session.window(id).cloned());
        egui::TopBottomPanel::top("menubar").frame(egui::Frame::none().fill(theme::panel()).inner_margin(egui::Margin::symmetric(8.0, 3.0))).show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.style_mut().spacing.button_padding = Vec2::new(8.0, 3.0);

                egui::menu::bar(ui, |ui| {
                ui.menu_button("File", |ui| {
                    if item(ui, true, "Load FCS files…", "Ctrl+O") {
                        ui.close_menu();
                        self.open_fcs();
                    }
                    if item(ui, true, "Load a folder…", "") {
                        ui.close_menu();
                        self.open_folder(false);
                    }
                    if item(ui, true, "Load a folder with sub-folders…", "") {
                        ui.close_menu();
                        self.open_folder(true);
                    }
                    if item(ui, !self.session.samples().is_empty(), "Link images…", "") {
                        ui.close_menu();
                        self.link_images_dialog();
                    }
                    if item(ui, !self.session.samples().is_empty(), "Link Amnis .cif to this sample…", "") {
                        ui.close_menu();
                        self.link_cif_dialog();
                    }
                    ui.menu_button("Images, with every setting", |ui| self.full_items(ui, &["link_images", "open_images"]));
                    if item(ui, true, "Open images as a sample…", "") {
                        ui.close_menu();
                        self.open_images_dialog(false);
                    }
                    if item(ui, true, "Open Amnis .cif / .rif…", "") {
                        ui.close_menu();
                        self.open_images_dialog(true);
                    }
                    ui.separator();
                    if item(ui, true, "New workspace", "") {
                        ui.close_menu();
                        self.request(workspace_file::Pending::New, ctx);
                    }
                    if item(ui, true, "Open workspace…", "") {
                        ui.close_menu();
                        self.request(workspace_file::Pending::Open, ctx);
                    }
                    if item(ui, !self.session.samples().is_empty(), "Export FlowJo workspace (.wsp)…", "") {
                        ui.close_menu();
                        if let Some(p) = rfd::FileDialog::new().add_filter("FlowJo workspace", &["wsp"]).set_file_name("streamflow.wsp").save_file() {
                            self.status = self.export_flowjo_workspace(&p).unwrap_or_else(|e| e);
                        }
                    }
                    if item(ui, true, "Import FlowJo workspace (.wsp)…", "") {
                        ui.close_menu();
                        self.import_flowjo();
                    }
                    if item(ui, true, "Save workspace", "Ctrl+S") {
                        ui.close_menu();
                        self.save_workspace();
                    }
                    if item(ui, true, "Save workspace as…", "Ctrl+Shift+S") {
                        ui.close_menu();
                        self.save_workspace_as();
                    }
                    ui.checkbox(&mut self.file.autosave, format!("Recovery copy every {} min", workspace_file::AUTOSAVE_MINUTES)).on_hover_text("While there are unsaved changes, a copy is written beside the workspace file (name.autosave.sfw), or to %APPDATA%\\StreamFLOW for a workspace never saved. Your workspace file itself is only written when you save.");
                    ui.separator();
                    let has = !self.session.samples().is_empty();
                    if item(ui, has, "Save gating template…", "") {
                        ui.close_menu();
                        let si = self.ws.tree_sample.min(self.session.samples().len().saturating_sub(1));
                        if let Some(p) = rfd::FileDialog::new().add_filter("StreamFLOW gating template", &["sfg"]).set_file_name("gating.sfg").save_file() {
                            self.status = self.save_gating_template(si, &p).unwrap_or_else(|e| e);
                        }
                    }
                    if item(ui, has, "Apply gating template to every sample…", "") {
                        ui.close_menu();
                        if let Some(p) = rfd::FileDialog::new().add_filter("StreamFLOW gating template", &["sfg"]).pick_file() {
                            let all: Vec<usize> = (0..self.session.samples().len()).collect();
                            self.status = self.apply_gating_template(&p, &all, true).unwrap_or_else(|e| e);
                        }
                    }
                    ui.separator();
                    if item(ui, true, "Export group…", "") {
                        ui.close_menu();
                        self.gx.group = self.ws.cur_group.clone().unwrap_or_else(|| ALL_SAMPLES.to_string());
                        self.gx.open = true;
                    }
                    if item(ui, true, "Export…", "") {
                        ui.close_menu();
                        self.set_module(Module::Export);
                    }
                    ui.separator();
                    if item(ui, true, "Quit", "") {
                        ui.close_menu();
                        self.request(workspace_file::Pending::Close, ctx);
                    }
                });

                ui.menu_button("Edit", |ui| {
                    // in the Layout editor, Undo / Redo are the layout's (as Ctrl+Z / Ctrl+Y are there)
                    if self.layout_editor_active() {
                        let (u, r) = (self.lay.ed.history.can_undo(), self.lay.ed.history.can_redo());
                        if item(ui, u, "Undo layout change", "Ctrl+Z") {
                            ui.close_menu();
                            self.editor_undo(false);
                        }
                        if item(ui, r, "Redo layout change", "Ctrl+Y") {
                            ui.close_menu();
                            self.editor_undo(true);
                        }
                    } else if matches!(self.module, Module::DimReduction | Module::Clustering) {
                        // these screens keep their own steps: names, picks and what was put in the trees from here
                        for redo in [false, true] {
                            if item(ui, self.disc_can_undo(redo), if redo { "Redo" } else { "Undo" }, if redo { "Ctrl+Y" } else { "Ctrl+Z" }) {
                                ui.close_menu();
                                self.disc_undo(redo);
                            }
                        }
                    } else {
                        let sample = self.undo_sample(false);
                        if item(ui, sample.is_some_and(|s| self.session.can_undo(s)), &sample.map_or("Undo".into(), |s| self.undo_label(s, false)), "Ctrl+Z") {
                            ui.close_menu();
                            self.do_undo(sample.unwrap());
                        }
                        let sample = self.undo_sample(true);
                        if item(ui, sample.is_some_and(|s| self.session.can_redo(s)), &sample.map_or("Redo".into(), |s| self.undo_label(s, true)), "Ctrl+Y") {
                            ui.close_menu();
                            self.do_redo(sample.unwrap());
                        }
                    }
                    ui.separator();
                    let gated = self.session.selected.filter(|(_, n)| *n != GateTree::ROOT);
                    if item(ui, gated.is_some(), "Rename population", "") {
                        ui.close_menu();
                        let (s, n) = gated.unwrap();
                        self.set_module(Module::Workstation);
                        self.start_rename(s, n);
                    }
                    if item(ui, gated.is_some(), "Delete gate", "Del") {
                        ui.close_menu();
                        let (s, n) = gated.unwrap();
                        self.gate_delete(s, n);
                    }
                });

                ui.menu_button("View", |ui| {
                    ui.menu_button("Theme", |ui| {
                        for c in theme::Choice::ALL {
                            if ui.radio(self.theme_choice == c, c.label()).clicked() {
                                ui.close_menu();
                                self.set_theme(c);
                            }
                        }
                    });
                    ui.menu_button("Look", |ui| {
                        for l in theme::Look::ALL {
                            if ui.radio(self.look == l, l.label()).clicked() {
                                ui.close_menu();
                                self.set_look(l);
                            }
                        }
                    });
                    if self.own.native {
                        if check(ui, self.own_on(), "Graphs and screens in windows of their own", "") {
                            ui.close_menu();
                            self.set_own(!self.own_on());
                        }
                        let open = self.own_list();
                        if !open.is_empty() {
                            ui.menu_button("Bring to the front", |ui| {
                                for (name, v) in open {
                                    if ui.button(name).clicked() {
                                        ui.close_menu();
                                        self.own.raise = Some(v);
                                    }
                                }
                            });
                        }
                    }
                    ui.separator();
                    if self.look == theme::Look::StreamFlow && check(ui, self.nav_expanded, "Module names beside the icons", "") {
                        ui.close_menu();
                        self.show_names(!self.nav_expanded);
                    }
                    for side in [super::docks::Side::Left, super::docks::Side::Right, super::docks::Side::Bottom] {
                        if let Some(t) = self.has_dock(side) {
                            if check(ui, self.dock_open(side), &format!("{t} panel"), side.key()) {
                                ui.close_menu();
                                self.toggle_dock(side);
                            }
                        }
                    }
                    if check(ui, self.focus, "Focus on the results (fold every panel)", "F11") {
                        ui.close_menu();
                        self.toggle_focus();
                    }
                    if item(ui, true, "Agent activity", "") {
                        ui.close_menu();
                        self.open_activity(None);
                    }
                    if check(ui, self.ai.open, "Connect an AI agent", "F2") {
                        ui.close_menu();
                        self.ai.open = !self.ai.open;
                    }
                    if check(ui, self.ws.options_open, "Plot options", "") {
                        ui.close_menu();
                        self.ws.options_open = !self.ws.options_open;
                    }
                    if item(ui, true, "Back to what was shown", "Backspace") {
                        ui.close_menu();
                        self.go_back(false);
                    }
                    if item(ui, true, "Forward again", "Shift+Backspace") {
                        ui.close_menu();
                        self.go_back(true);
                    }
                    ui.separator();
                    if check(ui, !self.ws.linked.lit_off, "Light cells when pointing at a population", "") {
                        ui.close_menu();
                        self.set_lit(self.ws.linked.lit_off);
                    }
                    ui.separator();
                    if item(ui, true, "Keyboard shortcuts", "F1") {
                        ui.close_menu();
                        self.shortcuts_open = true;
                    }
                });

                ui.menu_button("Gate", |ui| {
                    if item(ui, !self.session.samples().is_empty(), "Boolean population (AND, OR, NOT, combinations)…", "") {
                        ui.close_menu();
                        self.bool_dlg.open = true;
                    }
                    ui.menu_button("By numbers and words", |ui| self.full_items(ui, &["create_gate", "edit_gate", "create_boolean", "delete_population"]));
                    ui.menu_button("Across samples", |ui| self.full_items(ui, &["adapt_gate", "check_robustness", "apply_gating_template"]));
                    ui.separator();
                    let Some((id, w)) = active.zip(w.clone()) else {
                        ui.label(RichText::new("Open a population in the Workstation first.").color(theme::muted()));
                        return;
                    };
                    if ui.button("Range gate from percentiles…").on_hover_text("A range gate on one channel whose edges are percentiles of this population, or a factor times one (2 × median); worked out again on every sample").clicked() {
                        ui.close_menu();
                        self.open_range_gate(id);
                    }
                    ui.separator();
                    for (t, key) in [(Tool::Pointer, "N"), (Tool::Polygon, "P"), (Tool::Rectangle, "R"), (Tool::Ellipse, "E"), (Tool::Interval, "I"), (Tool::Quadrant, "Q"), (Tool::Bisector, "B"), (Tool::Wand, "W"), (Tool::Lasso, "L")] {
                        let usable = w.kind != PlotKind::Histogram || matches!(t, Tool::Interval | Tool::Pointer | Tool::Bisector | Tool::Wand);
                        let b = egui::Button::new(format!("{}  {}", if w.tool == t { "●" } else { "    " }, t.label())).shortcut_text(key).min_size(Vec2::new(230.0, 0.0));
                        if ui.add_enabled(usable, b).clicked() {
                            ui.close_menu();
                            self.set_tool(id, t);
                        }
                    }
                    ui.separator();
                    self.share_items(ui);
                    ui.separator();
                    let (s, n) = self.session.selected.filter(|s| s.0 == w.sample).unwrap_or((w.sample, w.node));
                    ui.menu_button(format!("Ask about {}", self.pop_name(s, n)), |ui| self.ask_items(ui, s, n));
                    for k in [super::sheet::Work::VirtualFmo, super::sheet::Work::PooledCut] {
                        self.sheet_item(ui, k, true, s, n);
                    }
                    ui.separator();
                    let fmo = self.session.fmo(&w.x_chan).is_some() || (w.kind != PlotKind::Histogram && self.session.fmo(&w.y_chan).is_some());
                    if item(ui, true, if fmo { "Clear the FMO reference" } else { "Set FMO reference from this graph" }, "") {
                        ui.close_menu();
                        self.toggle_fmo_public(id);
                    }
                });

                ui.menu_button("Plot", |ui| {
                    let Some((id, w)) = active.zip(w.clone()) else {
                        ui.label(RichText::new("Open a population in the Workstation first.").color(theme::muted()));
                        return;
                    };
                    ui.menu_button("Plot type", |ui| {
                        for k in PlotKind::ALL {
                            if ui.radio(w.kind == k, k.label()).clicked() {
                                ui.close_menu();
                                self.set_plot_kind(id, k);
                            }
                        }
                    });
                    let hist = w.kind == PlotKind::Histogram;
                    if item(ui, !hist, "Transpose axes", "Alt+T") {
                        ui.close_menu();
                        self.axis_action(id, true, 0);
                    }
                    for (label, key, x, d) in [("Next X parameter", "Alt+→", true, 1), ("Previous X parameter", "Alt+←", true, -1), ("Next Y parameter", "Alt+↓", false, 1), ("Previous Y parameter", "Alt+↑", false, -1)] {
                        if item(ui, x || !hist, label, key) {
                            ui.close_menu();
                            self.axis_action(id, x, d);
                        }
                    }
                    ui.separator();
                    if item(ui, true, "Fit to the population", "") {
                        ui.close_menu();
                        self.refit_window(id);
                    }
                    let strip = self.ws.graphs.get(&id).is_some_and(|g| g.strip_open);
                    self.full_items(ui, &["channel_summary", "suggest_transform"]);
                    if item(ui, true, "New channel from a formula…", "") {
                        ui.close_menu();
                        self.open_sheet_here(super::sheet::Work::Formula);
                    }
                    if item(ui, true, "Cells on the edge of the plot…", "") {
                        ui.close_menu();
                        self.open_sheet_node(super::sheet::Work::Edges, w.sample, w.node);
                    }
                    if item(ui, true, "Scales for new workspaces…", "") {
                        ui.close_menu();
                        self.open_sheet_here(super::sheet::Work::Scales);
                    }
                    if check(ui, strip, "Compare across samples", "") {
                        ui.close_menu();
                        self.set_strip_open(id, !strip);
                    }
                    let det = self.ws.detached.contains(&id);
                    if check(ui, det, "Detach into its own window", "") {
                        ui.close_menu();
                        if det {
                            self.ws.detached.remove(&id);
                        } else {
                            self.ws.detached.insert(id);
                        }
                    }
                    ui.menu_button("Export this graph", |ui| self.export_menu(ui, id, &w));
                });

                ui.menu_button("Samples", |ui| {
                    let hop = |app: &App, d: i32| w.as_ref().and_then(|w| app.step_sample(w.sample, d));
                    let (prev, next) = (hop(self, -1), hop(self, 1));
                    if item(ui, prev.is_some(), "Previous sample", "←") {
                        ui.close_menu();
                        self.hop_sample(active.unwrap(), prev.unwrap());
                    }
                    if item(ui, next.is_some(), "Next sample", "→") {
                        ui.close_menu();
                        self.hop_sample(active.unwrap(), next.unwrap());
                    }
                    ui.separator();
                    if item(ui, !self.session.samples().is_empty(), "Gating strategy figure…", "") {
                        ui.close_menu();
                        let si = w.as_ref().map_or(self.ws.tree_sample, |w| w.sample).min(self.session.samples().len().saturating_sub(1));
                        let stem = self.session.sample(si).name.trim_end_matches(".fcs").to_string();
                        if let Some(p) = rfd::FileDialog::new().add_filter("PDF", &["pdf"]).add_filter("SVG", &["svg"]).add_filter("PNG", &["png"]).set_file_name(format!("{stem} gating strategy.pdf")).save_file() {
                            self.status = self.save_strategy(si, &p).unwrap_or_else(|e| format!("Could not make the figure: {e}"));
                        }
                    }
                    if item(ui, !self.session.samples().is_empty(), "FCS diagnostics…", "") {
                        ui.close_menu();
                        let si = w.as_ref().map_or(self.ws.tree_sample, |w| w.sample).min(self.session.samples().len().saturating_sub(1));
                        self.dlg.diag = Some((si, 0, String::new()));
                    }
                    if item(ui, !self.session.samples().is_empty(), "Panel spectral check…", "") {
                        ui.close_menu();
                        let si = w.as_ref().map_or(self.ws.tree_sample, |w| w.sample).min(self.session.samples().len().saturating_sub(1));
                        self.dlg.panel = Some(self.panel_report(si));
                    }
                    ui.menu_button("Cell images", |ui| self.full_items(ui, &["image_set", "get_event_image"]));
                    if item(ui, !self.session.samples().is_empty(), "What each channel is…", "") {
                        ui.close_menu();
                        self.open_sheet_here(super::sheet::Work::Channels);
                    }
                    if item(ui, !self.session.samples().is_empty(), "About the samples…", "") {
                        ui.close_menu();
                        self.about.open = true;
                    }
                    if item(ui, !self.session.samples().is_empty(), "Take this sample out…", "") {
                        ui.close_menu();
                        self.dlg.take_out = Some(w.as_ref().map_or(self.ws.tree_sample, |w| w.sample).min(self.session.samples().len().saturating_sub(1)));
                    }
                    if item(ui, true, "Groups…", "") {
                        ui.close_menu();
                        self.open_group_manager(ALL_SAMPLES);
                    }
                    if item(ui, true, "Channel markers…", "") {
                        ui.close_menu();
                        self.ws.markers_open = true;
                    }
                    let si = w.as_ref().map(|w| w.sample).or(self.session.selected.map(|s| s.0));
                    if item(ui, si.is_some(), "FCS keywords…", "") {
                        ui.close_menu();
                        self.dlg.keywords = si;
                    }
                    ui.separator();
                    if item(ui, true, "Compensation…", "") {
                        ui.close_menu();
                        self.set_module(Module::Compensation);
                    }
                });

                ui.menu_button("Analysis", |ui| {
                    for (gi, (group, items)) in Module::GROUPS.iter().enumerate() {
                        if gi > 0 {
                            ui.separator();
                        }
                        ui.label(RichText::new(*group).size(11.0).color(theme::muted()));
                        for &m in items.iter() {
                            if ui.radio(self.module == m, m.label()).clicked() {
                                ui.close_menu();
                                self.set_module(m);
                            }
                        }
                    }
                });

                ui.menu_button("Help", |ui| {
                    if item(ui, true, "Keyboard shortcuts", "F1") {
                        ui.close_menu();
                        self.shortcuts_open = true;
                    }
                    ui.label(RichText::new("Double-click a population to open it.").color(theme::muted()));
                });

                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    self.agent_badge(ui);
                    if let Some(job) = self.disc.job_label() {
                        if ui.small_button("Stop").on_hover_text("Stop it. What was there before stays.").clicked() {
                            self.disc_stop();
                        }
                        ui.label(RichText::new(format!("⏳ {job}")).color(theme::warn()).size(12.0));
                        ui.add(egui::Spinner::new().size(14.0));
                        ui.add_space(8.0);
                    }
                    let n = self.session.samples().len();
                    let ev: usize = self.session.samples().iter().map(|s| s.n_events).sum();
                    ui.label(RichText::new(format!("{n} sample{}  ·  {} events", if n == 1 { "" } else { "s" }, thousands(ev))).color(theme::muted()).size(12.0));
                });
            });
        });
    }

    pub(super) fn full_items(&mut self, ui: &mut egui::Ui, tools: &[&str]) {
        for w in tools.iter().filter_map(|t| super::sheet::Work::full(t)) {
            self.full_item(ui, w);
        }
    }

    /// A menu line that opens a command with every setting.
    pub(super) fn full_item(&mut self, ui: &mut egui::Ui, w: super::sheet::Work) {
        let a = w.about();
        let on = w.works_empty() || !self.session.samples().is_empty();
        if ui.add_enabled(on, egui::Button::new(format!("{}…", a.title.trim_end_matches('?')))).on_hover_text(a.why).clicked() {
            ui.close_menu();
            self.open_sheet_here(w);
        }
    }

    /// The column of module icons; their names stand beside them unless the user folds them away.
    pub(super) fn module_bar(&mut self, ctx: &egui::Context) {
        // a narrow window needs the room for its panels: icons only there, each with its name on pointing
        let room = ctx.screen_rect().width() >= NAMES_FROM;
        // at once, not sliding: every graph and panel beside it would be laid out anew on each step
        let wdt = if self.nav_expanded && room { NAMES_W } else { 46.0 };
        egui::SidePanel::left("nav").exact_width(wdt).resizable(false).frame(egui::Frame::none().fill(theme::panel()).inner_margin(egui::Margin::symmetric(5.0, 6.0))).show(ctx, |ui| {
            let names = self.nav_expanded && room;
            if room {
            egui::TopBottomPanel::bottom("nav_fold").exact_height(24.0).show_separator_line(false).frame(egui::Frame::none()).show_inside(ui, |ui| {
                let (r, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 24.0), egui::Sense::click());
                let color = if resp.hovered() { theme::text() } else { theme::muted() };
                if resp.hovered() {
                    ui.painter().rect_filled(r, 5.0, theme::hover());
                }
                let at = egui::Rect::from_center_size(egui::pos2(r.left() + 18.0, r.center().y), Vec2::splat(14.0));
                icons::paint(ui.painter(), at, if names { icons::Icon::ChevronLeft } else { icons::Icon::ChevronRight }, color);
                if names {
                    ui.painter().text(egui::pos2(r.left() + 36.0, r.center().y), egui::Align2::LEFT_CENTER, "Icons only", egui::FontId::proportional(12.0), color);
                }
                if resp.on_hover_text(if names { "Fold the names away" } else { "Show the names" }).clicked() {
                    self.show_names(!self.nav_expanded);
                }
            });
            }
            egui::ScrollArea::vertical().auto_shrink([false, false]).scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                for (gi, (group, items)) in Module::GROUPS.iter().enumerate() {
                    if gi > 0 {
                        ui.add_space(4.0);
                        theme::rule(ui);
                        ui.add_space(4.0);
                    }
                    if names {
                        ui.label(RichText::new(*group).size(11.0).color(theme::muted()));
                    }
                    for &m in items.iter() {
                        if module_button(ui, m, self.module == m, names).clicked() {
                            self.set_module(m);
                        }
                    }
                }
            });
        });
    }

    /// F1 / Help ▸ Keyboard shortcuts.
    pub(super) fn shortcuts_window(&mut self, ctx: &egui::Context) {
        if !self.shortcuts_open {
            return;
        }
        let mut open = true;
        egui::Window::new("Keyboard shortcuts").open(&mut open).collapsible(false).resizable(false).show(ctx, |ui| {
            egui::Grid::new("keys").num_columns(2).striped(true).spacing([24.0, 4.0]).show(ui, |ui| {
                for (what, key) in [
                    ("Pointer · Polygon · Rectangle", "N · P · R"),
                    ("Ellipse · Interval · Quadrant", "E · I · Q"),
                    ("Split in two · Wand · Lasso", "B · W · L"),
                    ("Previous / next sample", "← / →"),
                    ("Look at another sample", "hold it in the list"),
                    ("Go through the populations", "↑ / ↓"),
                    ("Back · forward to what was shown", "Backspace · Shift+Backspace"),
                    ("Light a population's cells", "point at it in the tree"),
                    ("Look inside a gate", "hold Space over it"),
                    ("Name the cells under the pointer", "hold Shift over a graph"),
                    ("Find cells by their markers", "F, then CD4+ FoxP3+"),
                    ("Cells on the gate's line · in no gate", "hold U · hold X"),
                    ("Follow one cell through the gates", "hold C on a dot"),
                    ("What else tells a population apart", "D"),
                    ("The gate on every sample · next odd sample", "A · O"),
                    ("Move a gate in this sample only", "Alt+drag"),
                    ("Send a range's edge to the nearest dip", "double-click the edge"),
                    ("Try other channels on an axis", "click its name"),
                    ("One graph large, and back", "1 … 9"),
                    ("Move the selected gate · larger steps", "Ctrl+arrows · Ctrl+Shift+arrows"),
                    ("Undo / redo", "Ctrl+Z / Ctrl+Y"),
                    ("See how it was before the last step", "hold the Undo button"),
                    ("Copy a result as text (and its gate)", "Ctrl+C"),
                    ("Delete the selected population", "Del"),
                    ("Transpose axes", "Alt+T"),
                    ("Next / previous X parameter", "Alt+→ / Alt+←"),
                    ("Next / previous Y parameter", "Alt+↓ / Alt+↑"),
                    ("Zoom a graph", "mouse wheel"),
                    ("Open a population", "double-click it"),
                    ("Load FCS files", "Ctrl+O"),
                    ("Save workspace · under another name", "Ctrl+S · Ctrl+Shift+S"),
                    ("The AI agent's panel", "F2"),
                    ("Left panel · right panel · bottom panel", "Ctrl+B · Ctrl+Alt+B · Ctrl+J"),
                    ("Focus on the results (every panel folded)", "F11 · Esc"),
                    ("This list", "F1"),
                ]
                .into_iter()
                .chain(CLASSIC_KEYS.into_iter().filter(|_| self.look == theme::Look::Classic))
                {
                    ui.label(what);
                    ui.label(RichText::new(theme::keys(key)).monospace());
                    ui.end_row();
                }
            });
        });
        self.shortcuts_open = open;
    }
}

/// The bar with names: as wide as the longest one needs, no wider.
const NAMES_W: f32 = 160.0;
/// The window width from which the names fit beside the panels.
const NAMES_FROM: f32 = 1200.0;

fn names_path() -> Option<std::path::PathBuf> {
    super::plot_export::prefs_path().map(|p| p.with_file_name("module-names.txt"))
}

/// The user's saved choice (names are shown when nothing is saved).
pub(super) fn load_names_off() -> bool {
    names_path().and_then(|p| std::fs::read_to_string(p).ok()).is_some_and(|s| s.trim() == "off")
}

impl App {
    fn show_names(&mut self, on: bool) {
        self.nav_expanded = on;
        if let Some(p) = names_path() {
            let _ = p.parent().map(std::fs::create_dir_all);
            let _ = std::fs::write(p, if on { "on" } else { "off" });
        }
    }
}

fn module_button(ui: &mut egui::Ui, m: Module, selected: bool, names: bool) -> egui::Response {
    // with names the rows are closer, so that the group headings fit without scrolling
    let h = if names { 27.0 } else { 31.0 };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), h), egui::Sense::click());
    let p = ui.painter();
    if selected {
        p.rect_filled(rect, 5.0, theme::accent_dim());
        p.rect_filled(egui::Rect::from_min_size(rect.left_top() + Vec2::new(0.0, 7.0), Vec2::new(3.0, h - 14.0)), 2.0, theme::accent());
    } else if resp.hovered() {
        p.rect_filled(rect, 5.0, theme::hover());
    }
    let color = if selected || resp.hovered() { theme::text() } else { theme::muted() };
    let icon_rect = egui::Rect::from_center_size(egui::pos2(rect.left() + 18.0, rect.center().y), Vec2::splat(20.0));
    icons::paint(p, icon_rect, m.icon_shape(), color);
    if names {
        p.text(egui::pos2(rect.left() + 36.0, rect.center().y), egui::Align2::LEFT_CENTER, m.label(), egui::FontId::proportional(13.0), color);
        resp
    } else {
        resp.on_hover_text(m.label())
    }
}

/// 3266468 -> "3,266,468".
pub fn thousands(n: usize) -> String {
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
