//! The Workstation: a collapsible Populations panel on the left, and a tabbed area (Overview + one tab per open
//! population) in the middle. Double-click any population, at any depth, to open it.

use super::graph::GraphUi;
use super::{theme, App};
use crate::density::{bin, render, Range};
use crate::session::default_scale;
use eframe::egui::{self, Color32, RichText, Sense, TextureHandle, TextureOptions};
use sf_core::scale::ScaleSpec;
use sf_gating::{GateTree, NodeId};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Overview,
    Graph(u64),
}

pub struct State {
    pub pops_open: bool,
    pub options_open: bool,
    /// Graph windows shown in their own floating window instead of a tab.
    pub detached: HashSet<u64>,
    /// Graphs that were sent out into a window of their own once: one the user puts back stays back.
    pub sent_out: HashSet<u64>,
    /// Detached windows that show their axes and plot options.
    pub own_options: HashSet<u64>,
    pub tab: Tab,
    pub graphs: HashMap<u64, GraphUi>,
    pub collapsed: HashSet<(usize, NodeId)>,
    pub rename: Option<(usize, NodeId, String)>,
    /// The rename box has held the keyboard at least once (so losing it means the user is done).
    pub rename_focused: bool,
    /// The channel-naming window is open.
    pub markers_open: bool,
    pub filter: String,
    pub tree_sample: usize,
    pub overview_x: String,
    pub overview_y: String,
    /// Percentile used when an FMO control sets its reference level.
    pub fmo_pct: f64,
    /// The group whose samples the arrow keys and sample arrows step through (None = every sample).
    pub cur_group: Option<String>,
    /// The gate copied with "Copy gate" (and the name it had).
    pub gate_clip: Option<(sf_gating::Gate, String)>,
    /// "Apply gate to a group" also applies every gate below it (the old app did; on by default).
    pub apply_children: bool,
    /// The gates below the copied gate (path below it, gate), pasted with it.
    pub gate_clip_below: Vec<(Vec<String>, sf_gating::Gate)>,
    /// Colour chosen for a gate's outline on plots; absent = the window's gate colour.
    pub gate_colors: HashMap<(usize, NodeId), [u8; 3]>,
    /// Statistics shown under a gate's name on plots.
    pub stat_cache: HashMap<(usize, NodeId, String), (u64, Option<f64>)>,
    /// Each sample's QC verdict, with the (sample count, name, events) it was made for.
    pub qc_cache: HashMap<usize, ((usize, String, usize), crate::fcs_diag::Verdict)>,
    thumbs: HashMap<(usize, u64), (u64, TextureHandle)>,
    /// How the graph area arranges the open graphs.
    pub layout: super::graph_area::GraphLayout,
    /// The graph shown alone (maximised), if any.
    pub maxed: Option<u64>,
    /// A graph header being dragged onto another, and a finished drop (from, onto).
    pub dragging: Option<u64>,
    pub drop: Option<(u64, u64)>,
    /// The right dock shows Gate review instead of the Inspector.
    pub review_tab: bool,
    pub review: super::gate_review::Review,
    /// The Samples list, lit cells, held samples and named undo steps.
    pub linked: super::linked::State,
    pub glance: super::glance::State,
    /// The way back, looks inside a gate and at how it was, and the cells under the pointer.
    pub explore: super::explore::State,
    /// Where gates are shared, and one graph on every sample.
    pub shared: super::shared::State,
    /// Questions to the cells.
    pub asks: super::asks::State,
    /// The Classic look: its table, ribbon and graph windows.
    pub classic: super::classic::State,
}

impl Default for State {
    fn default() -> Self {
        State {
            pops_open: true,
            options_open: false,
            layout: super::graph_area::GraphLayout::Auto,
            maxed: None,
            dragging: None,
            drop: None,
            review_tab: false,
            review: Default::default(),
            linked: super::linked::State::new(super::linked::load_lit_off()),
            glance: Default::default(),
            explore: Default::default(),
            shared: Default::default(),
            asks: Default::default(),
            classic: Default::default(),
            detached: HashSet::new(),
            sent_out: HashSet::new(),
            own_options: HashSet::new(),
            tab: Tab::Overview,
            graphs: HashMap::new(),
            collapsed: HashSet::new(),
            rename: None,
            rename_focused: false,
            markers_open: false,
            filter: String::new(),
            tree_sample: 0,
            overview_x: String::new(),
            overview_y: String::new(),
            fmo_pct: 95.0,
            cur_group: None,
            gate_clip: None,
            apply_children: true,
            gate_clip_below: Vec::new(),
            gate_colors: HashMap::new(),
            stat_cache: HashMap::new(),
            qc_cache: HashMap::new(),
            thumbs: HashMap::new(),
        }
    }
}

impl State {
    /// Forget everything tied to the loaded session (after opening a workspace or importing one).
    pub fn reset(&mut self) {
        self.tab = Tab::Overview;
        self.detached.clear();
        self.sent_out.clear();
        self.graphs.clear();
        self.collapsed.clear();
        self.gate_colors.clear();
        self.cur_group = None;
        self.stat_cache.clear();
        self.rename = None;
        self.thumbs.clear();
        self.review = Default::default();
        self.linked = super::linked::State::new(self.linked.lit_off);
        self.explore = Default::default();
        self.shared = Default::default();
        self.asks = Default::default();
        self.classic.forget();
        self.maxed = None;
    }
}

impl App {
    /// Open a population in its own tab (an existing tab is focused instead of duplicated).
    pub fn open_tab(&mut self, sample: usize, node: NodeId) -> Result<u64, String> {
        // one graph on every sample is left first: the new graph belongs with the user's own
        self.leave_across();
        let id = self.session.open_population(sample, node)?;
        self.ws.tab = Tab::Graph(id);
        self.own.raise = Some(super::windows::graph_vid(id));
        Ok(id)
    }

    /// Start renaming a population in the tree (the panel is opened on its sample so the box is visible).
    pub(crate) fn start_rename(&mut self, si: usize, node: NodeId) {
        if node == GateTree::ROOT {
            return;
        }
        let Ok(name) = self.session.tree(si).name(node).map(|n| n.to_string()) else { return };
        // every ancestor must be expanded or the row holding the box is not drawn
        let mut up = self.session.tree(si).parent(node).ok().flatten();
        while let Some(p) = up {
            self.ws.collapsed.remove(&(si, p));
            up = self.session.tree(si).parent(p).ok().flatten();
        }
        self.ws.pops_open = true;
        self.ws.tree_sample = si;
        self.ws.filter.clear();
        self.ws.rename = Some((si, node, name));
        self.ws.rename_focused = false;
    }

    /// The channels of the loaded samples with the marker each carries; typing a name changes it everywhere.
    pub(super) fn markers_window(&mut self, ctx: &egui::Context) {
        if !self.ws.markers_open {
            return;
        }
        use crate::sample::{COMP_PREFIX, UNMIX_PREFIX};
        let mut channels: Vec<String> = Vec::new();
        for s in self.session.samples() {
            for c in &s.channels {
                if !c.starts_with(COMP_PREFIX) && !c.starts_with(UNMIX_PREFIX) && !channels.contains(c) {
                    channels.push(c.clone());
                }
            }
        }
        let mut open = true;
        egui::Window::new("Channel markers").open(&mut open).collapsible(false).resizable(true).default_width(380.0).show(ctx, |ui| {
            if channels.is_empty() {
                theme::caption(ui, "Load FCS files first.");
                return;
            }
            theme::caption(ui, "Type the marker measured on each channel. It is shown as  channel :: marker  on axes, in menus and on exports, for every sample, and is saved with the workspace. Compensated channels share the name.");
            ui.add_space(4.0);
            let q = theme::param_search(ui, "marker_grid", channels.len(), false);
            let visible: Vec<String> = channels.iter().filter(|c| theme::param_matches(&q, &[c.as_str(), &self.session.marker(c).unwrap_or_default()])).cloned().collect();
            egui::ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
                egui::Grid::new("marker_grid").num_columns(3).spacing([10.0, 4.0]).striped(true).show(ui, |ui| {
                    ui.label(RichText::new("Channel").strong().color(theme::muted()));
                    ui.label(RichText::new("Marker").strong().color(theme::muted()));
                    ui.label("");
                    ui.end_row();
                    for c in &visible {
                        ui.label(c);
                        let typed = self.session.marker_override(c).is_some();
                        let mut text = self.session.marker(c).unwrap_or_default();
                        let before = text.clone();
                        ui.add(egui::TextEdit::singleline(&mut text).desired_width(170.0).hint_text("e.g. CD45"));
                        if text != before {
                            self.session.set_marker(c, Some(&text));
                        }
                        if typed {
                            if ui.small_button("Reset").on_hover_text("Go back to the label stored in the FCS file").clicked() {
                                self.session.set_marker(c, None);
                            }
                        } else {
                            ui.label(RichText::new(if before.is_empty() { "" } else { "from file" }).size(11.0).color(theme::muted()));
                        }
                        ui.end_row();
                    }
                });
            });
        });
        self.ws.markers_open = open;
    }

    pub(super) fn workstation(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        // keep the active tab pointing at something that exists
        if let Tab::Graph(id) = self.ws.tab {
            if self.session.window(id).is_none() {
                self.ws.tab = self.session.windows.last().map_or(Tab::Overview, |w| Tab::Graph(w.id));
            }
        }
        let live: HashSet<u64> = self.session.windows.iter().map(|w| w.id).chain(self.graphs_kept()).collect();
        self.ws.explore.seen.retain(|s| s.window != self.own.here);
        self.ws.explore.row = None;
        self.ws.graphs.retain(|k, _| live.contains(k));
        if self.ws.tree_sample >= self.session.samples().len() {
            self.ws.tree_sample = 0;
        }

        if self.look == theme::Look::Classic {
            return self.classic_workstation(ui, ctx);
        }
        self.dock(ui, super::docks::Side::Left, 300.0, |app, ui| {
            egui::Frame::none().inner_margin(egui::Margin::same(10.0)).show(ui, |ui| app.populations_panel(ui));
        });
        self.drop_row(ctx);
        self.linked_light(ctx);
        self.dock(ui, super::docks::Side::Right, 300.0, |app, ui| app.inspector(ui));
        self.dock(ui, super::docks::Side::Bottom, 200.0, |app, ui| app.stats_dock(ui));
        egui::CentralPanel::default().frame(egui::Frame::none().fill(theme::bg())).show_inside(ui, |ui| self.graph_area(ui, ctx));
        if !self.own.native {
            self.detached_graphs(ctx);
        }
        if self.trying_in_main() {
            self.trying_list(ctx);
        }
    }

    /// Every detached graph in a floating window of its own: the tile's header, the toolbar's icons, the same plot.
    fn detached_graphs(&mut self, ctx: &egui::Context) {
        let ids: Vec<u64> = self.ws.detached.iter().copied().collect();
        for id in ids {
            let Some(w) = self.session.window(id).cloned() else {
                self.ws.detached.remove(&id);
                continue;
            };
            let frame = egui::Frame::window(&ctx.style()).fill(theme::panel_2()).inner_margin(egui::Margin::same(1.0));
            let step = 26.0 * (id % 6) as f32;
            let shown = egui::Window::new("graph").id(egui::Id::new(("g_detached", id))).title_bar(false).frame(frame).resizable(true).min_size([420.0, 360.0]).default_size([920.0, 680.0]).default_pos([(ctx.screen_rect().right() - 944.0 - step).max(60.0), 84.0 + step]).show(ctx, |ui| {
                self.detached_body(ui, ctx, id, &w);
            });
            // a press anywhere in it makes it the active graph, as for a tile: the keys and the Inspector follow
            if let Some(s) = shown {
                let on = ctx.input(|i| if i.pointer.any_pressed() { i.pointer.interact_pos() } else { None });
                if on.is_some_and(|p| s.response.rect.contains(p) && ctx.layer_id_at(p) == Some(s.response.layer_id)) && self.session.window(id).is_some() {
                    self.ws.tab = Tab::Graph(id);
                }
            }
        }
    }

    /// The channel list belongs to a graph of the main window.
    pub(super) fn trying_in_main(&self) -> bool {
        !self.ws.shared.trying.as_ref().is_some_and(|t| self.graph_is_out(t.id))
    }

    /// A graph on its own: the tile's header, the toolbar's icons, the plot.
    pub(super) fn detached_body(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, id: u64, w: &crate::session::GraphWindow) {
        // the header moves the window: nothing in it but its buttons takes a drag
        let bar = |ui: &mut egui::Ui, h: f32, add: &mut dyn FnMut(&mut egui::Ui)| {
            let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), h), Sense::hover());
            let mut row = ui.new_child(egui::UiBuilder::new().max_rect(r.shrink2(egui::vec2(8.0, 2.0))).layout(egui::Layout::left_to_right(egui::Align::Center)).id_salt((id, h as i32)));
            row.set_clip_rect(r.intersect(ui.clip_rect()));
            add(&mut row);
        };
        ui.spacing_mut().item_spacing.y = 0.0;
        bar(ui, 30.0, &mut |ui| self.tile_header(ui, id, w));
        theme::rule(ui);
        bar(ui, 36.0, &mut |ui| self.graph_tools(ui, id, true));
        theme::rule(ui);
        ui.spacing_mut().item_spacing.y = 6.0;
        // the plot takes the rest of the window, and the window knows it: its frame, its edges to drag and the
        // clicks that belong to it all follow from the space claimed here
        let (body, _) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
        let mut plot = ui.new_child(egui::UiBuilder::new().max_rect(body).layout(egui::Layout::top_down(egui::Align::Min)).id_salt(("detached_body", id)));
        self.graph_view(&mut plot, ctx, id, true);
    }

    // ---- populations panel ------------------------------------------------------------------------

    /// The panel's own buttons, in its title row (laid out from the right).
    pub(super) fn population_tools(&mut self, ui: &mut egui::Ui) {
        if super::icons::button(ui, super::icons::Icon::Plus, 22.0, false, "Load FCS files (Ctrl+O)").clicked() {
            self.open_fcs();
        }
        if super::icons::button(ui, super::icons::Icon::Markers, 22.0, false, "Channel markers: name the marker on each channel (BV711-A :: CD45), shown on axes, in menus and on exports").clicked() {
            self.ws.markers_open = true;
        }
        if super::icons::button(ui, super::icons::Icon::Groups, 22.0, false, "Groups: make and edit sample groups; gates applied to a group are the same gate in every member").clicked() {
            let name = self.ws.cur_group.clone().unwrap_or_else(|| crate::session::ALL_SAMPLES.to_string());
            self.open_group_manager(&name);
        }
    }

    fn populations_panel(&mut self, ui: &mut egui::Ui) {
        self.ws.classic.over = None;
        let n = self.session.samples().len();
        if n == 0 {
            ui.add_space(20.0);
            theme::caption(ui, "No samples yet. Use File ▸ Load FCS… or Import FlowJo workspace….");
            return;
        }
        self.samples_list(ui);
        ui.add_space(4.0);
        theme::rule(ui);
        self.cell_box(ui);
        ui.add_space(4.0);
        theme::rule(ui);
        let si = self.ws.tree_sample;
        let rows = self.tree_rows(si);
        // a dragged gate reaches the rows above and below those in sight: near an edge the tree moves on
        let seen = ui.available_rect_before_wrap();
        let pull = self.ws.classic.drag.and(ui.input(|i| i.pointer.hover_pos())).filter(|p| seen.x_range().contains(p.x)).map_or(0.0, |p| {
            if (seen.top()..seen.top() + 20.0).contains(&p.y) { 6.0 } else if (seen.bottom() - 20.0..seen.bottom()).contains(&p.y) { -6.0 } else { 0.0 }
        });
        egui::ScrollArea::both().auto_shrink([false, false]).drag_to_scroll(false).show(ui, |ui| {
            for (node, depth) in rows {
                self.tree_row(ui, si, node, depth);
            }
            if pull != 0.0 {
                ui.scroll_with_delta(egui::vec2(0.0, pull));
                ui.ctx().request_repaint();
            }
        });
    }

    /// The rows the tree shows, with their depth: what is folded away or filtered out is not among them.
    pub(super) fn tree_rows(&self, si: usize) -> Vec<(NodeId, usize)> {
        let nodes = self.session.tree(si).self_and_descendants(GateTree::ROOT).unwrap_or_default();
        let filter = self.tree_filter();
        let visible = self.visible_nodes(si, &nodes, &filter);
        // iterative pre-order walk: tree depth must never matter (no recursion anywhere)
        let mut hidden_below: Option<usize> = None;
        let mut out = Vec::new();
        for node in nodes {
            if !visible.contains(&node) {
                continue;
            }
            let depth = self.session.tree(si).depth(node).unwrap_or(0);
            if let Some(d) = hidden_below {
                if depth > d && filter.is_empty() {
                    continue;
                }
                hidden_below = None;
            }
            if self.ws.collapsed.contains(&(si, node)) && filter.is_empty() {
                hidden_below = Some(depth);
            }
            out.push((node, depth));
        }
        out
    }

    /// Nodes to show: everything, or (with a filter) the matches plus their ancestors.
    fn visible_nodes(&self, si: usize, nodes: &[NodeId], f: &str) -> HashSet<NodeId> {
        if f.is_empty() {
            return nodes.iter().copied().collect();
        }
        let mut keep = HashSet::new();
        for &n in nodes {
            let hit = n != GateTree::ROOT && self.session.tree(si).name(n).map_or(false, |s| s.to_lowercase().contains(f));
            if hit {
                let mut cur = Some(n);
                while let Some(c) = cur {
                    if !keep.insert(c) {
                        break;
                    }
                    cur = self.session.tree(si).parent(c).ok().flatten();
                }
            }
        }
        keep.insert(GateTree::ROOT);
        keep
    }

    fn tree_row(&mut self, ui: &mut egui::Ui, si: usize, node: NodeId, depth: usize) {
        let has_kids = self.session.tree(si).children(node).map(|c| !c.is_empty()).unwrap_or(false);
        let name = if node == GateTree::ROOT { "All Events".to_string() } else { self.session.tree(si).name(node).unwrap_or("?").to_string() };
        let count = self.session.count(si, node);
        let total = self.session.samples()[si].n_events.max(1);
        let parent_count = self.session.tree(si).parent(node).ok().flatten().map(|p| self.session.count(si, p)).unwrap_or(total).max(1);
        let selected = self.session.selected == Some((si, node));
        let opened = self.session.windows.iter().any(|w| w.sample == si && w.node == node);
        let row_h = 24.0;
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width().max(260.0), row_h), Sense::click_and_drag());
        let target = self.gate_over(ui, rect, si, node);
        if selected {
            ui.painter().rect_filled(rect, 6.0, theme::accent_dim());
        } else if resp.hovered() || target {
            ui.painter().rect_filled(rect, 6.0, theme::raised());
        }
        if target {
            ui.painter().rect_stroke(rect.shrink(1.0), 6.0, egui::Stroke::new(1.5_f32, theme::accent()));
        }
        if resp.hovered() {
            self.ws.linked.under = Some((si, node));
            self.ws.explore.row = Some((si, node));
        }
        if selected && std::mem::take(&mut self.ws.explore.reveal_row) {
            ui.scroll_to_rect(rect, None);
        }
        let x0 = rect.left() + 6.0 + depth.min(40) as f32 * 14.0;
        // expand / collapse caret (its own click target)
        if has_kids {
            let caret = egui::Rect::from_center_size(egui::pos2(x0 + 7.0, rect.center().y), egui::vec2(16.0, row_h));
            let open = !self.ws.collapsed.contains(&(si, node));
            ui.painter().text(caret.center(), egui::Align2::CENTER_CENTER, if open { "▾" } else { "▸" }, egui::FontId::proportional(13.0), theme::muted());
            if resp.clicked() && resp.interact_pointer_pos().map_or(false, |p| caret.contains(p)) {
                if open {
                    self.ws.collapsed.insert((si, node));
                } else {
                    self.ws.collapsed.remove(&(si, node));
                }
                return;
            }
        }
        let name_color = if opened { theme::accent() } else { theme::text() };
        let edit_rect = egui::Rect::from_min_max(egui::pos2(x0 + 16.0, rect.top() + 1.0), egui::pos2(rect.right() - 4.0, rect.bottom() - 1.0));
        if self.rename_box(ui, edit_rect, si, node, &name) {
            return;
        }
        // a gate is the same in every sample: only what departs from that is marked
        let shared = if node == GateTree::ROOT { None } else { self.shared_by(si, node) };
        let own: Vec<usize> = shared.as_ref().map(|h| h.own.clone()).unwrap_or_default();
        let group = shared.as_ref().map(|h| h.group.clone()).filter(|g| g != crate::session::ALL_SAMPLES);
        let marker = if !own.is_empty() { " ●" } else if group.is_some() { " ◈" } else { "" };
        // Numbers first, at the right; the name then gets what is left (cut with "…", whole name in the tooltip) and
        // its group mark follows it, so a long name never runs into the mark or the count.
        let right = format!("{}   {:.1}%", super::shell::thousands(count), 100.0 * count as f64 / parent_count as f64);
        let num = ui.painter().text(egui::pos2(rect.right() - 8.0, rect.center().y), egui::Align2::RIGHT_CENTER, right, egui::FontId::monospace(11.5), theme::muted());
        let font = egui::FontId::proportional(13.0);
        let mark_w = if marker.is_empty() { 0.0 } else { ui.fonts(|f| f.layout_no_wrap(marker.to_string(), font.clone(), name_color).size().x) };
        let room = (num.left() - 10.0 - (x0 + 18.0) - mark_w).max(24.0);
        let shown = theme::elide_middle(ui, &name, &font, room);
        let cut = shown != name;
        let galley = ui.painter().text(egui::pos2(x0 + 18.0, rect.center().y), egui::Align2::LEFT_CENTER, &shown, font.clone(), name_color);
        if !marker.is_empty() {
            ui.painter().text(egui::pos2(galley.right(), rect.center().y), egui::Align2::LEFT_CENTER, marker, font, if own.is_empty() { name_color } else { theme::warn() });
        }
        // a population made without drawing says by what
        let made = self.session.node_made(si, node).and_then(|m| match super::qc_rule::short_rule(m) {
            Some(r) => Some((r.to_string(), format!("Made by the QC rule {r}"))),
            None => m.ends_with("map events").then(|| ("map".to_string(), "Holds only the events drawn on the map, so its % is too small".to_string())),
        });
        if let Some((t, tip)) = made {
            let g = ui.painter().layout_no_wrap(t, egui::FontId::proportional(11.0), theme::faint());
            let x = galley.right() + mark_w + 8.0;
            if x + g.size().x < num.left() - 8.0 {
                ui.painter().galley(egui::pos2(x, rect.center().y - g.size().y / 2.0), g, theme::faint());
            }
            resp.clone().on_hover_text(tip);
        }
        let owner = if !own.is_empty() {
            Some(format!("{}{}: own position of this gate", own.iter().take(6).map(|&s| self.short_sample(s)).collect::<Vec<_>>().join(", "), if own.len() > 6 { format!(" and {} more", own.len() - 6) } else { String::new() }))
        } else {
            group.map(|g| format!("The same gate in each sample of {g}"))
        };
        match (cut, owner) {
            (true, Some(o)) => {
                resp.clone().on_hover_text(format!("{name}\n{o}"));
            }
            (true, None) => {
                resp.clone().on_hover_text(&name);
            }
            (false, Some(o)) => {
                resp.clone().on_hover_text(o);
            }
            (false, None) => {}
        }
        if resp.clicked() {
            self.session.selected = Some((si, node));
        }
        if resp.drag_started() && node != GateTree::ROOT {
            self.session.selected = Some((si, node));
            self.ws.classic.drag = Some((si, node));
        }
        if resp.double_clicked() {
            if let Err(e) = self.open_tab(si, node) {
                self.fail(e);
            }
        }
        resp.context_menu(|ui| self.row_menu(ui, si, node, &name));
    }

    /// Whether the gate being dragged is over this row and may be dropped there; the row then outlines itself.
    pub(super) fn gate_over(&mut self, ui: &egui::Ui, rect: egui::Rect, si: usize, node: NodeId) -> bool {
        let Some(d) = self.ws.classic.drag else { return false };
        let here = ui.input(|i| i.pointer.hover_pos()).is_some_and(|p| rect.contains(p) && ui.clip_rect().contains(p)) && self.can_copy(d, (si, node));
        if here {
            self.ws.classic.over = Some(super::classic::Over::Row(si, node));
        }
        here
    }

    /// The box a population is renamed in, when it is this one; true while it is shown.
    pub(super) fn rename_box(&mut self, ui: &mut egui::Ui, at: egui::Rect, si: usize, node: NodeId, name: &str) -> bool {
        let Some((_, _, text)) = self.ws.rename.as_mut().filter(|r| r.0 == si && r.1 == node) else { return false };
        let r = ui.put(at, egui::TextEdit::singleline(text));
        // Take the keyboard ONCE. Asking for it again every frame hides the moment it is given up, and
        // Enter gives it up: the box then never closed and the name never changed.
        let (enter, escape) = ui.input(|i| (i.key_pressed(egui::Key::Enter), i.key_pressed(egui::Key::Escape)));
        let done = self.ws.rename_focused && (r.lost_focus() || !r.has_focus() || enter || escape);
        if done {
            let new = text.trim().to_string();
            self.ws.rename = None;
            self.ws.rename_focused = false;
            // Enter or clicking elsewhere keeps the new name; Escape drops it
            if !escape && !new.is_empty() && new != name {
                match self.session.rename(si, node, &new) {
                    Ok(()) => self.status = format!("Renamed '{name}' to '{new}'."),
                    Err(e) => self.fail(e),
                }
            }
        } else if r.has_focus() {
            self.ws.rename_focused = true;
        } else {
            r.request_focus();
        }
        true
    }

    /// The right-click menu of a population's row.
    pub(super) fn row_menu(&mut self, ui: &mut egui::Ui, si: usize, node: NodeId, name: &str) {
        if ui.button(if self.look == theme::Look::Classic { "Open a graph" } else { "Open in a tab" }).clicked() {
            ui.close_menu();
            if let Err(e) = self.open_tab(si, node) {
                self.fail(e);
            }
        }
        if node != GateTree::ROOT {
            if ui.button("Rename…").clicked() {
                ui.close_menu();
                self.start_rename(si, node);
            }
            ui.menu_button("Apply gate → group", |ui| self.apply_group_menu(ui, si, node));
        }
        ui.menu_button(format!("Ask about {name}"), |ui| self.ask_items(ui, si, node));
        self.tree_menu_items(ui, si, node);
        if node != GateTree::ROOT {
            ui.separator();
            if ui.button(RichText::new("Delete").color(theme::GATE_RED)).clicked() {
                ui.close_menu();
                self.gate_delete(si, node);
            }
        }
    }

    // ---- tabs -----------------------------------------------------------------------------------

    pub(super) fn tab_strip(&mut self, ui: &mut egui::Ui) {
        egui::Frame::none().fill(theme::panel()).inner_margin(egui::Margin::symmetric(8.0, 4.0)).show(ui, |ui| {
            egui::ScrollArea::horizontal().id_salt("tabs").auto_shrink([false, true]).show(ui, |ui| {
                ui.horizontal(|ui| {
                    let r = ui.selectable_label(self.ws.tab == Tab::Overview, RichText::new("▦  Overview").size(13.0));
                    if r.clicked() {
                        self.ws.tab = Tab::Overview;
                    }
                    ui.add_space(6.0);
                    let wins: Vec<(u64, String)> = self
                        .session
                        .windows
                        .iter()
                        .map(|w| {
                            let pop = self.session.breadcrumb(w.sample, w.node).last().map(|b| b.0.clone()).unwrap_or_default();
                            (w.id, format!("{} · {}", self.session.samples()[w.sample].name.trim_end_matches(".fcs"), pop))
                        })
                        .collect();
                    let mut close = None;
                    for (id, title) in wins {
                        let active = self.ws.tab == Tab::Graph(id);
                        let r = ui.selectable_label(active, RichText::new(&title).size(13.0));
                        if active {
                            let y = r.rect.bottom() + 1.0;
                            ui.painter().line_segment([egui::pos2(r.rect.left(), y), egui::pos2(r.rect.right(), y)], egui::Stroke::new(2.0_f32, theme::accent()));
                        }
                        if r.clicked() {
                            self.ws.tab = Tab::Graph(id);
                        }
                        if r.middle_clicked() {
                            close = Some(id);
                        }
                        if super::icons::close_button(ui, "Close this graph (middle-click the tab also closes it)").clicked() {
                            close = Some(id);
                        }
                        ui.add_space(4.0);
                    }
                    if let Some(id) = close {
                        self.session.remember_view(id);
                        self.session.close_window(id);
                    }
                });
            });
        });
    }

    // ---- overview -------------------------------------------------------------------------------

    pub(super) fn overview(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        egui::Frame::none().inner_margin(egui::Margin::same(14.0)).show(ui, |ui| {
            if self.session.samples().is_empty() {
                ui.add_space(40.0);
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new("Open FCS files to begin").size(20.0).strong());
                    ui.add_space(6.0);
                    theme::caption(ui, "File ▸ Load FCS…   (Ctrl+O)      or      File ▸ Import FlowJo workspace…");
                    ui.add_space(14.0);
                    if ui.add(egui::Button::new(RichText::new("Load FCS files").size(14.0)).fill(theme::accent_dim()).min_size(egui::vec2(180.0, 34.0))).clicked() {
                        self.open_fcs();
                    }
                });
                return;
            }
            let channels = self.session.samples()[0].channels.clone();
            if self.ws.overview_x.is_empty() || !channels.contains(&self.ws.overview_x) {
                self.ws.overview_x = channels.iter().find(|c| sf_core::paramclass::is_channel(c, "FSC-A")).or(channels.first()).cloned().unwrap_or_default();
            }
            if self.ws.overview_y.is_empty() || !channels.contains(&self.ws.overview_y) {
                self.ws.overview_y = channels.iter().find(|c| sf_core::paramclass::is_channel(c, "SSC-A")).or(channels.get(1)).or(channels.first()).cloned().unwrap_or_default();
            }
            let sel = self.session.selected.filter(|(s, _)| *s < self.session.samples().len());
            let path = sel.map(|(s, n)| self.session.tree(s).path(n).unwrap_or_default()).unwrap_or_default();
            ui.horizontal(|ui| {
                ui.label(RichText::new("Overview").strong().size(16.0));
                ui.add_space(12.0);
                ui.label("X");
                axis_pick(ui, "ov_x", &channels, &mut self.ws.overview_x);
                ui.label("Y");
                axis_pick(ui, "ov_y", &channels, &mut self.ws.overview_y);
                ui.add_space(8.0);
                theme::caption(ui, format!("Population: {}", if path.is_empty() { "All Events".to_string() } else { path.join(" ▸ ") }));
            });
            ui.add_space(8.0);
            let (xc, yc) = (self.ws.overview_x.clone(), self.ws.overview_y.clone());
            let n = self.session.samples().len();
            let distinct = theme::distinct_names(&self.session.samples().iter().map(|s| s.name.clone()).collect::<Vec<_>>());
            let mut open: Option<(usize, NodeId)> = None;
            let cols = ((ui.available_width() / 204.0).floor() as usize).max(1);
            super::theme::panel_scroll(ui, |ui| {
                for row in (0..n).collect::<Vec<usize>>().chunks(cols) {
                    ui.horizontal_top(|ui| {
                    for &si in row {
                        let refs: Vec<&str> = path.iter().map(String::as_str).collect();
                        let node = if refs.is_empty() { Some(GateTree::ROOT) } else { self.session.tree(si).find(&refs) };
                        let name = self.session.samples()[si].name.clone();
                        egui::Frame::none().fill(theme::panel_2()).rounding(10.0).inner_margin(egui::Margin::same(8.0)).show(ui, |ui| {
                            ui.vertical(|ui| {
                            ui.set_width(176.0);
                            ui.set_min_height(196.0);
                            let v = self.qc_verdict(si);
                            ui.horizontal(|ui| {
                                let c = v.status.colour();
                                let (r, resp) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), Sense::click());
                                ui.painter().circle_filled(r.center(), 5.0, Color32::from_rgb(c[0], c[1], c[2]));
                                if resp.on_hover_text(format!("{}\nClick for the FCS diagnostics.", v.line())).clicked() {
                                    self.dlg.diag = Some((si, 0, String::new()));
                                }
                                // cut to the card: the card's width never depends on the sample's name
                                // (the part that tells the samples apart; the whole name in the tooltip)
                                let full = name.trim_end_matches(".fcs");
                                let font = egui::FontId::proportional(12.0);
                                let shown = theme::elide_middle(ui, &distinct[si], &font, ui.available_width());
                                ui.add(egui::Label::new(RichText::new(shown).font(font).strong()).selectable(false)).on_hover_text(full);
                            });
                            let Some(node) = node else {
                                ui.add_space(70.0);
                                theme::caption(ui, "no such population");
                                ui.add_space(70.0);
                                return;
                            };
                            let count = self.session.count(si, node);
                            match self.thumbnail(ctx, si, node, &xc, &yc) {
                                Some(tex) => {
                                    let r = ui.add(egui::Image::new((tex.id(), egui::vec2(176.0, 140.0))).sense(Sense::click())).on_hover_text("Click to open");
                                    if r.clicked() {
                                        open = Some((si, node));
                                    }
                                }
                                None => {
                                    ui.add_space(60.0);
                                    theme::caption(ui, "channel not in this sample");
                                    ui.add_space(60.0);
                                }
                            }
                            theme::caption(ui, format!("{count} events"));
                            });
                        });
                    }
                    });
                    ui.add_space(8.0);
                }
            });
            if let Some((si, node)) = open {
                if let Err(e) = self.open_tab(si, node) {
                    self.fail(e);
                }
            }
        });
    }

    /// A cached density thumbnail of a population on two channels.
    fn thumbnail(&mut self, ctx: &egui::Context, si: usize, node: NodeId, xc: &str, yc: &str) -> Option<TextureHandle> {
        let s = self.session.sample(si);
        let (rx, ry) = (s.range_of(xc), s.range_of(yc));
        let (xs, ys): (ScaleSpec, ScaleSpec) = (default_scale(xc, rx), default_scale(yc, ry));
        let key = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            (self.session.version(si), node, xc, yc, xs.to_text(), ys.to_text()).hash(&mut h);
            h.finish()
        };
        if let Some((k, t)) = self.ws.thumbs.get(&(si, node as u64)) {
            if *k == key {
                return Some(t.clone());
            }
        }
        let pts = self.session.population_points(si, node, xc, yc, &xs, &ys).ok()?;
        let finite: Vec<&(f64, f64)> = pts.iter().filter(|p| p.0.is_finite() && p.1.is_finite()).collect();
        if finite.is_empty() {
            return None;
        }
        let (x0, x1) = finite.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |a, p| (a.0.min(p.0), a.1.max(p.0)));
        let (y0, y1) = finite.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |a, p| (a.0.min(p.1), a.1.max(p.1)));
        let pad = |lo: f64, hi: f64| {
            let span = if hi > lo { hi - lo } else { 1.0 };
            (lo - 0.02 * span, hi + 0.02 * span)
        };
        let ((x0, x1), (y0, y1)) = (pad(x0, x1), pad(y0, y1));
        let grid = bin(pts.iter().copied(), Range { x0, x1, y0, y1 }, 88, 70);
        let mut pixels: Vec<Color32> = render(&grid).into_iter().map(|p| Color32::from_rgba_unmultiplied(p[0], p[1], p[2], p[3])).collect();
        for p in pixels.iter_mut() {
            if p.a() == 0 {
                *p = Color32::WHITE;
            }
        }
        let tex = super::picture::texture(ctx, format!("thumb{si}_{node}"), egui::ColorImage { size: [88, 70], pixels }, TextureOptions::NEAREST);
        self.ws.thumbs.insert((si, node as u64), (key, tex.clone()));
        Some(tex)
    }
}

fn axis_pick(ui: &mut egui::Ui, id: &str, channels: &[String], value: &mut String) {
    super::theme::combo(id).width(110.0).selected_text(value.clone()).show_ui(ui, |ui| {
        let q = super::theme::param_search(ui, id, channels.len(), true);
        for c in channels.iter().filter(|c| super::theme::param_matches(&q, &[c.as_str()])) {
            ui.selectable_value(value, c.clone(), c);
        }
    });
}
