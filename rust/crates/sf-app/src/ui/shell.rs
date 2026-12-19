//! The frame every screen shares: the menu bar (File, Edit, View, Gate, Plot, Samples, Analysis, Help) and the
//! module bar of icons on the left. Every menu item calls the same code as its button or key elsewhere, and shows
//! its shortcut. Items that act on a graph use the ACTIVE graph: the Workstation tab that is showing.

use super::icons::{self, Icon};
use super::workstation::Tab;
use super::{theme, workspace_file, App, Module};
use crate::density::PlotKind;
use crate::drawing::Tool;
use crate::session::{DrawTarget, ALL_SAMPLES};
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
fn item(ui: &mut egui::Ui, enabled: bool, label: &str, key: &str) -> bool {
    let b = egui::Button::new(label).shortcut_text(key).min_size(Vec2::new(230.0, 0.0));
    ui.add_enabled(enabled, b).clicked()
}

/// A checkable menu entry.
fn check(ui: &mut egui::Ui, on: bool, label: &str, key: &str) -> bool {
    let b = egui::Button::new(format!("{}  {label}", if on { "✓" } else { "    " })).shortcut_text(key).min_size(Vec2::new(230.0, 0.0));
    ui.add(b).clicked()
}

impl App {
    /// The graph window the Workstation is showing, if any.
    pub fn active_graph(&self) -> Option<u64> {
        match self.ws.tab {
            Tab::Graph(id) if self.session.window(id).is_some() => Some(id),
            _ => None,
        }
    }

    fn set_tool(&mut self, id: u64, t: Tool) {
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
                    } else {
                        let sample = w.as_ref().map(|w| w.sample);
                        if item(ui, sample.is_some_and(|s| self.session.can_undo(s)), "Undo", "Ctrl+Z") {
                            ui.close_menu();
                            self.do_undo(sample.unwrap());
                        }
                        if item(ui, sample.is_some_and(|s| self.session.can_redo(s)), "Redo", "Ctrl+Y") {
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
                    ui.separator();
                    if check(ui, self.nav_expanded, "Module names beside the icons", "") {
                        ui.close_menu();
                        self.nav_expanded = !self.nav_expanded;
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
                    ui.menu_button("New gates apply to", |ui| {
                        let cur = self.session.draw_target.clone();
                        if ui.radio(cur == DrawTarget::ThisSample, "This sample only").clicked() {
                            ui.close_menu();
                            self.session.draw_target = DrawTarget::ThisSample;
                        }
                        let all = DrawTarget::Group(ALL_SAMPLES.to_string());
                        if ui.radio(cur == all, ALL_SAMPLES).clicked() {
                            ui.close_menu();
                            self.session.draw_target = all;
                        }
                        for g in self.session.groups.clone() {
                            let t = DrawTarget::Group(g.name.clone());
                            if ui.radio(cur == t, &g.name).clicked() {
                                ui.close_menu();
                                self.session.draw_target = t;
                            }
                        }
                    });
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

    /// The column of module icons; names appear beside them when `nav_expanded` (Ctrl+B / View).
    pub(super) fn module_bar(&mut self, ctx: &egui::Context) {
        let target = if self.nav_expanded { 196.0 } else { 46.0 };
        let wdt = ctx.animate_value_with_time(egui::Id::new("nav_width"), target, 0.12);
        egui::SidePanel::left("nav").exact_width(wdt).resizable(false).frame(egui::Frame::none().fill(theme::panel()).inner_margin(egui::Margin::symmetric(5.0, 6.0))).show(ctx, |ui| {
            let names = self.nav_expanded && wdt > 120.0;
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
                    ("Previous / next sample", "← / →"),
                    ("Undo / redo", "Ctrl+Z / Ctrl+Y"),
                    ("Delete the selected gate", "Del"),
                    ("Transpose axes", "Alt+T"),
                    ("Next / previous X parameter", "Alt+→ / Alt+←"),
                    ("Next / previous Y parameter", "Alt+↓ / Alt+↑"),
                    ("Zoom a graph", "mouse wheel"),
                    ("Open a population", "double-click it"),
                    ("Load FCS files", "Ctrl+O"),
                    ("Save workspace", "Ctrl+S"),
                    ("Left panel · right panel · bottom panel", "Ctrl+B · Ctrl+Alt+B · Ctrl+J"),
                    ("Focus on the results (every panel folded)", "F11 · Esc"),
                    ("This list", "F1"),
                ] {
                    ui.label(what);
                    ui.label(RichText::new(key).monospace());
                    ui.end_row();
                }
            });
        });
        self.shortcuts_open = open;
    }
}

fn module_button(ui: &mut egui::Ui, m: Module, selected: bool, names: bool) -> egui::Response {
    let h = 34.0;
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
