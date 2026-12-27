//! The Workstation's graph area: every open graph at once in a grid (or one at a time in tabs), each with a header
//! that names its population, its count and % of parent, and maximise / close buttons. The active graph (the one
//! last clicked) takes the tools of the toolbar row, the Inspector on the right and the keyboard shortcuts. Also the
//! Inspector and the statistics table docks.

use super::icons::{self, Icon};
use super::workstation::Tab;
use super::{theme, App};
use crate::density::PlotKind;
use crate::drawing::Tool;
use eframe::egui::{self, Align, Layout, Rect, RichText, Sense, Stroke, Vec2};
use sf_gating::GateTree;

/// How the graph area arranges the open graphs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphLayout {
    /// As many columns and rows as the open graphs need.
    Auto,
    Grid(usize, usize),
    /// One graph at a time with a tab per graph.
    Tabs,
}

impl GraphLayout {
    pub const ALL: [(GraphLayout, Icon, &'static str); 7] = [
        (GraphLayout::Auto, Icon::Fit, "Fit every open graph"),
        (GraphLayout::Grid(1, 1), Icon::LayoutN1, "One graph"),
        (GraphLayout::Grid(2, 1), Icon::LayoutN2, "Two side by side"),
        (GraphLayout::Grid(2, 2), Icon::LayoutN4, "2 × 2"),
        (GraphLayout::Grid(3, 2), Icon::LayoutN6, "3 × 2"),
        (GraphLayout::Grid(3, 3), Icon::LayoutN9, "3 × 3"),
        (GraphLayout::Tabs, Icon::LayoutTabs, "Tabs: one graph at a time"),
    ];
    /// Columns and rows for `n` graphs.
    pub fn cells(self, n: usize) -> (usize, usize) {
        match self {
            GraphLayout::Grid(c, r) => (c, r),
            GraphLayout::Tabs => (1, 1),
            GraphLayout::Auto => match n {
                0 | 1 => (1, 1),
                2 => (2, 1),
                3 | 4 => (2, 2),
                5 | 6 => (3, 2),
                _ => (3, ((n + 2) / 3).max(1)),
            },
        }
    }
}

impl App {
    /// The graph area (everything right of the populations panel).
    pub(super) fn graph_area(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let ids: Vec<u64> = self.session.windows.iter().map(|w| w.id).filter(|id| !self.ws.detached.contains(id)).collect();
        if self.ws.maxed.is_some_and(|m| !ids.contains(&m)) {
            self.ws.maxed = None;
        }
        // ---- the bar above the graphs: overview, count, layout; or what is shown on every sample
        let across = self.ws.shared.across.is_some();
        let mut leave = false;
        egui::Frame::none().fill(theme::panel_2()).inner_margin(egui::Margin::symmetric(8.0, 3.0)).show(ui, |ui| {
            ui.horizontal(|ui| {
                if across {
                    ui.set_min_height(24.0);
                    leave = self.across_bar(ui);
                    return;
                }
                if ui.selectable_label(self.ws.tab == Tab::Overview, RichText::new("Overview").size(12.5)).on_hover_text("Every sample at a glance").clicked() {
                    self.ws.tab = Tab::Overview;
                }
                let n = ids.len();
                if ui.selectable_label(self.ws.tab != Tab::Overview, RichText::new(format!("Graphs ({n})")).size(12.5)).clicked() {
                    if let Some(&id) = ids.last() {
                        self.ws.tab = Tab::Graph(id);
                    }
                }
                let det = self.ws.detached.len();
                if det > 0 {
                    theme::caption(ui, format!("{det} in their own window"));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    for (l, icon, tip) in GraphLayout::ALL.iter().rev() {
                        if icons::button(ui, *icon, 24.0, self.ws.layout == *l, tip).clicked() {
                            self.ws.layout = *l;
                            self.ws.maxed = None;
                        }
                    }
                    ui.label(RichText::new("Layout").size(11.5).color(theme::muted()));
                });
            });
        });
        theme::rule(ui);
        if leave || across && ids.is_empty() {
            self.toggle_across();
            ui.ctx().request_repaint();
            return;
        }
        if across && self.ws.maxed.is_none() {
            self.across_grid(ui, ctx);
            return;
        }
        if self.ws.tab == Tab::Overview || ids.is_empty() {
            self.overview(ui, ctx);
            return;
        }
        let shown: Vec<u64> = if let Some(m) = self.ws.maxed {
            vec![m]
        } else if self.ws.layout == GraphLayout::Tabs {
            self.tab_strip(ui);
            match self.ws.tab {
                Tab::Graph(id) if ids.contains(&id) => vec![id],
                _ => ids.last().copied().into_iter().collect(),
            }
        } else {
            ids.clone()
        };
        let (cols, rows) = if shown.len() == 1 { (1, 1) } else { self.ws.layout.cells(shown.len()) };
        let area = ui.available_rect_before_wrap();
        let gap = 6.0;
        let pad = 6.0;
        let inner = area.shrink(pad);
        let cell_w = ((inner.width() - gap * (cols as f32 - 1.0)) / cols as f32).max(200.0);
        // fixed grids page through the graphs vertically; Auto always fits
        let fit_rows = if self.ws.layout == GraphLayout::Auto || shown.len() == 1 { rows } else { rows.max(1) };
        let cell_h = ((inner.height() - gap * (fit_rows as f32 - 1.0)) / fit_rows as f32).max(220.0);
        let total_rows = shown.len().div_ceil(cols);
        let content_h = total_rows as f32 * cell_h + (total_rows.saturating_sub(1)) as f32 * gap;
        // Both directions: when the graphs cannot shrink to the width left between the docks they scroll sideways
        // instead of running under the Inspector.
        let content_w = cols as f32 * cell_w + (cols as f32 - 1.0) * gap;
        super::theme::keep_scroll(ui, egui::ScrollArea::both().id_salt("graph_grid").auto_shrink([false, false]), |ui| {
            let origin = ui.cursor().min + Vec2::splat(pad);
            ui.allocate_space(Vec2::new(content_w.max(inner.width()), content_h + pad));
            for (k, id) in shown.iter().enumerate() {
                let (c, r) = (k % cols, k / cols);
                let rect = Rect::from_min_size(origin + Vec2::new(c as f32 * (cell_w + gap), r as f32 * (cell_h + gap)), Vec2::new(cell_w, cell_h));
                if self.ws.explore.reveal_graph == Some(*id) {
                    self.ws.explore.reveal_graph = None;
                    ui.scroll_to_rect(rect, None);
                }
                self.graph_tile(ui, ctx, *id, rect);
            }
        });
        // a header dragged onto another graph's header swaps the two
        if let Some((from, to)) = self.ws.drop.take() {
            let (a, b) = (self.session.windows.iter().position(|w| w.id == from), self.session.windows.iter().position(|w| w.id == to));
            if let (Some(a), Some(b)) = (a, b) {
                self.session.windows.swap(a, b);
                self.status = "Graphs rearranged.".into();
            }
        }
    }

    pub(super) fn graph_tile(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, id: u64, rect: Rect) {
        let Some(w) = self.session.window(id).cloned() else { return };
        let active = self.ws.tab == Tab::Graph(id);
        // a press anywhere in the tile makes it the active graph (before its contents see the click)
        // the layer is asked after the input is let go: inside `ui.input` it would wait for its own lock for ever
        let pressed = ui.input(|i| if i.pointer.any_pressed() { i.pointer.interact_pos() } else { None }).filter(|p| rect.contains(*p));
        if pressed.is_some_and(|p| ui.ctx().layer_id_at(p).is_none_or(|l| l == ui.layer_id())) && !active {
            self.ws.tab = Tab::Graph(id);
        }
        let p = ui.painter();
        p.rect_filled(rect, 5.0, theme::panel_2());
        let head_h = 28.0;
        let head = Rect::from_min_size(rect.min, Vec2::new(rect.width(), head_h));
        // The header's drag / double-click area is registered BEFORE the header's buttons: egui gives the pointer to
        // the widget added last, so registered after them it took every click and hover from close and maximise.
        let head_resp = ui.interact(head, egui::Id::new(("tile_drag", id)), Sense::click_and_drag());
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(head.shrink2(Vec2::new(6.0, 2.0))).layout(Layout::left_to_right(Align::Center)).id_salt(("tile_head", id)));
        child.set_clip_rect(head.intersect(ui.clip_rect()));
        self.tile_header(&mut child, id, &w);
        let body = Rect::from_min_max(egui::pos2(rect.left() + 1.0, head.bottom()), egui::pos2(rect.right() - 1.0, rect.bottom() - 1.0));
        let mut gui = ui.new_child(egui::UiBuilder::new().max_rect(body).id_salt(("tile_body", id)));
        gui.set_clip_rect(body.intersect(ui.clip_rect()));
        // an Image Wall (plan I2) is drawn instead of the plot; the plot itself is left as it was
        if self.is_image_wall(id) {
            self.image_wall_view(&mut gui, ctx, id);
        } else {
            self.graph_view(&mut gui, ctx, id, false);
        }
        // header drag: swap with the graph it is dropped on
        if head_resp.double_clicked() {
            self.ws.maxed = if self.ws.maxed == Some(id) { None } else { Some(id) };
        }
        if head_resp.drag_started() {
            self.ws.dragging = Some(id);
        }
        if let Some(from) = self.ws.dragging {
            if from != id && ui.input(|i| i.pointer.hover_pos()).is_some_and(|p| rect.contains(p)) {
                ui.painter().rect_stroke(rect, 5.0, Stroke::new(2.0_f32, theme::accent()));
                if ui.input(|i| i.pointer.any_released()) {
                    self.ws.drop = Some((from, id));
                }
            }
        }
        if head_resp.drag_stopped() {
            self.ws.dragging = None;
        }
        let border = if active { Stroke::new(2.0_f32, theme::accent()) } else { Stroke::new(1.0_f32, theme::line()) };
        ui.painter().rect_stroke(rect, 5.0, border);
    }

    pub(super) fn tile_header(&mut self, ui: &mut egui::Ui, id: u64, w: &crate::session::GraphWindow) {
        let crumbs = self.session.breadcrumb(w.sample, w.node);
        let name = crumbs.last().map(|c| c.0.clone()).unwrap_or_else(|| "All Events".into());
        let count = self.session.count(w.sample, w.node);
        let parent = self.session.tree(w.sample).parent(w.node).ok().flatten();
        let pct = match parent {
            Some(p) => {
                let pc = self.session.count(w.sample, p).max(1);
                format!("{:.1}% of parent", 100.0 * count as f64 / pc as f64)
            }
            None => "100.0% of sample".into(),
        };
        let mut close = false;
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if icons::close_button(ui, "Close this graph").clicked() {
                close = true;
            }
            let maxed = self.ws.maxed == Some(id);
            if self.ws.detached.contains(&id) {
                if icons::button(ui, Icon::Restore, 22.0, false, "Put it back among the graphs").clicked() {
                    self.ws.detached.remove(&id);
                }
            } else if icons::button(ui, if maxed { Icon::Restore } else { Icon::Maximize }, 22.0, false, if maxed { "Restore the layout (Esc)" } else { "Maximise (double-click the header)" }).clicked() {
                self.ws.maxed = if maxed { None } else { Some(id) };
            }
            // Narrow tiles drop "of parent"; every text is cut with "…" at the space left, never drawn over its
            // neighbour, and the whole of it is in the tooltip.
            let pct_short = pct.trim_end_matches(" of parent").trim_end_matches(" of sample").to_string();
            let count_txt = if ui.available_width() < 330.0 { format!("{} · {pct_short}", super::shell::thousands(count)) } else { format!("{} · {pct}", super::shell::thousands(count)) };
            let sample = theme::distinct_names(&self.session.samples().iter().map(|s| s.name.clone()).collect::<Vec<_>>()).swap_remove(w.sample);
            let up: Vec<String> = crumbs.iter().rev().skip(1).map(|c| c.0.clone()).collect::<Vec<_>>().into_iter().rev().collect();
            let path = if up.is_empty() { sample.clone() } else { format!("{sample} · {}", up.join(" ▸ ")) };
            let path = match self.wall_subtitle(id) {
                Some(wall) => format!("{wall} · {path}"),
                None => path,
            };
            let full = format!("{name}\n{}\n{}\n{} events · {pct}", self.session.samples()[w.sample].name, crumbs.iter().map(|c| c.0.as_str()).collect::<Vec<_>>().join(" ▸ "), super::shell::thousands(count));
            if ui.available_width() > 150.0 {
                ui.add(egui::Label::new(RichText::new(count_txt).size(12.0)).truncate()).on_hover_text(&full);
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.add(egui::Label::new(RichText::new(&name).strong().size(12.5)).truncate()).on_hover_text(&full);
                if ui.available_width() < 40.0 {
                    return;
                }
                let r = ui.add(egui::Label::new(RichText::new(path).size(11.5).color(theme::muted())).truncate().sense(Sense::click()));
                if let Some(p) = parent {
                    if r.on_hover_text("Open the parent population").clicked() {
                        if let Err(e) = self.open_tab(w.sample, p) {
                            self.fail(e);
                        }
                    }
                }
            });
        });
        if close {
            self.session.remember_view(id);
            self.session.close_window(id);
        }
    }

    /// The Workstation's part of the toolbar row: the tools of the active graph.
    pub(super) fn ws_tools(&mut self, ui: &mut egui::Ui) {
        let Some(id) = self.active_graph() else {
            ui.label(RichText::new(if self.session.samples().is_empty() { "Load FCS files to begin (File ▸ Load FCS files…, Ctrl+O)." } else { "Double-click a population to open it in a graph." }).color(theme::muted()));
            return;
        };
        self.graph_tools(ui, id, false);
    }

    /// One graph's tools: the toolbar row's for the active tile, and the same icons in a detached window (`own`).
    pub(super) fn graph_tools(&mut self, ui: &mut egui::Ui, id: u64, own: bool) {
        let Some(w) = self.session.window(id).cloned() else { return };
        // What fits: the row never runs under the dock buttons on the right. Parts fold into a More menu from the
        // right end (Axes and Export, then the view tools, the plot type, where new gates go) and the sample
        // picker narrows last. Part widths are measured whenever a part is drawn in the row.
        let key = egui::Id::new(("ws_tool_widths", own));
        // head (sample picker at full width, gate tools, undo), target, kind, view icons, menus
        let mut wd: [f32; 5] = ui.ctx().data(|d| d.get_temp(key)).unwrap_or([700.0, 172.0, 126.0, 144.0, 150.0]);
        let measured = wd;
        const MORE_W: f32 = 70.0;
        const SAMPLE_W: f32 = 200.0;
        // a few points kept free: a part measured a pixel short must not push the last button under the edge
        let avail = ui.available_width() - 6.0;
        let [head, target, kind_w, view_w, menus_w] = wd;
        let (show_target, show_kind, show_view, show_menus) = if avail >= head + target + kind_w + view_w + menus_w {
            (true, true, true, true)
        } else if avail >= head + target + kind_w + view_w + MORE_W {
            (true, true, true, false)
        } else if avail >= head + target + kind_w + MORE_W {
            (true, true, false, false)
        } else if avail >= head + target + MORE_W {
            (true, false, false, false)
        } else {
            (false, false, false, false)
        };
        let sample_w = if show_target { SAMPLE_W } else { (SAMPLE_W - (head + MORE_W - avail)).clamp(110.0, SAMPLE_W) };
        let x = |ui: &egui::Ui| ui.cursor().min.x;
        let x0 = x(ui);
        // sample
        let (prev, next) = (self.step_sample(w.sample, -1), self.step_sample(w.sample, 1));
        if ui.add_enabled_ui(prev.is_some(), |ui| icons::button(ui, Icon::ChevronLeft, 26.0, false, "Previous sample (←)")).inner.clicked() {
            self.hop_sample(id, prev.unwrap());
        }
        let n = self.session.samples().len();
        let mut pick = w.sample;
        // the name is fitted to the picker here: the combo grew to a long name whatever its width was set to, which
        // pushed the row's end (Export) under the edge and made the measured width creep up every frame (S08-1)
        let font = egui::TextStyle::Button.resolve(ui.style());
        let shown = super::theme::elide_middle(ui, &self.session.samples()[w.sample].name, &font, sample_w - 40.0);
        super::theme::combo(("tb_sample", own.then_some(id))).width(sample_w).truncate().selected_text(shown).show_ui(ui, |ui| {
            for i in 0..n {
                let nm = self.session.samples()[i].name.clone();
                ui.selectable_value(&mut pick, i, nm);
            }
        });
        if pick != w.sample {
            self.hop_sample(id, pick);
        }
        if ui.add_enabled_ui(next.is_some(), |ui| icons::button(ui, Icon::ChevronRight, 26.0, false, "Next sample (→)")).inner.clicked() {
            self.hop_sample(id, next.unwrap());
        }
        ui.separator();
        // gate tools
        for (t, icon, key) in [(Tool::Pointer, Icon::Pointer, "N"), (Tool::Polygon, Icon::Polygon, "P"), (Tool::Rectangle, Icon::Rectangle, "R"), (Tool::Ellipse, Icon::Ellipse, "E"), (Tool::Interval, Icon::Interval, "I"), (Tool::Quadrant, Icon::Quadrant, "Q"), (Tool::Wand, Icon::Wand, "W"), (Tool::Lasso, Icon::Lasso, "L")] {
            let usable = w.kind != PlotKind::Histogram || matches!(t, Tool::Interval | Tool::Pointer | Tool::Wand);
            let r = ui.add_enabled_ui(usable, |ui| icons::button(ui, icon, 28.0, w.tool == t, &format!("{} ({key})", t.label()))).inner;
            if r.clicked() {
                if let Some(win) = self.session.window_mut(id) {
                    win.tool = t;
                    win.drawing.cancel();
                }
            }
        }
        ui.separator();
        let undo = ui.add_enabled_ui(self.session.can_undo(w.sample) || self.ws.explore.held_undo(), |ui| icons::button(ui, Icon::Undo, 28.0, false, &format!("{} (Ctrl+Z)\nHold to see how it was.", self.undo_label(w.sample, false)))).inner;
        if self.undo_pressed(&undo, w.sample) {
            self.do_undo(w.sample);
        }
        if ui.add_enabled_ui(self.session.can_redo(w.sample), |ui| icons::button(ui, Icon::Redo, 28.0, false, &format!("{} (Ctrl+Y)", self.undo_label(w.sample, true)))).inner.clicked() {
            self.do_redo(w.sample);
        }
        wd[0] = x(ui) - x0 + (SAMPLE_W - sample_w);
        let fmo = self.session.fmo(&w.x_chan).is_some() || (w.kind != PlotKind::Histogram && self.session.fmo(&w.y_chan).is_some());
        let strip = self.ws.graphs.get(&id).is_some_and(|g| g.strip_open);
        if show_target {
            let x1 = x(ui);
            ui.separator();
            self.share_button(ui);
            wd[1] = x(ui) - x1;
        }
        if show_kind {
            let x1 = x(ui);
            ui.separator();
            let mut kind = w.kind;
            // "Image Wall" is offered once the sample has images linked (plan I2); a plot type leaves the wall
            let wall = self.is_image_wall(id);
            let has_images = self.session.images.link(&self.session.sample(w.sample).name).is_some();
            let mut to_wall = None;
            super::theme::combo(("tb_kind", own.then_some(id))).width(104.0).selected_text(if wall { "Image Wall" } else { w.kind.label() }).show_ui(ui, |ui| {
                for k in PlotKind::ALL {
                    if ui.selectable_label(!wall && kind == k, k.label()).clicked() {
                        kind = k;
                        to_wall = Some(false);
                    }
                }
                if has_images && ui.selectable_label(wall, "Image Wall").on_hover_text("The images of this population's events").clicked() {
                    to_wall = Some(true);
                }
            });
            if let Some(on) = to_wall {
                if let Err(e) = self.set_image_wall(id, on) {
                    self.fail(e);
                }
            }
            if kind != w.kind {
                self.set_plot_kind(id, kind);
            }
            wd[2] = x(ui) - x1;
        }
        if show_view {
            let x1 = x(ui);
            if icons::button(ui, Icon::Fit, 28.0, false, "Fit the view to the population").clicked() {
                self.refit_window(id);
            }
            if icons::button(ui, Icon::Fmo, 28.0, fmo, if fmo { "Clear the FMO reference" } else { "Set this population as the FMO reference" }).clicked() {
                self.toggle_fmo_public(id);
            }
            if icons::button(ui, Icon::Compare, 28.0, strip, "Compare: this population across every sample").clicked() {
                self.set_strip_open(id, !strip);
            }
            if own {
                let on = self.ws.own_options.contains(&id);
                if icons::button(ui, Icon::Options, 28.0, on, "Axes and plot options").clicked() {
                    self.toggle_own_options(id);
                }
            } else if icons::button(ui, Icon::Detach, 28.0, false, "Detach into its own window").clicked() {
                self.ws.detached.insert(id);
            }
            wd[3] = x(ui) - x1;
        }
        if show_menus {
            let x1 = x(ui);
            ui.menu_button("Axes", |ui| self.axes_menu(ui, id, &w));
            ui.menu_button("Export", |ui| self.export_menu(ui, id, &w));
            wd[4] = x(ui) - x1;
        } else {
            if !show_kind {
                ui.separator();
            }
            ui.menu_button("More", |ui| {
                if !show_target {
                    ui.menu_button("Where the gate is shared", |ui| self.share_items(ui));
                }
                if !show_kind {
                    ui.menu_button("Plot type", |ui| {
                        for k in PlotKind::ALL {
                            if ui.selectable_label(w.kind == k, k.label()).clicked() {
                                ui.close_menu();
                                if k != w.kind {
                                    self.set_plot_kind(id, k);
                                }
                            }
                        }
                    });
                }
                if !show_view {
                    if !(show_target && show_kind) {
                        ui.separator();
                    }
                    if ui.button("Fit the view to the population").clicked() {
                        ui.close_menu();
                        self.refit_window(id);
                    }
                    if ui.selectable_label(fmo, "FMO reference").on_hover_text(if fmo { "Clear the FMO reference" } else { "Set this population as the FMO reference" }).clicked() {
                        ui.close_menu();
                        self.toggle_fmo_public(id);
                    }
                    if ui.selectable_label(strip, "Compare across every sample").clicked() {
                        ui.close_menu();
                        self.set_strip_open(id, !strip);
                    }
                    if own {
                        if ui.selectable_label(self.ws.own_options.contains(&id), "Axes and plot options").clicked() {
                            ui.close_menu();
                            self.toggle_own_options(id);
                        }
                    } else if ui.button("Detach into its own window").clicked() {
                        ui.close_menu();
                        self.ws.detached.insert(id);
                    }
                    ui.separator();
                }
                ui.menu_button("Axes", |ui| self.axes_menu(ui, id, &w));
                ui.menu_button("Export", |ui| self.export_menu(ui, id, &w));
            })
            .response
            .on_hover_text("The tools that do not fit in this row");
        }
        ui.ctx().data_mut(|d| d.insert_temp(key, wd));
        // the choice above used the widths of the last frame: when a part grew (a longer group name in the new-gates
        // combo, a longer sample name), this frame overflowed and, with no input to trigger a repaint, stayed cut
        // ("Exp" at 1860 px, S08-1). Lay the row out again with the new widths.
        if wd.iter().zip(&measured).any(|(a, b)| (a - b).abs() > 0.5) {
            ui.ctx().request_repaint();
        }
    }

    fn toggle_own_options(&mut self, id: u64) {
        if !self.ws.own_options.remove(&id) {
            self.ws.own_options.insert(id);
        }
    }

    /// The toolbar's Axes menu: transpose and step through the parameters (also Alt+T and Alt+arrows).
    pub(super) fn axes_menu(&mut self, ui: &mut egui::Ui, id: u64, w: &crate::session::GraphWindow) {
        let hist = w.kind == PlotKind::Histogram;
        if ui.add_enabled(!hist, egui::Button::new("Transpose axes").shortcut_text("Alt+T")).clicked() {
            ui.close_menu();
            self.axis_action(id, true, 0);
        }
        if self.session.sample(w.sample).unmixed && ui.button("Unmixed markers, next pair").on_hover_text("This sample's unmixed markers (Unmix-…): the first two, then the next pair each time").clicked() {
            ui.close_menu();
            self.unmixed_axes(id);
        }
        for (label, key, x, d) in [("Next X parameter", "Alt+→", true, 1), ("Previous X parameter", "Alt+←", true, -1), ("Next Y parameter", "Alt+↓", false, 1), ("Previous Y parameter", "Alt+↑", false, -1)] {
            if ui.add_enabled(x || !hist, egui::Button::new(label).shortcut_text(key)).clicked() {
                ui.close_menu();
                self.axis_action(id, x, d);
            }
        }
    }

    /// The Inspector (right dock): the active graph and its plot options.
    pub(super) fn inspector(&mut self, ui: &mut egui::Ui) {
        let Some(id) = self.active_graph() else {
            egui::Frame::none().inner_margin(10.0).show(ui, |ui| theme::caption(ui, "Click a graph to see its settings here."));
            return;
        };
        let Some(w) = self.session.window(id).cloned() else { return };
        super::theme::keep_scroll(ui, egui::ScrollArea::vertical().id_salt("inspector").auto_shrink([false, false]), |ui| {
            egui::Frame::none().inner_margin(egui::Margin::same(10.0)).show(ui, |ui| {
                if self.is_image_wall(id) {
                    self.wall_inspector(ui, id, &w);
                    return;
                }
                self.route_section(ui, &w);
                self.trust_section(ui, w.sample, w.node);
                self.share_section(ui, &w);
                ui.add_space(6.0);
                theme::section(ui, "Axes");
                self.axes_editor(ui, id);
                ui.add_space(4.0);
                self.axis_ranges(ui, id, &w);
                ui.add_space(6.0);
                self.axis_numbers(ui, id, &w);
                ui.add_space(6.0);
                self.graph_sections(ui, id, &w);
            });
        });
    }

    /// The bottom dock: every population of the current tree as rows, every sample as columns.
    pub(super) fn stats_dock(&mut self, ui: &mut egui::Ui) {
        let n = self.session.samples().len();
        if n == 0 {
            return;
        }
        let si = self.ws.tree_sample.min(n - 1);
        let nodes = self.session.tree(si).self_and_descendants(GateTree::ROOT).unwrap_or_default();
        let paths: Vec<Vec<String>> = nodes.iter().map(|&k| self.session.tree(si).path(k).unwrap_or_default()).collect();
        let mut copy = false;
        egui::Frame::none().inner_margin(egui::Margin::symmetric(10.0, 4.0)).show(ui, |ui| {
            ui.horizontal(|ui| {
                theme::caption(ui, format!("Events and % of parent · the populations of {} in every sample", self.session.samples()[si].name.trim_end_matches(".fcs")));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    copy = icons::button(ui, Icon::Copy, 24.0, false, "Copy the table (tab-separated)").clicked();
                });
            });
        });
        let mut rows: Vec<(String, usize, Vec<Option<(usize, f64)>>)> = Vec::new();
        for path in &paths {
            let refs: Vec<&str> = path.iter().map(String::as_str).collect();
            let mut cells = Vec::with_capacity(n);
            for s in 0..n {
                let node = if refs.is_empty() { Some(GateTree::ROOT) } else { self.session.tree(s).find(&refs) };
                cells.push(node.map(|k| {
                    let c = self.session.count(s, k);
                    let par = self.session.tree(s).parent(k).ok().flatten().map_or(c, |p| self.session.count(s, p));
                    (c, if par > 0 { 100.0 * c as f64 / par as f64 } else { 0.0 })
                }));
            }
            rows.push((path.last().cloned().unwrap_or_else(|| "All Events".into()), path.len(), cells));
        }
        if copy {
            let mut t = String::from("Population");
            for s in self.session.samples() {
                let nm = s.name.trim_end_matches(".fcs");
                t += &format!("\t{nm} events\t{nm} % parent");
            }
            t.push('\n');
            for (p, (name, _, cells)) in paths.iter().zip(&rows) {
                t += &if p.is_empty() { name.clone() } else { p.join(" > ") };
                for c in cells {
                    match c {
                        Some((c, pc)) => t += &format!("\t{c}\t{pc:.2}"),
                        None => t += "\t\t",
                    }
                }
                t.push('\n');
            }
            ui.ctx().copy_text(t);
            self.status = "Statistics table copied (tab-separated).".into();
        }
        let mut open = None;
        super::theme::keep_scroll(ui, egui::ScrollArea::both().id_salt("stats_dock").auto_shrink([false, false]), |ui| {
            egui::Grid::new("stats_dock_grid").striped(true).spacing([16.0, 3.0]).show(ui, |ui| {
                ui.label(RichText::new("Population").size(11.5).color(theme::muted()));
                for s in self.session.samples() {
                    ui.label(RichText::new(s.name.trim_end_matches(".fcs")).size(11.5).color(theme::muted()));
                    ui.label("");
                }
                ui.end_row();
                for (r, (name, depth, cells)) in rows.iter().enumerate() {
                    ui.label(format!("{}{name}", "    ".repeat(*depth)));
                    for (s, c) in cells.iter().enumerate() {
                        match c {
                            Some((c, pc)) => {
                                let cell = |ui: &mut egui::Ui, t: RichText| ui.with_layout(Layout::right_to_left(Align::Center), |ui| ui.add(egui::Label::new(t.monospace()).sense(Sense::click())).on_hover_cursor(egui::CursorIcon::PointingHand).clicked()).inner;
                                let (a, b) = (cell(ui, RichText::new(super::shell::thousands(*c))), cell(ui, RichText::new(format!("{pc:.1}%")).color(theme::muted())));
                                if a || b {
                                    open = Some((r, s));
                                }
                            }
                            None => {
                                ui.label("—");
                                ui.label("");
                            }
                        }
                    }
                    ui.end_row();
                }
            });
        });
        // a number leads to its graph
        if let Some((r, s)) = open {
            let refs: Vec<&str> = paths[r].iter().map(String::as_str).collect();
            if let Some(n) = if refs.is_empty() { Some(GateTree::ROOT) } else { self.session.tree(s).find(&refs) } {
                self.go_to(s, n);
                let text = format!("{} in {}.", self.pop_name(s, n), self.short_sample(s));
                self.say(text);
            }
        }
    }
}

impl App {
    /// The population as the route of gates that leads to it: each step's cells and what it kept of the step before.
    /// A step is also the way there: a click opens its graph.
    fn route_section(&mut self, ui: &mut egui::Ui, w: &crate::session::GraphWindow) {
        let steps: Vec<(String, sf_gating::NodeId)> = self.session.breadcrumb(w.sample, w.node);
        let counts: Vec<usize> = steps.iter().map(|s| self.session.count(w.sample, s.1)).collect();
        let all = counts.first().copied().unwrap_or(0).max(1);
        let last = steps.len().saturating_sub(1);
        theme::caption(ui, self.session.samples()[w.sample].name.trim_end_matches(".fcs").to_string());
        ui.add_space(2.0);
        let width = ui.available_width();
        let mut go = None;
        for (k, (name, node)) in steps.iter().enumerate() {
            let here = k == last;
            let (rect, r) = ui.allocate_exact_size(egui::vec2(width, 24.0), if here { Sense::hover() } else { Sense::click() });
            let share = if k == 0 { None } else { Some(100.0 * counts[k] as f64 / counts[k - 1].max(1) as f64) };
            r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, !here, name));
            let p = ui.painter();
            if !here && (r.hovered() || r.has_focus()) {
                p.rect_filled(rect, 3.0, theme::hover());
            }
            let font = egui::FontId::proportional(if here { 14.0 } else { 12.5 });
            let mono = egui::FontId::monospace(12.0);
            let ink = if here { theme::text() } else { theme::muted() };
            let y = rect.center().y - 2.0;
            let pct = share.map_or(String::new(), |s| format!("{s:.1}%"));
            p.text(egui::pos2(rect.right(), y), egui::Align2::RIGHT_CENTER, pct, mono.clone(), theme::text());
            p.text(egui::pos2(rect.right() - 56.0, y), egui::Align2::RIGHT_CENTER, super::shell::thousands(counts[k]), mono, ink);
            p.text(egui::pos2(rect.left() + 2.0, y), egui::Align2::LEFT_CENTER, theme::elide_middle(ui, name, &font, width - 128.0), font, ink);
            // what is left of all events, drawn to size
            let bar = egui::Rect::from_min_max(egui::pos2(rect.left(), rect.bottom() - 3.0), rect.max);
            p.rect_filled(bar, 1.0, theme::line());
            let mut left = bar;
            left.set_width((bar.width() * (counts[k] as f32 / all as f32)).max(if counts[k] > 0 { 1.0 } else { 0.0 }));
            p.rect_filled(left, 1.0, if here { theme::accent() } else { theme::muted() });
            let of_all = 100.0 * counts[k] as f64 / all as f64;
            let r = r.on_hover_text(if here { format!("{name}: {of_all:.2}% of all events") } else { format!("{name}: {of_all:.2}% of all events. Click to open its graph.") });
            if !here && r.clicked() {
                go = Some(*node);
            }
        }
        // how precisely the numbers are known: exact 95% intervals (Garwood for the count, Clopper-Pearson for the
        // share of the parent)
        ui.add_space(4.0);
        let (events, of_parent) = population_precision(&mut self.session, w.sample, w.node);
        egui::Grid::new("insp").num_columns(2).spacing([10.0, 2.0]).show(ui, |ui| {
            let mut row = |k: &str, v: String, tip: &str| {
                ui.label(RichText::new(k).size(12.0).color(theme::muted()));
                ui.add(egui::Label::new(RichText::new(v).size(12.0)).wrap()).on_hover_text(tip);
                ui.end_row();
            };
            row("Events", events, "95% interval of the count if the tube were run again (exact Poisson, Garwood 1936), and its counting CV.");
            if let Some(p) = of_parent {
                row("% of parent", p, "Exact 95% binomial interval (Clopper-Pearson 1934): how precisely this share is known from this many events.");
                row("% of sample", format!("{:.2}%", 100.0 * counts[last] as f64 / all as f64), "Of all events in the file.");
            }
        });
        if let Some(n) = go {
            if let Err(e) = self.open_tab(w.sample, n) {
                self.fail(e);
            }
        }
    }
}

/// "Can I trust it?" for one gate, and the state of the samples it was worked out for.
pub(super) struct TrustCache {
    key: (usize, Vec<String>, Vec<u64>),
    lines: Vec<(bool, String)>,
}

/// The two questions about a gate's count, answered from `review_gate`'s numbers: (fine, sentence).
pub(crate) fn trust_lines(r: &super::assistant_tools::GateReview, name: &dyn Fn(usize) -> String) -> Vec<(bool, String)> {
    let mut out = Vec::new();
    if r.n_in > 0 {
        let cv = sf_core::ptest::poisson_cv_pct(r.n_in as u64);
        out.push(if cv <= 5.0 {
            (true, format!("Counting error {}.", if cv < 1.0 { "under 1 %".into() } else { format!("{cv:.0} %") }))
        } else {
            (false, format!("Counting error {cv:.0} %. For 5 %, record {:.1} times as many events.", sf_core::ptest::events_for_cv(5.0) / r.n_in as f64))
        });
        let change = r.moved.iter().filter(|m| (m.0.abs() - 0.01).abs() < 1e-9).map(|m| 100.0 * (m.1 - r.pct).abs() / r.pct).fold(0.0, f64::max);
        out.push((change <= 3.0, format!("Moving the edge by 1 % changes the count by {change:.1} %.")));
    }
    let odd: Vec<String> = super::linked::odd_samples(&r.freqs.iter().map(|f| (f.0, f.1)).collect::<Vec<_>>()).into_iter().map(name).collect();
    out.push(match (r.freqs.len(), odd.len()) {
        (0..=2, _) => (true, "Too few samples to compare (3 are needed).".into()),
        (_, 0) => (true, "No sample stands out.".into()),
        (_, 1..=3) => (false, format!("Differs strongly from the other samples: {}.", odd.join(", "))),
        (_, k) => (false, format!("{k} samples differ strongly from the others: {}, ...", odd[..3].join(", "))),
    });
    out
}

impl App {
    fn trust_section(&mut self, ui: &mut egui::Ui, si: usize, node: sf_gating::NodeId) {
        if !matches!(self.session.tree(si).kind(node), Ok(sf_gating::NodeKind::Gate(_))) {
            return;
        }
        let path = self.session.tree(si).path(node).unwrap_or_default();
        let key = (si, path, (0..self.session.samples().len()).map(|s| self.session.version(s)).collect::<Vec<_>>());
        if self.trust.as_ref().map_or(true, |t| t.key != key) {
            let names: Vec<String> = self.session.samples().iter().map(|s| s.name.trim_end_matches(".fcs").to_string()).collect();
            let lines = self.review_report(si, &key.1).map(|r| trust_lines(&r, &|s| names[s].clone())).unwrap_or_default();
            self.trust = Some(TrustCache { key, lines });
        }
        let lines = self.trust.as_ref().map(|t| t.lines.clone()).unwrap_or_default();
        if lines.is_empty() {
            return;
        }
        ui.add_space(6.0);
        theme::section(ui, "Can I trust it?");
        for (fine, text) in lines {
            ui.add(egui::Label::new(RichText::new(text).size(12.0).color(if fine { ui.visuals().text_color() } else { theme::warn() })).wrap());
        }
        if ui.link(RichText::new("Open Gate review").size(12.0)).clicked() {
            self.ws.review_tab = true;
        }
    }

    /// The active graph's axes, edited from the Inspector (a tile has no axis selectors of its own). Changes are
    /// applied exactly as the graph's own selectors apply them.
    pub(super) fn axes_editor(&mut self, ui: &mut egui::Ui, id: u64) {
        let Some(w) = self.session.window(id).cloned() else { return };
        let menu = self.param_menu(w.sample);
        let hist = w.kind == PlotKind::Histogram;
        let (mut nx, mut ny, mut xs, mut ys) = (w.x_chan.clone(), w.y_chan.clone(), w.x_scale.clone(), w.y_scale.clone());
        let (mut changed, mut to_hist) = (false, false);
        ui.label(RichText::new("X").color(theme::muted()));
        changed |= super::graph::axis_controls(ui, ("ix", id), &menu, &mut nx, &mut xs, 230.0, None);
        ui.label(RichText::new(if hist { "Y (a histogram has none; pick a channel for a two-parameter plot)" } else { "Y" }).color(theme::muted()));
        if hist {
            let mut pick = String::new();
            super::theme::combo(("iy_hist", id)).width(230.0).selected_text("Histogram").show_ui(ui, |ui| {
                super::graph::channel_list(ui, &mut pick, &menu.channels, &menu.labels);
            });
            if !pick.is_empty() {
                ys = menu.default_scale(&pick);
                ny = pick;
                changed = true;
                let back = self.ws.graphs.get(&id).and_then(|g| g.last_2d).unwrap_or(PlotKind::Pseudocolor);
                self.set_plot_kind(id, back);
            }
        } else {
            changed |= super::graph::axis_controls(ui, ("iy", id), &menu, &mut ny, &mut ys, 230.0, Some(&mut to_hist));
        }
        if changed {
            if let Some(win) = self.session.window_mut(id) {
                win.x_chan = nx;
                win.y_chan = ny;
                win.x_scale = xs;
                win.y_scale = ys;
                win.drawing.cancel();
            }
            self.refit_window(id);
        }
        if to_hist {
            self.set_plot_kind(id, PlotKind::Histogram);
        }
    }
}

/// The Inspector's precision lines for a population: its count with the exact 95% Poisson interval and counting CV,
/// and (below All Events) its % of parent with the exact 95% binomial interval.
pub(super) fn population_precision(session: &mut crate::session::Session, sample: usize, node: sf_gating::NodeId) -> (String, Option<String>) {
    let n = session.count(sample, node) as u64;
    let (lo, hi) = sf_core::ptest::garwood(n, 0.95);
    let cv = if n > 0 { format!(", CV {:.1}%", sf_core::ptest::poisson_cv_pct(n)) } else { String::new() };
    let t = |v: f64| super::shell::thousands(v.round() as usize);
    let events = format!("{} (95% {}-{}{cv})", super::shell::thousands(n as usize), t(lo), t(hi));
    let parent = session.tree(sample).parent(node).ok().flatten();
    let of_parent = parent.map(|p| {
        let np = session.count(sample, p) as u64;
        if np == 0 {
            return "- (empty parent)".to_string();
        }
        let (a, b) = sf_core::ptest::clopper_pearson(n, np, 0.95);
        format!("{:.2}% (95% {:.2}-{:.2}%)", 100.0 * n as f64 / np as f64, 100.0 * a, 100.0 * b)
    });
    (events, of_parent)
}

#[cfg(test)]
mod precision_tests {
    use super::*;
    use crate::sample::LoadedSample;

    #[test]
    fn the_inspector_gives_exact_intervals_for_the_count_and_the_share() {
        let ev: Vec<f32> = (0..1000).flat_map(|i| [i as f32, 0.0]).collect();
        let mut s = crate::session::Session::new();
        s.add_sample(LoadedSample::synthetic("p.fcs", &["FSC-A", "SSC-A"], vec![262_144.0; 2], ev));
        let w = s.open_population(0, GateTree::ROOT).unwrap();
        let node = s.commit_shape(w, &crate::drawing::Shape::Interval { x0: -0.5, x1: 99.5 }, "Low").unwrap();
        let (events, pct) = population_precision(&mut s, 0, node);
        // scipy: chi2.ppf(0.025, 200)/2 = 81.36, chi2.ppf(0.975, 202)/2 = 121.63; beta.ppf(0.025, 100, 901) = 8.21%, beta.ppf(0.975, 101, 900) = 12.03%
        assert_eq!(events, "100 (95% 81-122, CV 10.0%)");
        assert_eq!(pct.unwrap(), "10.00% (95% 8.21-12.03%)");
        assert!(population_precision(&mut s, 0, GateTree::ROOT).1.is_none());
    }
}
