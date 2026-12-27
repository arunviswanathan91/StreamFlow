//! Docked panels every screen shares: a left, a right and a bottom dock that resize, fold to a labelled strip and
//! remember their state per module, plus focus mode (every dock and the module bar folded) and the toolbar row
//! under the menu bar. A screen calls `dock(...)` for each side it has, then draws its results in the centre.

use super::icons::{self, Icon};
use super::{theme, App, Module};
use eframe::egui::{self, Align, Align2, FontId, Layout, Pos2, Rect, RichText, Sense, Vec2};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Side {
    Left,
    Right,
    Bottom,
}

impl Side {
    pub fn key(self) -> &'static str {
        match self {
            Side::Left => "Ctrl+B",
            Side::Right => "Ctrl+Alt+B",
            Side::Bottom => "Ctrl+J",
        }
    }
}

/// Which docks a module has, and their titles.
pub fn sides(m: Module) -> [(Side, Option<&'static str>); 3] {
    let (l, r, b): (Option<&str>, Option<&str>, Option<&str>) = match m {
        Module::Workstation => (Some("Populations"), Some("Inspector"), Some("Statistics table")),
        Module::Compensation => (Some("Compensation"), Some("Applied matrix"), Some("Check this matrix")),
        Module::Qc => (Some("Files"), Some("Instrument"), None),
        Module::Assays => (Some("Inputs"), None, None),
        Module::DimReduction => (Some("Setup"), Some("Clusters"), None),
        Module::Clustering => (Some("Setup"), Some("Method"), None),
        Module::Spectral => (Some("Setup"), Some("Unmixing check"), None),
        Module::PanelDesigner => (Some("Setup"), None, None),
        Module::Export | Module::Plugins | Module::AnalysisLog => (None, None, None),
        _ => (Some("Setup"), None, None),
    };
    [(Side::Left, l), (Side::Right, r), (Side::Bottom, b)]
}

/// Open state of one module's docks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DockState {
    pub left: bool,
    pub right: bool,
    pub bottom: bool,
}

impl Default for DockState {
    fn default() -> Self {
        DockState { left: true, right: false, bottom: false }
    }
}

/// How a module's docks start: settings and side panels open, tables folded — except the compensation check,
/// which is part of the screen's job.
fn default_state(m: Module) -> DockState {
    // Compensation opens with its matrix check below and the applied matrix beside it, as in the demo
    DockState { bottom: m == Module::Compensation, right: m == Module::Compensation, ..DockState::default() }
}

impl App {
    fn dock_state(&self) -> DockState {
        self.docks.get(&self.module).copied().unwrap_or_else(|| default_state(self.module))
    }

    /// Whether `side` of the current module is open (focus mode folds every dock).
    pub fn dock_open(&self, side: Side) -> bool {
        if self.focus {
            return false;
        }
        match side {
            // the Workstation's populations panel keeps its own flag (other code opens it, e.g. to rename)
            Side::Left if self.module == Module::Workstation => self.ws.pops_open,
            Side::Right if self.module == Module::Workstation => self.ws.options_open,
            Side::Left => self.dock_state().left,
            Side::Right => self.dock_state().right,
            Side::Bottom => self.dock_state().bottom,
        }
    }

    pub fn has_dock(&self, side: Side) -> Option<&'static str> {
        let own = sides(self.module).iter().find(|(s, _)| *s == side).and_then(|(_, t)| *t);
        // every screen has a bottom dock: Activity and Jobs live there beside the screen's own bottom panel
        if side == Side::Bottom {
            return own.or(Some("Activity"));
        }
        own
    }

    /// Open or fold one dock of the current module (and leave focus mode).
    pub fn set_dock(&mut self, side: Side, open: bool) {
        self.focus = false;
        if side == Side::Left && self.module == Module::Workstation {
            self.ws.pops_open = open;
            return;
        }
        if side == Side::Right && self.module == Module::Workstation {
            self.ws.options_open = open;
            return;
        }
        let mut st = self.dock_state();
        match side {
            Side::Left => st.left = open,
            Side::Right => st.right = open,
            Side::Bottom => st.bottom = open,
        }
        self.docks.insert(self.module, st);
    }

    pub fn toggle_dock(&mut self, side: Side) {
        if self.has_dock(side).is_none() {
            return;
        }
        let open = self.dock_open(side);
        self.set_dock(side, !open);
        self.status = format!("{} {}.", self.has_dock(side).unwrap_or("Panel"), if open { "folded" } else { "shown" });
    }

    pub fn toggle_focus(&mut self) {
        self.focus = !self.focus;
        self.status = if self.focus { "Focus: every panel folded. F11 or Esc brings them back.".into() } else { "Panels restored.".into() };
    }

    /// Draw one dock of the current module inside `ui` (call before the centre). Folded, it is a narrow strip with
    /// its title that opens it again; in focus mode it is not drawn at all.
    pub(super) fn dock(&mut self, ui: &mut egui::Ui, side: Side, default_size: f32, f: impl FnOnce(&mut App, &mut egui::Ui)) {
        self.dock_inner(ui, side, default_size, f);
        // a screen without a bottom panel of its own gets the Activity one after its last side dock
        let last = if sides(self.module)[1].1.is_some() { Side::Right } else { Side::Left };
        if side == last {
            self.agent_bottom_dock(ui);
        }
    }

    fn dock_inner(&mut self, ui: &mut egui::Ui, side: Side, default_size: f32, f: impl FnOnce(&mut App, &mut egui::Ui)) {
        let Some(title) = self.has_dock(side) else { return };
        let id = egui::Id::new(("dock", self.module, side));
        let frame = egui::Frame::none().fill(theme::panel_2()).inner_margin(egui::Margin::ZERO);
        if self.focus {
            return;
        }
        if !self.dock_open(side) {
            let strip = |ui: &mut egui::Ui| -> bool { strip(ui, title, side) };
            let clicked = match side {
                Side::Left => egui::SidePanel::left(id.with("strip")).exact_width(24.0).resizable(false).frame(frame).show_inside(ui, strip).inner,
                Side::Right => egui::SidePanel::right(id.with("strip")).exact_width(24.0).resizable(false).frame(frame).show_inside(ui, strip).inner,
                Side::Bottom => egui::TopBottomPanel::bottom(id.with("strip")).exact_height(24.0).resizable(false).frame(frame).show_inside(ui, strip).inner,
            };
            if clicked {
                self.set_dock(side, true);
            }
            return;
        }
        let mut f = Some(f);
        let mut body = |app: &mut App, ui: &mut egui::Ui| {
            if side == Side::Bottom {
                // the bottom dock's header is a row of tabs: the screen's own panel, Activity, Jobs
                let mut own = |app: &mut App, ui: &mut egui::Ui| {
                    if let Some(f) = f.take() {
                        f(app, ui);
                    }
                };
                if app.bottom_tabs(ui, Some(&mut own)) {
                    app.set_dock(side, false);
                }
                return;
            }
            if side == Side::Right && app.module == Module::Workstation {
                // the Workstation's right dock: the Inspector and Gate review as tabs
                if app.right_tabs(ui) {
                    app.set_dock(side, false);
                }
                if app.ws.review_tab {
                    super::theme::keep_scroll(ui, egui::ScrollArea::vertical().id_salt(id.with("review")).auto_shrink([false, false]), |ui| app.gate_review(ui));
                    return;
                }
            } else if side == Side::Right && matches!(app.module, Module::DimReduction | Module::Clustering) {
                // Dim. Reduction: Clusters and Quality; Clustering: Method and Stability
                if app.disc_right_tabs(ui) {
                    app.set_dock(side, false);
                }
                if app.disc_second_tab() {
                    super::theme::keep_scroll(ui, egui::ScrollArea::vertical().id_salt(id.with("second")).auto_shrink([false, false]), |ui| app.disc_second_panel(ui));
                    return;
                }
            } else if dock_header(ui, title, side, |ui| if side == Side::Left && app.module == Module::Workstation { app.population_tools(ui) }) {
                app.set_dock(side, false);
            }
            // A dock scrolls when its content is larger than the dock, in BOTH directions. An egui panel otherwise
            // widens to its widest row (a long sample name) and snaps back there after every drag of its edge, so
            // the width the user drags to would never hold.
            if let Some(f) = f.take() {
                super::theme::keep_scroll(ui, egui::ScrollArea::both().id_salt(id.with("scroll")).auto_shrink([false, false]), |ui| f(app, ui));
            }
        };
        match side {
            Side::Left => {
                egui::SidePanel::left(id).resizable(true).default_width(default_size).width_range(200.0..=600.0).frame(frame).show_inside(ui, |ui| body(self, ui));
            }
            Side::Right => {
                egui::SidePanel::right(id).resizable(true).default_width(default_size).width_range(220.0..=600.0).frame(frame).show_inside(ui, |ui| body(self, ui));
            }
            Side::Bottom => {
                egui::TopBottomPanel::bottom(id).resizable(true).default_height(default_size).height_range(90.0..=700.0).frame(frame).show_inside(ui, |ui| body(self, ui));
            }
        }
    }

    /// The row under the menu bar: the module's own tools on the left, the panel buttons, focus and theme on
    /// the right.
    pub(super) fn toolbar(&mut self, ctx: &egui::Context) {
        if self.module == Module::Workstation && self.session.samples().is_empty() {
            // nothing to act on yet: the welcome screen has its own buttons
        }
        egui::TopBottomPanel::top("toolbar").exact_height(38.0).frame(egui::Frame::none().fill(theme::panel()).inner_margin(egui::Margin::symmetric(8.0, 4.0))).show(ctx, |ui| {
            ui.horizontal_centered(|ui| {
                let can_go = self.own.native && self.module != Module::Workstation;
                let right_w = if can_go { 7.0 } else { 6.0 } * 30.0 + 20.0;
                let left_w = (ui.available_width() - right_w).max(0.0);
                ui.allocate_ui_with_layout(Vec2::new(left_w, 30.0), Layout::left_to_right(Align::Center), |ui| {
                    let room = ui.max_rect();
                    ui.set_clip_rect(room);
                    // its own ids for each screen: the same menu in two windows must not open in both
                    ui.push_id(self.module.label(), |ui| ui.horizontal_centered(|ui| self.module_tools(ui)));
                    // how far the tools ran past their room (hidden under the panel buttons); 0 when they fit.
                    // The ui's own max_rect grows with what is drawn, so compare with the room it was given.
                    self.toolbar_overflow = (ui.min_rect().right() - room.right()).max(0.0);
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let dark = theme::is_dark();
                    if icons::button(ui, if dark { Icon::Sun } else { Icon::Moon }, 28.0, false, if dark { "Switch to the light theme" } else { "Switch to the dark theme" }).clicked() {
                        self.set_theme(if dark { theme::Choice::Light } else { theme::Choice::Dark });
                    }
                    ui.add_space(6.0);
                    if icons::button(ui, Icon::Focus, 28.0, self.focus, "Focus on the results: fold every panel (F11)").clicked() {
                        self.toggle_focus();
                    }
                    if can_go {
                        let (m, out) = (self.module, self.own.here != eframe::egui::ViewportId::ROOT);
                        if icons::button(ui, if out { Icon::Restore } else { Icon::Detach }, 28.0, false, if out { "Put this screen back into the main window" } else { "Open this screen in a window of its own" }).clicked() {
                            if out {
                                self.screen_in(m);
                            } else {
                                self.screen_out(m);
                            }
                        }
                    }
                    for (side, icon) in [(Side::Right, Icon::DockRight), (Side::Bottom, Icon::DockBottom), (Side::Left, Icon::DockLeft)] {
                        let has = self.has_dock(side);
                        let tip = match has {
                            Some(t) => format!("{t} ({})", side.key()),
                            None => "This screen has no panel there".into(),
                        };
                        let r = ui.add_enabled_ui(has.is_some(), |ui| icons::button(ui, icon, 28.0, has.is_some() && self.dock_open(side), &tip)).inner;
                        if r.clicked() {
                            self.toggle_dock(side);
                        }
                    }
                });
            });
        });
    }

    /// The current module's own tools (left part of the toolbar). Filled in screen by screen.
    fn module_tools(&mut self, ui: &mut egui::Ui) {
        if self.module == Module::Workstation {
            return self.ws_tools(ui);
        }
        // the screen's name opens everything it can do, each with every setting
        let here: Vec<super::sheet::Work> = super::sheet_full::FULL.iter().enumerate().filter(|(_, f)| f.on.contains(&self.module)).map(|(i, _)| super::sheet::Work::Full(i)).collect();
        if here.is_empty() {
            ui.label(RichText::new(self.module.label()).strong());
        } else {
            ui.menu_button(RichText::new(self.module.label()).strong(), |ui| {
                for w in here {
                    self.full_item(ui, w);
                }
            })
            .response
            .on_hover_text("Everything this screen can do, with every setting");
        }
        ui.separator();
        // the screen's main action, the same call as its button in the Setup panel (reachable with Setup folded)
        let busy = self.disc.is_busy() || self.is_busy();
        let primary = |ui: &mut egui::Ui, label: &str| ui.add_enabled(!busy, egui::Button::new(RichText::new(label).strong()).fill(theme::accent_dim())).clicked();
        match self.module {
            Module::Compensation => {
                if primary(ui, "Compensation wizard…") {
                    self.open_comp_wizard();
                }
            }
            Module::Statistics => {
                if primary(ui, "Compute") {
                    self.compute_statistics();
                }
            }
            Module::Qc => {
                if primary(ui, "Run QC") {
                    self.run_busy("Scoring every file…", |app| app.run_qc_screen());
                }
                self.qc_rule_button(ui);
                ui.separator();
                self.qc_view_tabs(ui);
            }
            Module::DimReduction => {
                if primary(ui, "Run embedding") {
                    self.disc_run_embedding();
                }
            }
            Module::Clustering => {
                if primary(ui, "Pool + cluster") {
                    self.disc_run_clustering();
                }
            }
            Module::Spectral => {
                if primary(ui, "Build signatures") {
                    self.run_busy("Building signatures…", |app| {
                        if let Err(e) = app.spectral_build() {
                            app.status = format!("Cannot build signatures: {e}");
                        }
                    });
                }
            }
            Module::CellCycle => {
                if primary(ui, "Run") {
                    self.run_cell_cycle();
                }
            }
            Module::Proliferation => {
                if primary(ui, "Run") {
                    self.run_proliferation();
                }
            }
            Module::Apoptosis => {
                if primary(ui, "Run") {
                    self.run_apoptosis();
                }
            }
            Module::StatsComparison => {
                if primary(ui, "Compare") {
                    self.run_comparison();
                }
            }
            Module::Kinetic => {
                if primary(ui, "Plot kinetics") {
                    self.run_kinetics();
                }
            }
            Module::Assays => self.assays_tools(ui, busy),
            Module::PanelDesigner => self.pb_tools(ui, busy),
            Module::Classifier => {
                if primary(ui, "Run classifier") {
                    self.run_classifier();
                }
            }
            Module::CrossSample => {
                if primary(ui, "Compute") {
                    self.run_cross_sample();
                }
            }
            Module::Longitudinal => {
                if primary(ui, "Plot") {
                    self.run_longitudinal();
                }
            }
            Module::Layout => {
                if primary(ui, "Build layout") {
                    self.status = match self.build_layout() {
                        Ok(n) => format!("Layout built: {n} page(s)."),
                        Err(e) => e,
                    };
                }
            }
            _ => {}
        }
    }

    /// Ctrl+B / Ctrl+Alt+B / Ctrl+J / F11 / Esc.
    pub(super) fn dock_shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.wants_keyboard_input() {
            return;
        }
        let (right, left, bottom, f11, esc) = ctx.input_mut(|i| {
            let r = i.consume_key(egui::Modifiers::COMMAND | egui::Modifiers::ALT, egui::Key::B);
            let l = i.consume_key(egui::Modifiers::COMMAND, egui::Key::B);
            let b = i.consume_key(egui::Modifiers::COMMAND, egui::Key::J);
            (r, l, b, i.key_pressed(egui::Key::F11), i.key_pressed(egui::Key::Escape))
        });
        if left {
            self.toggle_dock(Side::Left);
        }
        if right {
            self.toggle_dock(Side::Right);
        }
        if bottom {
            self.toggle_dock(Side::Bottom);
        }
        if esc && self.ws.maxed.is_some() && self.module == Module::Workstation {
            self.ws.maxed = None;
        } else if f11 || (esc && self.focus) {
            self.toggle_focus();
        }
    }
}

/// Title row of an open dock with its fold button; true when folded.
fn dock_header(ui: &mut egui::Ui, title: &str, side: Side, tools: impl FnOnce(&mut egui::Ui)) -> bool {
    let mut fold = false;
    let gap = std::mem::take(&mut ui.spacing_mut().item_spacing.y);
    egui::Frame::none().inner_margin(egui::Margin { left: 10.0, right: 4.0, top: 4.0, bottom: 4.0 }).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new(title).strong().size(12.5));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let icon = match side {
                    Side::Left => Icon::ChevronLeft,
                    Side::Right => Icon::ChevronRight,
                    Side::Bottom => Icon::ChevronDown,
                };
                fold = icons::button(ui, icon, 22.0, false, &format!("Fold this panel ({})", side.key())).clicked();
                tools(ui);
            });
        });
    });
    theme::rule(ui);
    ui.spacing_mut().item_spacing.y = gap;
    fold
}

/// A folded dock: the title written along the strip; clicking anywhere on it opens the dock.
fn strip(ui: &mut egui::Ui, title: &str, side: Side) -> bool {
    let rect = ui.max_rect();
    let resp = ui.interact(rect, ui.id().with("strip"), Sense::click()).on_hover_text(format!("Show {title} ({})", side.key()));
    let p = ui.painter();
    if resp.hovered() {
        p.rect_filled(rect, 0.0, theme::hover());
    }
    let color = if resp.hovered() { theme::text() } else { theme::muted() };
    let galley = p.layout_no_wrap(title.to_string(), FontId::proportional(12.0), color);
    match side {
        Side::Bottom => {
            let ic = Rect::from_center_size(Pos2::new(rect.left() + 16.0, rect.center().y), Vec2::splat(14.0));
            icons::paint(p, ic, Icon::ChevronRight, color);
            p.text(Pos2::new(rect.left() + 30.0, rect.center().y), Align2::LEFT_CENTER, title, FontId::proportional(12.0), color);
        }
        _ => {
            // read upwards, starting 12 points below the top
            let size = galley.size();
            let pos = Pos2::new(rect.center().x - size.y / 2.0, rect.top() + 12.0 + size.x);
            p.add(egui::epaint::TextShape::new(pos, galley, color).with_angle(-std::f32::consts::FRAC_PI_2));
        }
    }
    resp.clicked()
}
