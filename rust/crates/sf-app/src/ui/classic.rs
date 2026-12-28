//! The Classic look: the arrangement people know from other flow cytometry programs, as a choice under View > Look.
//! Tabs over a ribbon, a table of groups, one ruled table of samples with their populations and statistics, and graph
//! windows (`classic_graph`). Only the arrangement differs: every button calls what the StreamFLOW look calls, on the
//! same session. Names, icons and drawings are StreamFLOW's own.

use super::classic_graph::Win;
use super::docks::Side;
use super::icons::{self, Icon};
use super::sheet::Work;
use super::workstation::Tab;
use super::{theme, workspace_file, App, Module};
use crate::session::ALL_SAMPLES;
use crate::stats_table::{GateStat, Metric};
use eframe::egui::{self, Align, Align2, Color32, FontId, Pos2, Rect, RichText, Rounding, Sense, Stroke, Vec2};
use sf_gating::{GateKind, GateTree, NodeId};
use std::collections::HashMap;

/// Height of a row of the tables.
pub(super) const ROW: f32 = 20.0;
const HEAD: f32 = 21.0;
const BADGES: f32 = 42.0;
const STAT_W: f32 = 74.0;
const CELLS_W: f32 = 76.0;
const AMONG_W: f32 = 100.0;
/// Narrower than this, the table keeps the names readable and leaves the strip out.
const AMONG_FROM: f32 = 490.0;

pub struct State {
    tab: usize,
    /// The bands under the tabs are shown.
    pub ribbon: bool,
    shown: Option<Module>,
    /// The last press was in the samples table: its rows answer the arrows, Enter, F2 and Del.
    pub keys: bool,
    /// The statistic selected under the selected population.
    pub stat: Option<usize>,
    /// The row a walk by keyboard reached: brought into view.
    pub(super) reveal: bool,
    pub wins: HashMap<u64, Win>,
    pub(super) front: Option<u64>,
    /// Where the graph windows live, as last drawn.
    pub canvas: Rect,
    /// Every sample at a glance, in the windows' place.
    pub glance: bool,
    /// A row being dragged, and what it is over.
    pub(super) drag: Option<(usize, NodeId)>,
    pub(super) over: Option<Over>,
    /// Where each row and group was drawn last (for tests).
    pub rows: Vec<(Line, Rect)>,
    pub group_rects: Vec<(String, Rect)>,
    pub buttons: Vec<(&'static str, Rect)>,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum Over {
    Group(String),
    Row(usize, NodeId),
}

/// One row of the samples table: a sample (its root), a population, or a statistic of either.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Line {
    pub sample: usize,
    pub node: NodeId,
    pub depth: usize,
    pub stat: Option<usize>,
}

impl Default for State {
    fn default() -> Self {
        State { tab: 0, ribbon: true, shown: None, keys: false, stat: None, reveal: false, wins: HashMap::new(), front: None, canvas: Rect::NOTHING, glance: false, drag: None, over: None, rows: Vec::new(), group_rects: Vec::new(), buttons: Vec::new() }
    }
}

impl State {
    /// Another workspace: nothing of the old one's windows and rows stays.
    pub(super) fn forget(&mut self) {
        (self.wins, self.front, self.stat, self.drag, self.over) = (HashMap::new(), None, None, None, None);
        (self.keys, self.glance) = (false, false);
    }
}

/// What a button of the ribbon does.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Do {
    Open(Module),
    Add,
    AddFolder,
    OpenWorkspace,
    Save,
    Groups,
    Keywords,
    Markers,
    Scales,
    Glance,
    /// A menu of these screens.
    Screens(&'static [Module]),
    /// A menu of everything the program can compute, by screen.
    Every,
    Compensate,
    Boolean,
    Side(Side),
    Tile,
    Cascade,
    CloseAll,
    /// Graphs and screens in windows of their own, or all in the main one.
    Own,
    Theme(theme::Choice),
    Look,
    Keys,
    Agent,
}

struct Item(Icon, &'static str, Do, bool, &'static str);
type Band = (&'static str, &'static [Item]);

const fn big(i: Icon, t: &'static str, d: Do, tip: &'static str) -> Item {
    Item(i, t, d, true, tip)
}
const fn small(i: Icon, t: &'static str, d: Do, tip: &'static str) -> Item {
    Item(i, t, d, false, tip)
}

const TABS: [(&str, &[Band]); 4] = [
    ("Workspace", &[
        ("Navigate", &[
            small(Icon::Plus, "Add samples…", Do::Add, "Load FCS files (Ctrl+O)"),
            small(Icon::Open, "Open workspace…", Do::OpenWorkspace, "Open a saved workspace"),
            small(Icon::Save, "Save", Do::Save, "Save the workspace (Ctrl+S)"),
            small(Icon::Workspace, "Samples", Do::Open(Module::Workstation), "The samples, their populations and the graph windows"),
            small(Icon::Statistics, "Table", Do::Open(Module::Statistics), "Statistics of any population in every sample"),
            small(Icon::Page, "Layout", Do::Open(Module::Layout), "Pages of graphs and tables, for print and slides"),
        ]),
        ("Experiment", &[
            big(Icon::Keywords, "Keywords", Do::Keywords, "What the cytometer wrote into the selected sample's file"),
            small(Icon::Groups, "Groups…", Do::Groups, "Make and edit groups of samples"),
            small(Icon::Markers, "Channel markers…", Do::Markers, "Name the marker on each channel"),
            small(Icon::Axes, "Scaling rules…", Do::Scales, "The scales channels open on"),
            small(Icon::Qc, "Quality", Do::Open(Module::Qc), "Check each file and clean its events"),
            small(Icon::LayoutN9, "At a glance", Do::Glance, "One small plot of every sample"),
            small(Icon::Compare, "Boolean…", Do::Boolean, "A population from others: AND, OR, NOT, every combination"),
        ]),
        ("Spillover", &[
            big(Icon::Compensation, "Compensation", Do::Open(Module::Compensation), "Compute, check and apply a compensation matrix"),
            big(Icon::Spectral, "Unmixing", Do::Open(Module::Spectral), "Spectral unmixing"),
        ]),
        ("Models", &[big(Icon::Proliferation, "Biology", Do::Screens(&[Module::CellCycle, Module::Proliferation, Module::Apoptosis, Module::Kinetic]), "Cell cycle, proliferation, apoptosis, kinetics")]),
    ]),
    ("Tools", &[
        ("Find populations", &[
            big(Icon::DimReduction, "Maps", Do::Open(Module::DimReduction), "t-SNE, UMAP and others"),
            big(Icon::Clustering, "Clustering", Do::Open(Module::Clustering), "FlowSOM and others"),
            big(Icon::Classifier, "Classifier", Do::Open(Module::Classifier), "Learn gates from some samples, use them on others"),
        ]),
        ("Compare", &[
            small(Icon::StatsComparison, "Compare groups", Do::Open(Module::StatsComparison), "Test a population between groups"),
            small(Icon::CrossSample, "Across samples", Do::Open(Module::CrossSample), "Every population in every sample"),
            small(Icon::Longitudinal, "Over time", Do::Open(Module::Longitudinal), "The same subjects at several visits"),
        ]),
        ("Look closer", &[big(Icon::N3dScatter, "3D", Do::Open(Module::Scatter3d), "Three channels at once")]),
        ("Plan", &[big(Icon::Panel, "Panel", Do::Open(Module::PanelDesigner), "Design a panel"), big(Icon::Assays, "Assays", Do::Open(Module::Assays), "Counts, titrations, dose response")]),
        ("Everything", &[big(Icon::Menu, "All tools", Do::Every, "Every computation with every setting"), big(Icon::Plugin, "Plugins", Do::Open(Module::Plugins), "Plugins")]),
    ]),
    ("Reports", &[
        ("Results", &[
            big(Icon::Statistics, "Table", Do::Open(Module::Statistics), "Statistics of any population in every sample"),
            big(Icon::Page, "Layout", Do::Open(Module::Layout), "Pages of graphs and tables, for print and slides"),
            big(Icon::Export, "Export", Do::Open(Module::Export), "Populations as FCS files, gates, workspaces"),
        ]),
        ("Record", &[big(Icon::Log, "Analysis log", Do::Open(Module::AnalysisLog), "Every step, and the methods text"), big(Icon::Job, "Agent", Do::Agent, "What a connected AI agent did (F2 connects one)")]),
    ]),
    ("Configure", &[
        ("Look", &[
            big(Icon::Workstation, "StreamFLOW look", Do::Look, "Back to StreamFLOW's own arrangement"),
            small(Icon::Sun, "Light", Do::Theme(theme::Choice::Light), "Light theme"),
            small(Icon::Moon, "Dark", Do::Theme(theme::Choice::Dark), "Dark theme"),
            small(Icon::Refresh, "As the system", Do::Theme(theme::Choice::System), "Light or dark as the system is"),
        ]),
        ("Panels", &[
            small(Icon::DockLeft, "Samples table", Do::Side(Side::Left), "Show or fold the groups and samples (Ctrl+B)"),
            small(Icon::DockRight, "Inspector", Do::Side(Side::Right), "Everything about the active graph, and gate review (Ctrl+Alt+B)"),
            small(Icon::DockBottom, "Numbers", Do::Side(Side::Bottom), "Every population in every sample, activity and jobs (Ctrl+J)"),
        ]),
        ("Graph windows", &[
            small(Icon::LayoutN4, "Side by side", Do::Tile, "Arrange the graph windows in rows, none over another where there is room"),
            small(Icon::LayoutTabs, "Cascade", Do::Cascade, "Stack the graph windows with every title in view"),
            small(Icon::Close, "Close all", Do::CloseAll, "Close every graph window"),
            small(Icon::Detach, "Own windows", Do::Own, "Graphs and screens in windows of their own, to lay anywhere and on another monitor, or all inside this one"),
        ]),
        ("Files", &[small(Icon::Open, "Add a folder…", Do::AddFolder, "Load every FCS file of a folder"), small(Icon::Compensation, "Compensation wizard…", Do::Compensate, "From single-stain controls to an applied matrix")]),
        ("Help", &[big(Icon::Help, "Shortcuts", Do::Keys, "Keyboard shortcuts (F1)")]),
    ]),
];

/// A rectangle shaded from top to bottom.
pub(super) fn shaded(p: &egui::Painter, r: Rect, top: Color32, low: Color32) {
    let mut m = egui::Mesh::default();
    m.colored_vertex(r.left_top(), top);
    m.colored_vertex(r.right_top(), top);
    m.colored_vertex(r.right_bottom(), low);
    m.colored_vertex(r.left_bottom(), low);
    m.add_triangle(0, 1, 2);
    m.add_triangle(0, 2, 3);
    p.add(egui::Shape::mesh(m));
}

fn labelled(r: &egui::Response, on: bool, text: &str) {
    r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, on, text));
}

/// A colour from the data as ink on the tables: pulled towards the text until it reads (4.5 : 1).
fn readable(c: [u8; 3]) -> Color32 {
    let lum = |c: Color32| {
        let f = |v: u8| {
            let v = v as f32 / 255.0;
            if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * f(c.r()) + 0.7152 * f(c.g()) + 0.0722 * f(c.b())
    };
    let ground = lum(theme::row_sel());
    let mut ink = Color32::from_rgb(c[0], c[1], c[2]);
    for _ in 0..12 {
        let (a, b) = (lum(ink).max(ground), lum(ink).min(ground));
        if (a + 0.05) / (b + 0.05) >= 4.5 {
            break;
        }
        let t = theme::text();
        let mix = |a: u8, b: u8| ((a as u32 * 4 + b as u32) / 5) as u8;
        ink = Color32::from_rgb(mix(ink.r(), t.r()), mix(ink.g(), t.g()), mix(ink.b(), t.b()));
    }
    ink
}

impl App {
    pub(super) fn is_classic(&self) -> bool {
        self.look == theme::Look::Classic
    }

    /// F2 renames when a population's row has the keys.
    pub(super) fn table_takes_f2(&self) -> bool {
        self.is_classic() && self.module == Module::Workstation && self.ws.classic.keys && self.ws.classic.stat.is_none() && self.session.selected.is_some_and(|s| s.1 != GateTree::ROOT)
    }

    // ---- the ribbon ------------------------------------------------------------------------------------------

    /// The tabs and the bands of buttons under them. A double click on a tab folds the bands.
    pub(super) fn ribbon(&mut self, ctx: &egui::Context) {
        // the tab follows the screen, however it was opened
        if self.ws.classic.shown != Some(self.module) {
            self.ws.classic.shown = Some(self.module);
            let m = self.module;
            let has = |t: usize| TABS[t].1.iter().flat_map(|b| b.1).any(|i| matches!(i.2, Do::Open(x) if x == m) || matches!(i.2, Do::Screens(l) if l.contains(&m)));
            if !has(self.ws.classic.tab) {
                if let Some(t) = (0..TABS.len()).find(|&t| has(t)) {
                    self.ws.classic.tab = t;
                }
            }
        }
        if self.focus {
            return;
        }
        self.ws.classic.buttons.clear();
        let mut act = None;
        egui::TopBottomPanel::top("classic_tabs").exact_height(27.0).show_separator_line(false).frame(egui::Frame::none().fill(theme::panel())).show(ctx, |ui| {
            let r = ui.max_rect();
            ui.painter().line_segment([r.left_bottom(), r.right_bottom()], Stroke::new(1.0_f32, theme::line()));
            ui.allocate_new_ui(egui::UiBuilder::new().max_rect(r.shrink2(Vec2::new(8.0, 0.0))).layout(egui::Layout::left_to_right(Align::Center)), |ui| {
                ui.spacing_mut().item_spacing.x = 1.0;
                let (back, on) = (self.undo_sample(false), self.undo_sample(true));
                let can = back.is_some_and(|s| self.session.can_undo(s)) || self.ws.explore.held_undo();
                let tip = format!("{} (Ctrl+Z)\nHold to see how it was.", back.map_or("Undo".into(), |s| self.undo_label(s, false)));
                let r = ui.add_enabled_ui(can, |ui| icons::button(ui, Icon::Undo, 24.0, false, &tip)).inner;
                if let Some(s) = back.or(Some(0)).filter(|_| can) {
                    if self.undo_pressed(&r, s) {
                        self.do_undo(s);
                    }
                }
                let can = on.is_some_and(|s| self.session.can_redo(s));
                let tip = format!("{} (Ctrl+Y)", on.map_or("Redo".into(), |s| self.undo_label(s, true)));
                if ui.add_enabled_ui(can, |ui| icons::button(ui, Icon::Redo, 24.0, false, &tip)).inner.clicked() {
                    self.do_redo(on.unwrap());
                }
                ui.add_space(12.0);
                for (t, (name, _)) in TABS.iter().enumerate() {
                    let is = self.ws.classic.tab == t;
                    let font = if is { theme::bold(ctx, 12.5) } else { FontId::proportional(12.5) };
                    let g = ui.painter().layout_no_wrap(name.to_string(), font, theme::text());
                    let (rect, resp) = ui.allocate_exact_size(Vec2::new(g.size().x + 30.0, 27.0), Sense::click());
                    labelled(&resp, true, name);
                    let box_ = Rect::from_min_max(rect.left_top() + Vec2::new(0.0, 3.0), rect.right_bottom());
                    if is {
                        ui.painter().rect_filled(box_, Rounding { nw: 3.0, ne: 3.0, sw: 0.0, se: 0.0 }, theme::panel_2());
                        let s = Stroke::new(1.0_f32, theme::line());
                        ui.painter().add(egui::Shape::line(vec![box_.left_bottom(), box_.left_top(), box_.right_top(), box_.right_bottom()], s));
                    } else if resp.hovered() {
                        ui.painter().rect_filled(box_, 3.0, theme::hover());
                    }
                    ui.painter().galley(box_.center() - g.size() / 2.0, g, theme::text());
                    self.ws.classic.buttons.push((name, rect));
                    if resp.double_clicked() {
                        self.ws.classic.ribbon = !self.ws.classic.ribbon;
                    } else if resp.clicked() {
                        // another tab shows its bands even when they were folded
                        self.ws.classic.ribbon |= !is;
                        self.ws.classic.tab = t;
                    }
                }
            });
        });
        if !self.ws.classic.ribbon {
            return;
        }
        egui::TopBottomPanel::top("classic_bands").exact_height(88.0).show_separator_line(false).frame(egui::Frame::none()).show(ctx, |ui| {
            let r = ui.max_rect();
            shaded(ui.painter(), r, theme::panel_2(), theme::ribbon_low());
            ui.painter().line_segment([r.left_bottom(), r.right_bottom()], Stroke::new(1.0_f32, theme::line()));
            egui::ScrollArea::horizontal().id_salt("classic_bands").scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden).show(ui, |ui| {
                ui.allocate_ui_with_layout(Vec2::new(ui.available_width(), 87.0), egui::Layout::left_to_right(Align::Min), |ui| {
                    ui.spacing_mut().item_spacing = Vec2::ZERO;
                    for (title, items) in TABS[self.ws.classic.tab].1 {
                        if let Some(d) = self.band(ui, title, items) {
                            act = Some(d);
                        }
                    }
                });
            });
        });
        if let Some(d) = act {
            self.ribbon_act(ctx, d);
        }
    }

    fn band(&mut self, ui: &mut egui::Ui, title: &str, items: &'static [Item]) -> Option<Do> {
        let mut act = None;
        let wide = |ui: &egui::Ui, t: &str| ui.painter().layout_no_wrap(t.to_string(), FontId::proportional(12.0), theme::text()).size().x;
        // the size of every button first: large ones, then the small ones three to a column
        let mut x = 5.0;
        let mut at: Vec<Rect> = Vec::new();
        for it in items.iter().filter(|i| i.3) {
            let w = (wide(ui, it.1) + 18.0).max(64.0);
            at.push(Rect::from_min_size(Pos2::new(x, 3.0), Vec2::new(w, 64.0)));
            x += w;
        }
        let less: Vec<&Item> = items.iter().filter(|i| !i.3).collect();
        for col in less.chunks(3) {
            let w = col.iter().map(|i| wide(ui, i.1)).fold(0.0, f32::max) + 38.0;
            at.extend((0..col.len()).map(|k| Rect::from_min_size(Pos2::new(x, 3.0 + 21.5 * k as f32), Vec2::new(w, 21.0))));
            x += w + 3.0;
        }
        let title_w = ui.painter().layout_no_wrap(title.to_string(), FontId::proportional(11.0), theme::muted()).size().x;
        let (rect, _) = ui.allocate_exact_size(Vec2::new((x + 4.0).max(title_w + 16.0), 87.0), Sense::hover());
        ui.painter().line_segment([rect.right_top(), rect.right_bottom()], Stroke::new(1.0_f32, theme::line()));
        ui.painter().text(Pos2::new(rect.center().x, rect.bottom() - 9.0), Align2::CENTER_CENTER, title, FontId::proportional(11.0), theme::muted());
        for (it, r) in items.iter().filter(|i| i.3).chain(less.iter().copied()).zip(at) {
            let r = r.translate(rect.left_top().to_vec2());
            let enabled = self.ribbon_can(it.2);
            let resp = ui.interact(r, ui.id().with((title, it.1)), if enabled { Sense::click() } else { Sense::hover() });
            labelled(&resp, enabled, it.1);
            let on = self.ribbon_on(it.2);
            if on || (enabled && resp.hovered()) {
                ui.painter().rect(r, 2.0, if on { theme::row_sel() } else { theme::hover() }, Stroke::new(1.0_f32, if on { theme::faint() } else { theme::line() }));
            }
            let (ink, icon) = if enabled { (theme::text(), theme::accent()) } else { (theme::faint(), theme::faint()) };
            if it.3 {
                icons::paint(ui.painter(), Rect::from_center_size(Pos2::new(r.center().x, r.top() + 23.0), Vec2::splat(27.0)), it.0, icon);
                ui.painter().text(Pos2::new(r.center().x, r.top() + 47.0), Align2::CENTER_CENTER, it.1, FontId::proportional(12.0), ink);
                if matches!(it.2, Do::Screens(_) | Do::Every) {
                    icons::paint(ui.painter(), Rect::from_center_size(Pos2::new(r.center().x, r.top() + 58.0), Vec2::splat(9.0)), Icon::ChevronDown, ink);
                }
            } else {
                icons::paint(ui.painter(), Rect::from_center_size(Pos2::new(r.left() + 14.0, r.center().y), Vec2::splat(16.0)), it.0, icon);
                ui.painter().text(Pos2::new(r.left() + 28.0, r.center().y), Align2::LEFT_CENTER, it.1, FontId::proportional(12.0), ink);
            }
            self.ws.classic.buttons.push((it.1, r));
            let resp = resp.on_hover_text(if enabled { it.4 } else { "Add samples first" });
            match it.2 {
                Do::Screens(list) => {
                    self.ribbon_menu(ui, &resp, |app, ui| {
                        for &m in list {
                            if ui.radio(app.module == m, m.label()).clicked() {
                                app.set_module(m);
                            }
                        }
                    });
                }
                Do::Every => {
                    self.ribbon_menu(ui, &resp, |app, ui| {
                        egui::ScrollArea::vertical().max_height(520.0).show(ui, |ui| app.every_tool(ui));
                    });
                }
                d if resp.clicked() => act = Some(d),
                _ => {}
            }
        }
        act
    }

    fn ribbon_menu(&mut self, ui: &mut egui::Ui, resp: &egui::Response, add: impl FnOnce(&mut App, &mut egui::Ui)) {
        let id = resp.id.with("menu");
        if resp.clicked() {
            ui.memory_mut(|m| m.toggle_popup(id));
        }
        egui::popup_below_widget(ui, id, resp, egui::PopupCloseBehavior::CloseOnClick, |ui| {
            ui.set_min_width(230.0);
            add(self, ui);
        });
    }

    /// Everything the program computes, under the screen it belongs to.
    fn every_tool(&mut self, ui: &mut egui::Ui) {
        for m in Module::GROUPS.iter().flat_map(|g| g.1.iter().copied()) {
            let here: Vec<Work> = super::sheet_full::FULL.iter().enumerate().filter(|(_, f)| f.on.first() == Some(&m)).map(|(i, _)| Work::Full(i)).collect();
            if !here.is_empty() {
                ui.add_space(3.0);
                ui.label(RichText::new(m.label()).size(11.0).color(theme::muted()));
                here.into_iter().for_each(|w| self.full_item(ui, w));
            }
        }
    }

    fn ribbon_can(&self, d: Do) -> bool {
        let any = !self.session.samples().is_empty();
        match d {
            Do::Keywords | Do::Glance | Do::Boolean | Do::Groups => any,
            Do::Tile | Do::Cascade | Do::CloseAll => !self.session.windows.is_empty() && self.ws.shared.across.is_none(),
            Do::Side(s) => self.has_dock(s).is_some(),
            Do::Own => self.own.native,
            _ => true,
        }
    }

    fn ribbon_on(&self, d: Do) -> bool {
        match d {
            Do::Own => self.own_on(),
            Do::Open(m) if m != Module::Workstation && self.own.screens.contains(&m) => true,
            Do::Open(m) => self.module == m && !(m == Module::Workstation && self.classic_glance()),
            Do::Screens(l) => l.contains(&self.module),
            Do::Theme(c) => self.theme_choice == c,
            Do::Side(s) => self.has_dock(s).is_some() && self.dock_open(s),
            Do::Glance => self.module == Module::Workstation && self.classic_glance(),
            _ => false,
        }
    }

    pub(super) fn classic_glance(&self) -> bool {
        self.ws.classic.glance && self.ws.tab == Tab::Overview
    }

    fn ribbon_act(&mut self, ctx: &egui::Context, d: Do) {
        match d {
            Do::Open(m) => {
                self.set_module(m);
                if m == Module::Workstation {
                    self.leave_glance();
                }
            }
            Do::Add => self.open_fcs(),
            Do::AddFolder => self.open_folder(false),
            Do::OpenWorkspace => self.request(workspace_file::Pending::Open, ctx),
            Do::Save => {
                self.save_workspace();
            }
            Do::Groups => {
                let name = self.ws.cur_group.clone().unwrap_or_else(|| ALL_SAMPLES.to_string());
                self.open_group_manager(&name);
            }
            Do::Keywords => self.dlg.keywords = Some(self.table_sample()),
            Do::Markers => {
                self.set_module(Module::Workstation);
                self.ws.markers_open = true;
            }
            Do::Scales => self.open_sheet_here(Work::Scales),
            Do::Glance => {
                self.set_module(Module::Workstation);
                if self.classic_glance() {
                    self.leave_glance();
                } else {
                    self.leave_across();
                    (self.ws.classic.glance, self.ws.tab) = (true, Tab::Overview);
                }
            }
            Do::Compensate => {
                self.set_module(Module::Compensation);
                self.open_comp_wizard();
            }
            Do::Boolean => self.bool_dlg.open = true,
            Do::Side(s) => self.toggle_dock(s),
            Do::Tile => {
                self.set_module(Module::Workstation);
                self.arrange_windows(true);
            }
            Do::Cascade => {
                self.set_module(Module::Workstation);
                self.arrange_windows(false);
            }
            Do::CloseAll => self.close_graphs(None),
            Do::Own => self.set_own(!self.own_chosen()),
            Do::Theme(c) => self.set_theme(c),
            Do::Look => self.set_look(theme::Look::StreamFlow),
            Do::Keys => self.shortcuts_open = true,
            Do::Agent => self.open_activity(None),
            Do::Screens(_) | Do::Every => {}
        }
    }

    fn leave_glance(&mut self) {
        self.ws.classic.glance = false;
        if self.ws.tab == Tab::Overview {
            if let Some(w) = self.ws.classic.front.filter(|id| self.session.window(*id).is_some()).or(self.session.windows.last().map(|w| w.id)) {
                self.ws.tab = Tab::Graph(w);
            }
        }
    }

    /// The sample whose row is selected.
    fn table_sample(&self) -> usize {
        self.session.selected.map_or(self.ws.tree_sample, |s| s.0).min(self.session.samples().len().saturating_sub(1))
    }

    // ---- the screen ------------------------------------------------------------------------------------------

    pub(super) fn classic_workstation(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        self.ws.maxed = None;
        if self.dock_open(Side::Left) {
            let wide = ui.available_width();
            let frame = egui::Frame::none().fill(theme::panel_2());
            // with every graph in a window of its own, the table gets the room they had
            let out = !self.session.windows.is_empty() && !self.classic_glance() && self.session.windows.iter().all(|w| self.graph_is_out(w.id));
            let (id, width, rest) = if out { ("classic_book_alone", (wide * 0.66).max(400.0), 200.0) } else { ("classic_book", (wide * 0.38).clamp(400.0, 560.0), 340.0) };
            egui::SidePanel::left(id).resizable(true).default_width(width).width_range(300.0..=(wide - rest).max(320.0)).frame(frame).show_inside(ui, |ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                egui::TopBottomPanel::top("classic_groups").resizable(true).default_height(106.0).height_range(46.0..=(ui.available_height() - 140.0).max(60.0)).frame(frame).show_inside(ui, |ui| self.groups_table(ui));
                self.samples_table(ui, ctx);
            });
        } else {
            self.ws.classic.keys = false;
        }
        self.drop_row(ctx);
        self.linked_light(ctx);
        // the other panels take no room until they are asked for (Configure ▸ Panels, View)
        if self.dock_open(Side::Right) {
            self.dock(ui, Side::Right, 300.0, |app, ui| app.inspector(ui));
        }
        if self.dock_open(Side::Bottom) {
            self.dock(ui, Side::Bottom, 200.0, |app, ui| app.stats_dock(ui));
        }
        egui::CentralPanel::default().frame(egui::Frame::none().fill(theme::bg())).show_inside(ui, |ui| self.graph_windows(ui, ctx));
        if self.trying_in_main() {
            self.trying_list(ctx);
        }
    }

    fn head_cell(ui: &egui::Ui, r: Rect, text: &str) {
        let p = ui.painter();
        p.rect_filled(r, 0.0, theme::panel_2());
        let s = Stroke::new(1.0_f32, theme::line());
        p.line_segment([r.right_top(), r.right_bottom()], s);
        p.line_segment([r.left_bottom(), r.right_bottom()], s);
        p.with_clip_rect(r.intersect(ui.clip_rect())).text(r.center(), Align2::CENTER_CENTER, text, FontId::proportional(12.0), theme::text());
    }

    // ---- groups ------------------------------------------------------------------------------------------------

    fn groups_table(&mut self, ui: &mut egui::Ui) {
        let (size_w, gates_w) = (58.0, 96.0);
        let bar = ui.spacing().scroll.bar_width + 4.0;
        let (head, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), HEAD), Sense::hover());
        let cols = |r: Rect| {
            let (a, b) = (r.right() - gates_w - size_w, r.right() - gates_w);
            [Rect::from_x_y_ranges(r.left()..=a, r.y_range()), Rect::from_x_y_ranges(a..=b, r.y_range()), Rect::from_x_y_ranges(b..=r.right(), r.y_range())]
        };
        for (r, t) in cols(Rect::from_min_max(head.min, Pos2::new(head.right() - bar, head.bottom()))).into_iter().zip(["Group", "Size", "Shared gates"]) {
            Self::head_cell(ui, r, t);
        }
        let mut list = vec![(ALL_SAMPLES.to_string(), None)];
        list.extend(self.session.groups.iter().map(|g| (g.name.clone(), Some(g.color))));
        self.ws.classic.group_rects.clear();
        self.ws.classic.over = None;
        let (mut pick, mut edit) = (None, None);
        egui::ScrollArea::vertical().id_salt("classic_groups").auto_shrink([false, false]).scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded).drag_to_scroll(false).show(ui, |ui| {
            for (name, color) in &list {
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW), Sense::click());
                let rect = Rect::from_min_max(rect.min, Pos2::new(head.right() - bar, rect.bottom()));
                let on = self.ws.cur_group.as_deref().unwrap_or(ALL_SAMPLES) == name;
                labelled(&resp, true, name);
                let target = self.ws.classic.drag.is_some() && ui.input(|i| i.pointer.hover_pos()).is_some_and(|p| rect.contains(p) && ui.clip_rect().contains(p));
                if target {
                    self.ws.classic.over = Some(Over::Group(name.clone()));
                }
                if on || target || resp.hovered() {
                    ui.painter().rect_filled(rect, 0.0, if on { theme::row_sel() } else { theme::hover() });
                }
                let rule = Stroke::new(1.0_f32, theme::table_rule());
                let c = cols(rect);
                c.iter().for_each(|r| {
                    ui.painter().line_segment([r.right_top(), r.right_bottom()], rule);
                });
                ui.painter().line_segment([rect.left_bottom(), rect.right_bottom()], rule);
                if target {
                    ui.painter().rect_stroke(rect.shrink(1.0), 0.0, Stroke::new(1.5_f32, theme::accent()));
                }
                icons::paint(ui.painter(), Rect::from_center_size(Pos2::new(rect.left() + 26.0, rect.center().y), Vec2::splat(14.0)), Icon::Groups, theme::accent());
                let font = theme::bold(ui.ctx(), 12.0);
                let shown = theme::elide_middle(ui, name, &font, c[0].width() - 48.0);
                ui.painter().text(Pos2::new(rect.left() + 40.0, rect.center().y), Align2::LEFT_CENTER, shown, font, color.map_or(theme::text(), readable));
                let n = self.session.member_indices(name).len();
                let gates = self.session.applied.iter().filter(|a| a.group == *name).count();
                for (r, t) in [(c[1], n), (c[2], gates)] {
                    ui.painter().text(Pos2::new(r.right() - 8.0, r.center().y), Align2::RIGHT_CENTER, t.to_string(), FontId::proportional(12.0), theme::text());
                }
                self.ws.classic.group_rects.push((name.clone(), rect));
                if resp.clicked() {
                    pick = Some(name.clone());
                }
                if resp.double_clicked() {
                    edit = Some(name.clone());
                }
                resp.context_menu(|ui| {
                    if ui.button("Edit this group…").clicked() {
                        ui.close_menu();
                        edit = Some(name.clone());
                    }
                    let gate = self.selected_gate();
                    let what = gate.map_or("the selected gate".to_string(), |(s, n)| self.pop_name(s, n));
                    if ui.add_enabled(gate.is_some(), egui::Button::new(format!("Share {what} with this group"))).clicked() {
                        ui.close_menu();
                        let (s, n) = gate.unwrap();
                        self.share_with_group(s, n, name);
                    }
                });
                resp.on_hover_text(format!("{name}: {} sharing {}.\nA click shows only its samples, a double click edits it. Drop a population here to share its gate with the group, or a sample to add it.", super::shared::plural(n, "sample", "samples"), super::shared::plural(gates, "gate", "gates")));
            }
        });
        if let Some(n) = pick {
            self.ws.cur_group = (n != ALL_SAMPLES).then(|| n.clone());
            let of = self.session.member_indices(&n);
            if let Some(&first) = of.first().filter(|_| !of.contains(&self.table_sample())) {
                self.ws.tree_sample = first;
                self.session.selected = Some((first, GateTree::ROOT));
                self.ws.classic.stat = None;
            }
        }
        if let Some(n) = edit {
            self.open_group_manager(&n);
        }
    }

    // ---- samples -------------------------------------------------------------------------------------------------

    /// The samples of the chosen group.
    pub(super) fn group_samples(&self) -> Vec<usize> {
        let group = self.ws.cur_group.as_deref().filter(|g| self.session.group(g).is_some()).unwrap_or(ALL_SAMPLES);
        self.session.member_indices(group)
    }

    /// The table's rows in order: what is folded away or filtered out is not among them.
    pub fn table_lines(&self) -> Vec<Line> {
        let mut out = Vec::new();
        let hunting = !self.ws.filter.is_empty();
        for s in self.group_samples() {
            if self.ws.collapsed.contains(&(s, GateTree::ROOT)) && !hunting {
                out.push(Line { sample: s, node: GateTree::ROOT, depth: 0, stat: None });
                continue;
            }
            for (node, depth) in self.tree_rows(s) {
                out.push(Line { sample: s, node, depth, stat: None });
                if self.session.gate_stats.is_empty() || self.ws.collapsed.contains(&(s, node)) {
                    continue;
                }
                if let Some(l) = self.session.tree(s).path(node).ok().and_then(|p| self.session.gate_stats.get(&p)) {
                    out.extend((0..l.len()).map(|k| Line { sample: s, node, depth: depth + 1, stat: Some(k) }));
                }
            }
        }
        out
    }

    fn is_selected(&self, l: &Line) -> bool {
        self.session.selected == Some((l.sample, l.node)) && self.ws.classic.stat == l.stat
    }

    fn select_line(&mut self, l: Line) {
        self.session.selected = Some((l.sample, l.node));
        self.ws.classic.stat = l.stat;
        self.ws.tree_sample = l.sample;
    }

    /// Up and down go through the table's rows. The graph windows stay as they are.
    pub(super) fn table_walk(&mut self, dir: i32) {
        let rows = self.table_lines();
        let to = match rows.iter().position(|l| self.is_selected(l)).or_else(|| rows.iter().position(|l| Some((l.sample, l.node)) == self.session.selected)) {
            Some(k) => k as i64 + dir as i64,
            None => 0,
        };
        let Some(&l) = usize::try_from(to).ok().and_then(|k| rows.get(k)) else { return };
        self.select_line(l);
        (self.ws.classic.reveal, self.ws.classic.keys) = (true, true);
    }

    /// Enter, F2, Del, left and right for the selected row, when the table was used last.
    fn table_keys(&mut self, ctx: &egui::Context) {
        if !self.ws.classic.keys || ctx.wants_keyboard_input() || ctx.memory(|m| m.any_popup_open()) {
            return;
        }
        let Some((s, n)) = self.session.selected.filter(|x| x.0 < self.session.samples().len()) else { return };
        let hit = |k: egui::Key| ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, k));
        if hit(egui::Key::Enter) {
            if let Err(e) = self.open_tab(s, n) {
                self.fail(e);
            }
        } else if hit(egui::Key::F2) {
            self.start_rename(s, n);
        } else if hit(egui::Key::Delete) {
            match self.ws.classic.stat.take() {
                Some(k) => self.gate_remove_stat(s, n, k),
                None if n != GateTree::ROOT => self.gate_delete(s, n),
                None => self.say("A sample is taken out with its right-click menu."),
            }
        } else if hit(egui::Key::ArrowLeft) {
            let folded = self.ws.collapsed.contains(&(s, n));
            let leaf = self.session.tree(s).children(n).map_or(true, |c| c.is_empty());
            if self.ws.classic.stat.take().is_some() {
                // back to the population the statistic belongs to
            } else if folded || leaf {
                if let Some(p) = self.session.tree(s).parent(n).ok().flatten() {
                    self.session.selected = Some((s, p));
                }
            } else {
                self.ws.collapsed.insert((s, n));
            }
            self.ws.classic.reveal = true;
        } else if hit(egui::Key::ArrowRight) {
            self.ws.collapsed.remove(&(s, n));
        }
    }

    fn samples_table(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        self.table_keys(ctx);
        let frame = egui::Frame::none().fill(theme::panel()).inner_margin(egui::Margin::symmetric(6.0, 4.0));
        if !self.session.samples().is_empty() {
            egui::TopBottomPanel::bottom("classic_find").resizable(false).frame(frame).show_inside(ui, |ui| self.cell_box(ui));
        }
        let bar = ui.spacing().scroll.bar_width + 4.0;
        let (head, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), HEAD), Sense::hover());
        let among = head.width() >= AMONG_FROM;
        let cols = |r: Rect| {
            let mut x = [r.left(), r.left() + BADGES, 0.0, 0.0, 0.0, r.right()];
            x[4] = r.right() - if among { AMONG_W } else { 0.0 };
            x[3] = x[4] - CELLS_W;
            x[2] = x[3] - STAT_W;
            std::array::from_fn::<Rect, 5, _>(|k| Rect::from_x_y_ranges(x[k]..=x[k + 1], r.y_range()))
        };
        let hc = cols(Rect::from_min_max(head.min, Pos2::new(head.right() - bar, head.bottom())));
        for (r, t) in hc.iter().zip(["", "Name", "Statistic", "#Cells", "Among samples"]) {
            if r.width() > 0.0 {
                Self::head_cell(ui, *r, t);
            }
        }
        // the first head cell folds every sample, or opens them all
        let members = self.group_samples();
        let any_open = members.iter().any(|&s| !self.ws.collapsed.contains(&(s, GateTree::ROOT)));
        let fold = ui.interact(hc[0], ui.id().with("fold_all"), Sense::click()).on_hover_text(if any_open { "Fold every sample" } else { "Open every sample" });
        icons::paint(ui.painter(), Rect::from_center_size(hc[0].center(), Vec2::splat(12.0)), if any_open { Icon::ChevronDown } else { Icon::ChevronRight }, if fold.hovered() { theme::text() } else { theme::muted() });
        if fold.clicked() {
            for &s in &members {
                if any_open { self.ws.collapsed.insert((s, GateTree::ROOT)) } else { self.ws.collapsed.remove(&(s, GateTree::ROOT)) };
            }
        }
        if among {
            ui.interact(hc[4], ui.id().with("among"), Sense::hover()).on_hover_text("Each line is a sample of this group, from 0 to 100 % of the parent population. The thick one is this row's.");
        }
        self.ws.classic.rows.clear();
        if members.is_empty() {
            ui.add_space(14.0);
            let none = self.session.samples().is_empty();
            ui.vertical_centered(|ui| theme::caption(ui, if none { "Add samples to begin, or drop FCS files here." } else { "This group has no samples yet. Drag some onto it." }));
            return;
        }
        let lines = self.table_lines();
        let names = theme::distinct_names(&self.session.samples().iter().map(|s| s.name.clone()).collect::<Vec<_>>());
        let reveal = std::mem::take(&mut self.ws.classic.reveal) || std::mem::take(&mut self.ws.explore.reveal_row);
        let mut area = egui::ScrollArea::vertical().id_salt("classic_samples").auto_shrink([false, false]).drag_to_scroll(false);
        if let Some(k) = lines.iter().position(|l| self.is_selected(l)).filter(|_| reveal) {
            let id = ui.make_persistent_id(egui::Id::new("classic_samples"));
            let now = egui::scroll_area::State::load(ctx, id).map_or(0.0, |s| s.offset.y);
            let (top, tall) = (k as f32 * ROW, ui.available_height());
            if top < now || top + ROW > now + tall {
                area = area.vertical_scroll_offset((top - tall / 2.0).max(0.0));
            }
        }
        area.show_rows(ui, ROW, lines.len(), |ui, range| {
            for k in range {
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW), Sense::click_and_drag());
                let rect = Rect::from_min_max(rect.min, Pos2::new(head.right() - bar, rect.bottom()));
                self.ws.classic.rows.push((lines[k], rect));
                self.table_row(ui, ctx, lines[k], rect, cols(rect), &resp, &names, &members);
            }
        });
        // a press on the table gives it the keys; one elsewhere takes them away
        if let Some(p) = ctx.input(|i| if i.pointer.any_pressed() { i.pointer.interact_pos() } else { None }) {
            let mine = ctx.layer_id_at(p).is_none_or(|l| l == ui.layer_id());
            self.ws.classic.keys = mine && ui.max_rect().contains(p) && p.y > head.bottom();
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn table_row(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, l: Line, rect: Rect, c: [Rect; 5], resp: &egui::Response, names: &[String], members: &[usize]) {
        let Line { sample: s, node: n, .. } = l;
        let root = n == GateTree::ROOT;
        let chosen = self.is_selected(&l);
        let stats = self.session.tree(s).path(n).unwrap_or_default();
        let stat: Option<GateStat> = l.stat.and_then(|k| self.session.gate_stats.get(&stats).and_then(|v| v.get(k)).cloned());
        let name = match &stat {
            Some(st) if st.metric.needs_channel() => format!("{} : {}", st.metric.label(), self.session.channel_label(&st.channel)),
            Some(st) => st.metric.label(),
            None if root => names[s].clone(),
            None => self.session.tree(s).name(n).unwrap_or("?").to_string(),
        };
        labelled(resp, true, &name);
        let over = ui.input(|i| i.pointer.hover_pos()).filter(|p| rect.contains(*p) && ui.clip_rect().contains(*p));
        let target = l.stat.is_none() && over.is_some() && self.ws.classic.drag.is_some_and(|d| self.can_copy(d, (s, n)));
        if target {
            self.ws.classic.over = Some(Over::Row(s, n));
        }
        if chosen || target || resp.hovered() {
            ui.painter().rect_filled(rect, 0.0, if chosen { theme::row_sel() } else { theme::hover() });
        }
        if resp.hovered() && l.stat.is_none() && self.ws.classic.drag.is_none() {
            self.ws.linked.under = Some((s, n));
            self.ws.explore.row = Some((s, n));
        }
        let rule = Stroke::new(1.0_f32, theme::table_rule());
        for r in c.iter().filter(|r| r.width() > 0.0) {
            ui.painter().line_segment([r.right_top(), r.right_bottom()], rule);
        }
        ui.painter().line_segment([rect.left_bottom(), rect.right_bottom()], rule);
        if target {
            ui.painter().rect_stroke(rect.shrink(1.0), 0.0, Stroke::new(1.5_f32, theme::accent()));
        }
        // ---- the sample's quality and compensation
        let mut on_badge = false;
        if root && l.stat.is_none() {
            let verdict = self.table_verdict(ctx, s);
            let comp = self.session.sample(s).comp.as_ref().map(|c| c.source.clone());
            let bad = matches!(verdict, Some(ref v) if v.status != crate::fcs_diag::Status::Pass);
            let tips = [format!("{}\nA click opens Quality.", verdict.map_or("QC".to_string(), |v| v.line())), comp.as_ref().map_or("Not compensated. A click opens Compensation.".to_string(), |c| format!("Compensated with {c}"))];
            for (k, (icon, lit, tip)) in [(Icon::Qc, bad, &tips[0]), (Icon::Compensation, comp.is_some(), &tips[1])].into_iter().enumerate() {
                let r = Rect::from_center_size(Pos2::new(c[0].left() + 12.0 + 18.0 * k as f32, rect.center().y), Vec2::new(17.0, ROW - 1.0));
                let b = ui.interact(r, resp.id.with(("badge", k)), Sense::click()).on_hover_text(tip);
                on_badge |= b.hovered();
                let ink = if k == 0 && bad { theme::warn() } else if b.hovered() || lit { theme::accent() } else { theme::faint() };
                icons::paint(ui.painter(), Rect::from_center_size(r.center(), Vec2::splat(13.0)), icon, ink);
                if b.clicked() {
                    self.select_line(l);
                    self.set_module(if k == 0 { Module::Qc } else { Module::Compensation });
                }
            }
        }
        // ---- fold mark, icon and name; however deep, the name keeps room
        let x0 = c[1].left() + 3.0 + (l.depth as f32 * 16.0).min((c[1].width() - 110.0).max(0.0));
        let has = !root && self.session.gate_stats.contains_key(&stats) || self.session.tree(s).children(n).is_ok_and(|k| !k.is_empty()) || root && self.session.gate_stats.contains_key(&stats);
        let mut folded = false;
        if has && l.stat.is_none() {
            let r = Rect::from_center_size(Pos2::new(x0 + 7.0, rect.center().y), Vec2::new(16.0, ROW));
            let open = !self.ws.collapsed.contains(&(s, n));
            icons::paint(ui.painter(), Rect::from_center_size(r.center(), Vec2::splat(11.0)), if open { Icon::ChevronDown } else { Icon::ChevronRight }, theme::muted());
            if resp.clicked() && resp.interact_pointer_pos().is_some_and(|p| r.contains(p)) {
                if open { self.ws.collapsed.insert((s, n)) } else { self.ws.collapsed.remove(&(s, n)) };
                folded = true;
            }
        }
        let mut x = x0 + 16.0;
        let icon = match (&stat, self.session.gate_of(s, n)) {
            (Some(_), _) => Some(Icon::Statistics),
            (None, _) if root => None,
            (None, Some(g)) => Some(match g.kind {
                GateKind::Interval | GateKind::Percentile { .. } | GateKind::Tethered { .. } => Icon::Interval,
                GateKind::Rectangle => Icon::Rectangle,
                GateKind::Ellipse => Icon::Ellipse,
                GateKind::Quadrant(_) | GateKind::CurlyQuad(_) => Icon::Quadrant,
                GateKind::Polygon => Icon::Polygon,
                GateKind::Indexed(_) => Icon::Clustering,
            }),
            _ => Some(Icon::Compare),
        };
        if let Some(i) = icon {
            icons::paint(ui.painter(), Rect::from_center_size(Pos2::new(x + 7.0, rect.center().y), Vec2::splat(14.0)), i, theme::accent());
            x += 19.0;
        }
        if l.stat.is_none() && self.rename_box(ui, Rect::from_min_max(Pos2::new(x - 2.0, rect.top()), c[1].right_bottom()), s, n, &name) {
            return;
        }
        // a gate with its own position in some samples, or shared by a group only
        let shared = if root || stat.is_some() { None } else { self.shared_by(s, n) };
        let mark = shared.as_ref().map_or("", |h| if !h.own.is_empty() { " ●" } else if h.group != ALL_SAMPLES { " ◈" } else { "" });
        let font = FontId::proportional(12.0);
        let shown = theme::elide_middle(ui, &name, &font, c[1].right() - x - 5.0 - if mark.is_empty() { 0.0 } else { 14.0 });
        let cut = shown != name;
        let ink = if stat.is_some() { theme::muted() } else { theme::text() };
        let mut job = egui::text::LayoutJob::default();
        job.append(&shown, 0.0, egui::TextFormat { font_id: font.clone(), color: ink, italics: stat.is_some(), ..Default::default() });
        let g = ui.painter().layout_job(job);
        let end = x + g.size().x;
        ui.painter().galley(Pos2::new(x, rect.center().y - g.size().y / 2.0), g, ink);
        if !mark.is_empty() {
            let own = shared.as_ref().is_some_and(|h| h.own.contains(&s));
            ui.painter().text(Pos2::new(end, rect.center().y), Align2::LEFT_CENTER, mark, font.clone(), if own { theme::warn() } else { theme::muted() });
        }
        // ---- numbers. Those not worked out yet follow in the next frames, so many samples never hold the window up
        let right = |r: Rect, t: String, ink: Color32| {
            ui.painter().text(Pos2::new(r.right() - 7.0, r.center().y), Align2::RIGHT_CENTER, t, FontId::proportional(12.0), ink);
        };
        let mut tip = String::new();
        if let Some(st) = &stat {
            let v = self.table_stat(ctx, s, n, st);
            right(c[2], v.map_or("…".into(), |v| super::gate_menu::stat_text(st.metric, v)), theme::text());
        } else {
            let count = if root { Some(Some(self.session.samples()[s].n_events)) } else { self.known_count(ctx, s, &stats) };
            right(c[3], match count { Some(Some(k)) => super::shell::thousands(k), Some(None) => "–".into(), None => "…".into() }, theme::text());
            if !root {
                let share = self.share_in(ctx, s, &stats);
                right(c[2], share.map_or(if count.is_some() { "–".into() } else { "…".into() }, |v| format!("{:.1} %", v.0)), theme::text());
                if c[4].width() > 0.0 {
                    tip = self.among(ui, ctx, s, &stats, c[4], members);
                }
            }
        }
        // ---- hands
        if resp.clicked() && !folded && !on_badge {
            self.select_line(l);
        }
        if resp.double_clicked() && !folded && l.stat.is_none() {
            if let Err(e) = self.open_tab(s, n) {
                self.fail(e);
            }
        }
        if resp.drag_started() && l.stat.is_none() {
            self.select_line(l);
            self.ws.classic.drag = Some((s, n));
        }
        if resp.secondary_clicked() {
            self.select_line(l);
        }
        resp.context_menu(|ui| match l.stat {
            Some(k) => {
                if ui.button("Remove this statistic").clicked() {
                    ui.close_menu();
                    self.ws.classic.stat = None;
                    self.gate_remove_stat(s, n, k);
                }
                if ui.button("Add statistics…").clicked() {
                    ui.close_menu();
                    self.add_stat_dialog(s, n);
                }
            }
            None => {
                if ui.button("Add statistics…").clicked() {
                    ui.close_menu();
                    self.add_stat_dialog(s, n);
                }
                if root && ui.button("Take this sample out…").clicked() {
                    ui.close_menu();
                    self.dlg.take_out = Some(s);
                }
                self.row_menu(ui, s, n, &name);
            }
        });
        if on_badge {
            return;
        }
        let about = shared.filter(|h| !h.own.is_empty()).map(|h| format!("own position in {}", h.own.iter().take(6).map(|&i| self.short_sample(i)).collect::<Vec<_>>().join(", ")));
        let text: Vec<String> = [cut.then(|| name.clone()), about, over.filter(|p| c[4].contains(*p) && !tip.is_empty()).map(|_| tip)].into_iter().flatten().collect();
        if !text.is_empty() && self.ws.classic.drag.is_none() {
            resp.clone().on_hover_text(text.join("\n"));
        }
    }

    /// A file's quality verdict; `None` while it waits for its turn (each is a pass over every event of the file).
    fn table_verdict(&mut self, ctx: &egui::Context, s: usize) -> Option<crate::fcs_diag::Verdict> {
        let now = (self.session.samples().len(), self.session.sample(s).name.clone(), self.session.sample(s).n_events);
        if self.ws.qc_cache.get(&s).is_none_or(|q| q.0 != now) {
            if !self.may_look(ctx) {
                return None;
            }
            let started = std::time::Instant::now();
            self.qc_verdict(s);
            self.looked(started);
        }
        self.ws.qc_cache.get(&s).map(|q| q.1.clone())
    }

    /// The statistics dialog of a population, on the channel its open graph shows.
    pub(super) fn add_stat_dialog(&mut self, s: usize, n: NodeId) {
        let shown = self.session.windows.iter().find(|w| w.sample == s && w.node == n).map(|w| w.x_chan.clone());
        let all = &self.session.sample(s).channels;
        let first = all.iter().find(|c| !sf_core::paramclass::is_scatter(c) && !c.eq_ignore_ascii_case("time")).or(all.first()).cloned();
        self.set_dialog("stat", s, n, &shown.or(first).unwrap_or_default());
    }

    fn table_stat(&mut self, ctx: &egui::Context, s: usize, n: NodeId, st: &GateStat) -> Option<Option<f64>> {
        if let Some(v) = self.known_stat(s, n, st) {
            return Some(v);
        }
        if !self.may_look(ctx) {
            return None;
        }
        let started = std::time::Instant::now();
        let v = crate::stats_table::node_stat(&mut self.session, s, n, st.metric, &st.channel);
        self.ws.stat_cache.insert((s, n, format!("{:?}|{}", st.metric, st.channel)), (self.session.version(s), v));
        self.looked(started);
        Some(v)
    }

    /// A tick per sample at its % of parent, this row's thick: where the sample stands among the others. Says so in words.
    fn among(&mut self, ui: &egui::Ui, ctx: &egui::Context, s: usize, path: &[String], r: Rect, members: &[usize]) -> String {
        let r = r.shrink2(Vec2::new(9.0, 3.0));
        let p = ui.painter();
        p.line_segment([r.left_bottom(), r.right_bottom()], Stroke::new(1.0_f32, theme::line()));
        let at = |v: f64| r.left() + r.width() * (v / 100.0).clamp(0.0, 1.0) as f32;
        let (mut mine, mut lo, mut hi, mut others) = (None, f64::INFINITY, f64::NEG_INFINITY, 0);
        for &i in members {
            let Some((v, _)) = self.share_in(ctx, i, path) else { continue };
            if i == s {
                mine = Some(v);
                continue;
            }
            (lo, hi, others) = (lo.min(v), hi.max(v), others + 1);
            p.line_segment([Pos2::new(at(v), r.top() + 4.0), Pos2::new(at(v), r.bottom())], Stroke::new(1.0_f32, theme::faint().gamma_multiply(0.75)));
        }
        let Some(v) = mine else { return String::new() };
        p.line_segment([Pos2::new(at(v), r.top()), Pos2::new(at(v), r.bottom())], Stroke::new(2.5_f32, theme::accent()));
        match others {
            0 => format!("{v:.1} % of its parent"),
            1 => format!("{v:.1} % here, {lo:.1} % in the other sample"),
            _ => format!("{v:.1} % here, {lo:.1} to {hi:.1} % in the other {others}"),
        }
    }

    // ---- a row dragged onto a group or another row ------------------------------------------------------------------

    /// Whether dropping `from` on `to` makes a new gate: not where it already is, nor inside itself.
    pub(super) fn can_copy(&self, from: (usize, NodeId), to: (usize, NodeId)) -> bool {
        if from.1 == GateTree::ROOT || !self.session.gate_of(from.0, from.1).is_some_and(|g| !matches!(g.kind, GateKind::Indexed(_))) {
            return false;
        }
        let up = self.session.tree(from.0).parent(from.1).ok().flatten();
        !(from.0 == to.0 && (up == Some(to.1) || self.session.tree(from.0).self_and_descendants(from.1).is_ok_and(|d| d.contains(&to.1))))
    }

    pub(super) fn drop_row(&mut self, ctx: &egui::Context) {
        let Some((s, n)) = self.ws.classic.drag else { return };
        if s >= self.session.samples().len() || !self.session.tree(s).is_alive(n) {
            self.ws.classic.drag = None;
            return;
        }
        let (over, root) = (self.ws.classic.over.clone(), n == GateTree::ROOT);
        let name = if root { self.short_sample(s) } else { self.pop_name(s, n) };
        let gate = self.can_copy((s, n), (usize::MAX, GateTree::ROOT));
        let text = match &over {
            Some(Over::Group(g)) if root && g != ALL_SAMPLES => format!("Add {name} to {g}"),
            Some(Over::Group(g)) if gate => format!("Share {name} with {g}"),
            Some(Over::Row(a, b)) => format!("Copy {name} to {}{}", self.short_sample(*a), if *b == GateTree::ROOT { String::new() } else { format!(" ▸ {}", self.pop_name(*a, *b)) }),
            _ if root => format!("{name}: drop it on a group"),
            _ if gate && self.look != theme::Look::Classic => format!("{name}: drop it on a population or a sample"),
            _ if gate => format!("{name}: drop it on a group or a row"),
            _ => format!("{name} has no gate to copy"),
        };
        if let Some(p) = ctx.input(|i| i.pointer.hover_pos()) {
            egui::Area::new(egui::Id::new("classic_drag")).order(egui::Order::Tooltip).interactable(false).fixed_pos(p + Vec2::new(14.0, 12.0)).show(ctx, |ui| {
                egui::Frame::popup(ui.style()).inner_margin(egui::Margin::symmetric(7.0, 3.0)).show(ui, |ui| ui.add(egui::Label::new(text).extend()));
            });
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.ws.classic.drag = None;
            return;
        }
        if ctx.input(|i| i.pointer.any_down()) {
            return;
        }
        self.ws.classic.drag = None;
        match over {
            Some(Over::Group(g)) if root && g != ALL_SAMPLES => self.add_to_group(s, &g),
            Some(Over::Group(g)) if gate => self.share_with_group(s, n, &g),
            Some(Over::Row(a, b)) => {
                self.copy_gate_to((s, n), (a, b));
            }
            _ => {}
        }
    }

    /// Copy a gate (and those below it) under another population; what the user copied before stays on the clipboard.
    fn copy_gate_to(&mut self, (s, n): (usize, NodeId), (a, b): (usize, NodeId)) {
        let kept = (self.ws.gate_clip.take(), std::mem::take(&mut self.ws.gate_clip_below));
        self.gate_copy(s, n);
        self.gate_paste(a, b);
        self.ws.collapsed.remove(&(a, b)); // the copy is in sight
        (self.ws.gate_clip, self.ws.gate_clip_below) = kept;
    }

    /// Give a gate to every sample of a group, also when its own sample is not one of them: it is then copied into the
    /// first that has its parent, and shared from there.
    fn share_with_group(&mut self, s: usize, n: NodeId, group: &str) {
        let members = self.session.member_indices(group);
        if members.contains(&s) || members.is_empty() {
            self.gate_apply_group(s, n, group);
            return;
        }
        let name = self.pop_name(s, n);
        if let Some(&has) = members.iter().find(|&&m| self.same_in((s, n), m).is_some()) {
            self.fail(format!("{} in {group} has a {name} already. Share that one, or rename one of the two.", self.short_sample(has)));
            return;
        }
        let up = self.session.tree(s).parent(n).ok().flatten().unwrap_or(GateTree::ROOT);
        let Some((m, at)) = members.iter().find_map(|&m| Some((m, self.same_in((s, up), m)?))) else {
            self.fail(format!("No sample of {group} has {}, which {name} lies in. Share that first.", self.pop_name(s, up)));
            return;
        };
        self.copy_gate_to((s, n), (m, at));
        if let Some(new) = self.same_in((s, n), m) {
            self.gate_apply_group(m, new, group);
        }
    }

    pub(super) fn add_to_group(&mut self, s: usize, group: &str) {
        let Some(g) = self.session.group(group).cloned() else { return };
        let mut members = self.session.member_indices(group);
        let name = self.short_sample(s);
        if members.contains(&s) {
            self.say(format!("{name} is in {group} already."));
            return;
        }
        members.push(s);
        match self.session.modify_group(group, group, &members, g.color, g.synced) {
            Ok(()) => self.status = format!("Added {name} to {group}."),
            Err(e) => self.fail(e),
        }
    }

    /// Tick or untick a statistic of a population: it is a row of the table in every sample, and saved with the workspace.
    pub(super) fn toggle_stat(&mut self, s: usize, n: NodeId, metric: Metric, channel: &str) {
        let Ok(path) = self.session.tree(s).path(n) else { return };
        let is = |x: &GateStat| x.metric == metric && (x.channel == channel || !metric.needs_channel());
        match self.session.gate_stats.get(&path).and_then(|l| l.iter().position(is)) {
            Some(k) => self.gate_remove_stat(s, n, k),
            None => {
                self.gate_add_stat(s, n, metric, channel);
                self.ws.collapsed.remove(&(s, n));
            }
        }
    }
}
