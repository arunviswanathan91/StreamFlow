//! The Classic look's graph windows: each open graph in a window of its own on the canvas, with its menus, tools, path
//! and axis buttons around the same plot the StreamFLOW look draws, and three folds under it.

use super::classic::shaded;
use super::icons::{self, Icon};
use super::workstation::Tab;
use super::{graph, theme, App};
use crate::density::PlotKind;
use crate::drawing::Tool;
use crate::session::GraphWindow;
use crate::stats_table::Metric;
use eframe::egui::{self, Align, Align2, Color32, FontId, Id, Layout, Pos2, Rect, RichText, Sense, Stroke, Vec2};

const TITLE: f32 = 26.0;
const MENU: f32 = 22.0;
const TOOLS: f32 = 29.0;
const PATH: f32 = 23.0;
/// The axis buttons beside and under the plot.
const AXIS: f32 = 22.0;
const HINT: f32 = 19.0;
const FOLD: f32 = 21.0;
/// Everything but the plot and what the folds hold.
const AROUND: f32 = TITLE + MENU + TOOLS + PATH + AXIS + HINT + 3.0 * FOLD + 2.0;
/// The plot's own margins beside its square (see `graph_canvas`).
const PLOT_X: f32 = 58.0;
const PLOT_Y: f32 = 29.0;
pub(super) const NARROWEST: f32 = 292.0;
/// Everything but the plot and the folds in a window of its own: the system draws the title and the border.
const AROUND_OWN: f32 = AROUND - TITLE - 2.0;
/// Room for the list of channels beside the graph.
const LIST: f32 = 258.0;

const FOLDS: [&str; 3] = ["Options", "Active gate", "Statistics"];

/// One graph window's place. The plot is square, so the width gives the height.
#[derive(Debug, Clone)]
pub struct Win {
    /// From the canvas's corner.
    pub at: Vec2,
    pub width: f32,
    pub open: [bool; 3],
    /// How tall what each fold holds was drawn.
    tall: [f32; 3],
    /// In a window of its own: how much taller the folds and how much wider the channel list made it, and what the
    /// folds asked for.
    grown: Vec2,
    asked: f32,
    /// The size the user gave it, without that; not read from the window for a few frames after a change of size, which
    /// the system carries out later.
    base: Vec2,
    settling: u8,
    /// Place and width before it was made large.
    was: Option<(Vec2, f32)>,
    /// Where it was drawn last, cut to the canvas (for tests).
    pub rect: Rect,
    pub title: Rect,
    pub x_button: Rect,
    pub y_button: Rect,
    pub fold_rects: [Rect; 3],
}

impl Win {
    fn new(at: Vec2, width: f32) -> Win {
        let r = Rect::NOTHING;
        Win { at, width, open: [false; 3], tall: [120.0; 3], grown: Vec2::ZERO, asked: 0.0, base: Vec2::ZERO, settling: 0, was: None, rect: r, title: r, x_button: r, y_button: r, fold_rects: [r; 3] }
    }

    fn plot_height(width: f32) -> f32 {
        width - 2.0 - AXIS - PLOT_X + PLOT_Y
    }
}

/// The width a graph window opens at: two side by side where there is room, never taller than the canvas.
fn start_width(canvas: Vec2) -> f32 {
    let by_height = canvas.y - 12.0 - AROUND + 2.0 + AXIS + PLOT_X - PLOT_Y;
    ((canvas.x - 30.0) / 2.0).clamp(NARROWEST, 384.0).min(by_height.max(NARROWEST))
}

/// The size a graph opens at in a window of its own (without the system's title bar and border).
pub(super) fn own_width(room: Vec2) -> f32 {
    let by_height = room.y - AROUND_OWN + AXIS + PLOT_X - PLOT_Y;
    ((room.x - 16.0) / 2.0).clamp(384.0, 460.0).min(room.x).min(by_height).max(NARROWEST)
}

pub(super) fn own_height(width: f32) -> f32 {
    AROUND_OWN + Win::plot_height(width + 2.0)
}

impl App {
    /// A graph's whole window, when the system draws its title bar: the plot takes the size the window is given. A fold
    /// that opens, or the list of channels, makes the window larger instead of the plot smaller.
    pub(super) fn own_graph_body(&mut self, ctx: &egui::Context, id: u64) {
        let Some(w) = self.session.window(id).cloned() else { return };
        if !ctx.wants_keyboard_input() {
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::W)) {
                self.close_graph(id);
                return;
            }
            self.graph_shortcuts(ctx, id, &w);
        }
        let Some(w) = self.session.window(id).cloned() else { return };
        let mut win = self.ws.classic.wins.get(&id).cloned().unwrap_or_else(|| Win::new(Vec2::ZERO, NARROWEST));
        let screen = ctx.screen_rect();
        let trying = self.ws.shared.trying.as_ref().is_some_and(|t| t.id == id);
        let (large, outer, mon) = ctx.input(|i| (i.viewport().maximized == Some(true) || i.viewport().fullscreen == Some(true), i.viewport().outer_rect, i.viewport().monitor_size));
        let wish: f32 = (0..3).filter(|k| win.open[*k]).map(|k| win.tall[k].min(300.0)).sum();
        if !large {
            if win.settling == 0 || win.base == Vec2::ZERO {
                win.base = screen.size() - win.grown;
            } else {
                win.settling -= 1;
                ctx.request_repaint();
            }
            let mut by = Vec2::new(if trying { LIST } else { 0.0 } - win.grown.x, 0.0);
            if (wish - win.asked).abs() > 0.5 {
                win.asked = wish;
                by.y = wish - win.grown.y;
                // not past the bottom of the monitor it is on
                if let (Some(o), Some(m)) = (outer, mon) {
                    if o.top() >= 0.0 && o.bottom() <= m.y {
                        by.y = by.y.min((m.y - 48.0 - o.bottom()).max(0.0));
                    }
                }
            }
            if by.abs().max_elem() > 0.5 {
                win.grown += by;
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(win.base + win.grown));
                win.settling = 4;
                ctx.request_repaint();
            }
        }
        let list = if trying && screen.width() >= NARROWEST + LIST { LIST } else { 0.0 };
        let area = Rect::from_min_max(screen.min, screen.max - Vec2::new(list, 0.0));
        let room = area.height() - AROUND_OWN;
        let folds = wish.min((room - 190.0).max(0.0));
        let fold_h: [f32; 3] = std::array::from_fn(|k| if win.open[k] { win.tall[k].min(300.0) * folds / wish.max(1.0) } else { 0.0 });
        win.rect = area;
        egui::CentralPanel::default().frame(egui::Frame::none().fill(theme::panel_2())).show(ctx, |ui| {
            self.window_body(ui, ctx, id, &w, &mut win, area.expand(1.0), (room - folds).max(120.0), fold_h, true);
        });
        if self.session.window(id).is_some() {
            self.ws.classic.wins.insert(id, win);
        }
    }

    /// The canvas: the graph windows, or what stands in their place.
    pub(super) fn graph_windows(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let canvas = ui.max_rect();
        self.ws.classic.canvas = canvas;
        if self.ws.shared.across.is_some() {
            let mut leave = false;
            egui::Frame::none().fill(theme::panel_2()).inner_margin(egui::Margin::symmetric(8.0, 3.0)).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.set_min_height(24.0);
                    leave = self.across_bar(ui);
                });
            });
            theme::rule(ui);
            if leave || self.session.windows.is_empty() {
                self.toggle_across();
                ctx.request_repaint();
            } else {
                self.across_grid(ui, ctx);
            }
            return;
        }
        if self.ws.tab != Tab::Overview {
            self.ws.classic.glance = false;
        }
        if self.session.samples().is_empty() || self.classic_glance() {
            self.overview(ui, ctx);
            return;
        }
        let ids: Vec<u64> = self.session.windows.iter().map(|w| w.id).collect();
        self.ws.classic.wins.retain(|k, _| ids.contains(k));
        if ids.is_empty() {
            self.ws.classic.front = None;
            ui.painter().text(canvas.center(), Align2::CENTER_CENTER, "Double-click a sample or a population to open its graph.", FontId::proportional(13.0), theme::muted());
            return;
        }
        if let (Some(id), true) = (self.active_graph(), !ctx.wants_keyboard_input()) {
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::W)) {
                self.close_graph(id);
                ctx.request_repaint();
            } else if let Some(w) = self.session.window(id).cloned() {
                self.graph_shortcuts(ctx, id, &w);
            }
        }
        // a graph made active from outside its window (the table, a key, an agent) comes to the front
        let active = self.active_graph();
        if active.is_some() && active != self.ws.classic.front {
            self.ws.classic.front = active;
            ctx.move_to_top(egui::LayerId::new(egui::Order::Middle, win_id(active.unwrap())));
        }
        self.ws.explore.reveal_graph = None;
        let inside: Vec<u64> = ids.into_iter().filter(|id| !self.graph_is_out(*id)).collect();
        if inside.is_empty() {
            self.own_canvas(ui);
        }
        for id in inside {
            if self.session.window(id).is_some() {
                self.graph_window(ctx, canvas, id);
            }
        }
    }

    /// A free place for a new window: beside the others, then stepped down over them.
    fn free_place(&self, canvas: Vec2, width: f32) -> Vec2 {
        let (tall, gap) = (AROUND + Win::plot_height(width), 6.0);
        let taken: Vec<Rect> = self.ws.classic.wins.values().map(|w| Rect::from_min_size(w.at.to_pos2(), Vec2::new(w.width, AROUND + Win::plot_height(w.width)))).collect();
        let fits = |a: Vec2| {
            let r = Rect::from_min_size(a.to_pos2(), Vec2::new(width, tall));
            r.right() <= canvas.x && r.bottom() <= canvas.y && !taken.iter().any(|t| t.shrink(1.0).intersects(r))
        };
        let mut tries = vec![Vec2::splat(gap)];
        for t in &taken {
            tries.push(Vec2::new(t.right() + gap, t.top()));
            tries.push(Vec2::new(gap, t.bottom() + gap));
        }
        tries.sort_by(|a, b| (a.y, a.x).partial_cmp(&(b.y, b.x)).unwrap_or(std::cmp::Ordering::Equal));
        tries.into_iter().find(|t| fits(*t)).unwrap_or_else(|| Vec2::splat(gap + 26.0 * (taken.len() % 8) as f32))
    }

    /// Every graph window in rows (side by side), or stacked with each title in view.
    pub(super) fn arrange_windows(&mut self, tile: bool) {
        self.leave_across_for_windows();
        self.own.arrange = Some(tile).filter(|_| self.own.native);
        let canvas = self.ws.classic.canvas.size();
        if !canvas.x.is_finite() || canvas.x < NARROWEST {
            return;
        }
        let ids: Vec<u64> = self.session.windows.iter().map(|w| w.id).filter(|id| !self.graph_is_out(*id)).collect();
        if ids.is_empty() {
            return;
        }
        let (n, gap) = (ids.len().max(1), 6.0);
        // the widest windows that all fit without covering one another, else as many columns as the canvas holds
        let most = (((canvas.x - gap) / (NARROWEST + gap)) as usize).max(1);
        let width = |cols: usize| ((canvas.x - gap) / cols as f32 - gap).min(560.0);
        let fits = |cols: usize| n.div_ceil(cols) as f32 * (AROUND + Win::plot_height(width(cols)) + gap) + gap <= canvas.y;
        let cols = (1..=most).find(|&c| fits(c)).unwrap_or(most.min(n));
        for (k, id) in ids.into_iter().enumerate() {
            let (w, at) = if tile {
                let w = width(cols);
                (w, Vec2::new(gap + (k % cols) as f32 * (w + gap), gap + (k / cols) as f32 * (AROUND + Win::plot_height(w) + gap)))
            } else {
                (start_width(canvas), Vec2::splat(gap + 26.0 * (k % 10) as f32))
            };
            let win = self.ws.classic.wins.entry(id).or_insert_with(|| Win::new(at, w));
            (win.at, win.width, win.open, win.was) = (at, w, [false; 3], None);
        }
        self.say(if tile { "Graph windows side by side." } else { "Graph windows stacked." });
    }

    fn leave_across_for_windows(&mut self) {
        if self.ws.shared.across.is_some() {
            self.leave_across();
        }
        self.ws.classic.glance = false;
    }

    pub(super) fn close_graph(&mut self, id: u64) {
        self.stop_trying();
        self.session.remember_view(id);
        self.session.close_window(id);
        if self.ws.tab == Tab::Graph(id) {
            self.ws.tab = self.session.windows.last().map_or(Tab::Overview, |w| Tab::Graph(w.id));
        }
    }

    /// Close every graph window, but one when it is given.
    pub(super) fn close_graphs(&mut self, but: Option<u64>) {
        let ids: Vec<u64> = self.session.windows.iter().map(|w| w.id).filter(|id| Some(*id) != but).collect();
        ids.into_iter().for_each(|id| self.close_graph(id));
    }

    /// The next or previous sample in one graph window, or in every one of them.
    pub(super) fn step_graphs(&mut self, id: u64, dir: i32, all: bool) {
        let mut ws: Vec<(usize, u64)> = self.session.windows.iter().filter(|w| all || w.id == id).map(|w| (w.sample, w.id)).collect();
        // the one furthest ahead goes first, so that none runs into the next one's place
        ws.sort_by_key(|w| w.0 as i64 * -(dir as i64));
        for (s, g) in ws {
            if let Some(to) = self.step_sample(s, dir) {
                self.hop_sample(g, to);
            }
        }
    }

    /// Show another population in this window; one that shows it already comes to the front instead.
    pub(super) fn graph_goes(&mut self, id: u64, s: usize, n: sf_gating::NodeId) {
        self.stop_trying();
        match self.session.window_to(id, s, n) {
            Ok(shown) => {
                if shown == id {
                    self.refit_window(id);
                }
                self.ws.tab = Tab::Graph(shown);
                self.own.raise = Some(super::windows::graph_vid(shown));
                self.session.selected = Some((s, n));
                (self.ws.tree_sample, self.ws.classic.stat, self.ws.classic.reveal) = (s, None, true);
            }
            Err(e) => self.fail(e),
        }
    }

    fn graph_window(&mut self, ctx: &egui::Context, canvas: Rect, id: u64) {
        let Some(w) = self.session.window(id).cloned() else { return };
        if !self.ws.classic.wins.contains_key(&id) {
            let wide = start_width(canvas.size());
            let at = self.free_place(canvas.size(), wide);
            self.ws.classic.wins.insert(id, Win::new(at, wide));
        }
        let mut win = self.ws.classic.wins[&id].clone();
        win.width = win.width.clamp(NARROWEST, (canvas.width()).max(NARROWEST));
        // open folds share what the canvas leaves; when that is little, the plot gives way first
        let n_open = win.open.iter().filter(|o| **o).count() as f32;
        let wish: f32 = (0..3).filter(|k| win.open[*k]).map(|k| win.tall[k].min(300.0)).sum();
        let mut plot_h = Win::plot_height(win.width);
        let spare = canvas.height() - AROUND - plot_h;
        if n_open > 0.0 && spare < wish {
            plot_h = (canvas.height() - AROUND - wish.min(n_open * 170.0)).clamp(190.0_f32.min(plot_h), plot_h);
        }
        let each = if n_open > 0.0 { ((canvas.height() - AROUND - plot_h) / n_open).max(56.0) } else { 0.0 };
        let fold_h: [f32; 3] = std::array::from_fn(|k| if win.open[k] { win.tall[k].min(each.max(if wish <= canvas.height() - AROUND - plot_h { 300.0 } else { 0.0 })) } else { 0.0 });
        let size = Vec2::new(win.width, AROUND + plot_h + fold_h.iter().sum::<f32>());
        // kept on the canvas, its title always in reach
        win.at.x = win.at.x.min(canvas.width() - size.x).max(0.0);
        win.at.y = win.at.y.min(canvas.height() - size.y).max(0.0);
        let full = Rect::from_min_size(canvas.min + win.at, size);
        let seen = full.intersect(canvas);
        win.rect = seen;
        let active = self.ws.tab == Tab::Graph(id);
        super::windows::not_a_dialog(ctx, win_id(id));
        let area = egui::Area::new(win_id(id)).order(egui::Order::Middle).fixed_pos(seen.min).constrain(false).fade_in(false).show(ctx, |ui| {
            // only what is seen is claimed: a click beside the canvas is never this window's
            let _ = ui.allocate_exact_size(seen.size(), Sense::hover());
            ui.set_clip_rect(seen.expand(1.0));
            self.window_body(ui, ctx, id, &w, &mut win, full, plot_h, fold_h, active);
        });
        // a press anywhere in it makes it the active graph
        let on = ctx.input(|i| if i.pointer.any_pressed() { i.pointer.interact_pos() } else { None });
        if on.is_some_and(|p| seen.contains(p) && ctx.layer_id_at(p) == Some(area.response.layer_id)) && self.session.window(id).is_some() && !active {
            self.ws.tab = Tab::Graph(id);
            self.ws.classic.front = Some(id);
        }
        if self.session.window(id).is_some() {
            self.ws.classic.wins.insert(id, win);
        } else {
            self.ws.classic.wins.remove(&id);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn window_body(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, id: u64, w: &GraphWindow, win: &mut Win, full: Rect, plot_h: f32, fold_h: [f32; 3], active: bool) {
        ui.painter().rect_filled(full, 2.0, theme::panel_2());
        let inner = full.shrink(1.0);
        let mut y = inner.top();
        let mut band = |h: f32| {
            let r = Rect::from_min_size(Pos2::new(inner.left(), y), Vec2::new(inner.width(), h));
            y += h;
            r
        };
        let own = self.own.here != egui::ViewportId::ROOT;
        if !own {
            let title = band(TITLE);
            win.title = title;
            self.window_title(ui, id, w, win, title, active);
        }
        let menu = band(MENU);
        let mut row = row_in(ui, menu, 4.0, ("menu", id));
        flat(&mut row);
        self.window_menus(&mut row, id, w, win);
        let tools = band(TOOLS);
        line_under(ui, menu);
        let mut row = row_in(ui, tools, 4.0, ("tools", id));
        self.window_tools(&mut row, id, w);
        line_under(ui, tools);
        let path = band(PATH);
        let mut row = row_in(ui, path, 5.0, ("path", id));
        flat(&mut row);
        self.window_path(&mut row, id, w);
        line_under(ui, path);
        // ---- the plot with its axis buttons
        let mut plot = band(plot_h);
        // in a window wider than the square plot needs, the plot stands in the middle
        let spare = (plot.width() - AXIS - PLOT_X - (plot_h - PLOT_Y)) / 2.0;
        if own && spare > 1.0 && !self.is_image_wall(id) {
            plot = plot.shrink2(Vec2::new(spare, 0.0));
        }
        let left = Rect::from_min_max(plot.min, Pos2::new(plot.left() + AXIS, plot.bottom()));
        let body = Rect::from_min_max(left.right_top(), plot.max);
        let mut gui = ui.new_child(egui::UiBuilder::new().max_rect(body).id_salt(("plot", id)).layout(Layout::top_down(Align::Min)));
        gui.set_clip_rect(body.intersect(ui.clip_rect()));
        let wall = self.is_image_wall(id);
        if wall {
            self.image_wall_view(&mut gui, ctx, id);
        } else {
            self.ws.graphs.entry(id).or_default().bare = true;
            self.graph_canvas(&mut gui, ctx, id);
        }
        let below = Rect::from_x_y_ranges(plot.x_range(), band(AXIS).y_range());
        if wall {
            ui.painter().text(below.center(), Align2::CENTER_CENTER, "Images of this population's cells", FontId::proportional(11.5), theme::muted());
        } else {
            self.axis_buttons(ui, id, w, win, left, below);
        }
        // ---- what to do now, or how many cells are being drawn round
        let hint = band(HINT);
        let live = self.session.window(id).cloned().and_then(|w| self.live_count(id, &w));
        let text = match live {
            Some((n, pct, about)) => format!("{}{} cells inside · {pct:.1} %", if about { "≈ " } else { "" }, super::shell::thousands(n)),
            None => hint_of(w.tool).to_string(),
        };
        let font = FontId::proportional(11.0);
        let text = theme::elide_middle(ui, &text, &font, hint.width() - 12.0);
        ui.painter().text(Pos2::new(hint.left() + 6.0, hint.center().y), Align2::LEFT_CENTER, text, font, theme::muted());
        // ---- folds
        for k in 0..3 {
            let head = band(FOLD);
            win.fold_rects[k] = head;
            self.fold_head(ui, id, w, win, head, k);
            if fold_h[k] > 0.0 {
                let r = band(fold_h[k]);
                let mut u = ui.new_child(egui::UiBuilder::new().max_rect(r).id_salt(("fold", id, k)).layout(Layout::top_down(Align::Min)));
                u.set_clip_rect(r.intersect(ui.clip_rect()));
                let out = egui::ScrollArea::vertical().id_salt(("fold", id, k)).auto_shrink([false, false]).max_height(r.height()).show(&mut u, |ui| {
                    egui::Frame::none().inner_margin(egui::Margin::symmetric(9.0, 6.0)).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        match k {
                            0 => self.fold_options(ui, id),
                            1 => self.fold_gate(ui, id),
                            _ => self.fold_stats(ui, id),
                        }
                    });
                });
                if (out.content_size.y - win.tall[k]).abs() > 0.5 {
                    win.tall[k] = out.content_size.y;
                    ctx.request_repaint();
                }
            }
        }
        if own {
            return;
        }
        // ---- the corner that makes it larger
        let corner = Rect::from_min_max(full.right_bottom() - Vec2::splat(14.0), full.right_bottom());
        let r = ui.interact(corner, Id::new(("classic_size", id)), Sense::drag());
        if r.dragged() {
            if let Some(p) = r.interact_pointer_pos() {
                win.width = (p.x - full.left()).max(win.width + (p.y - full.bottom()).max(0.0)).clamp(NARROWEST, self.ws.classic.canvas.width() - win.at.x);
                win.was = None;
            }
        }
        let ink = if r.hovered() || r.dragged() { theme::text() } else { theme::faint() };
        for d in [4.0, 7.5, 11.0] {
            ui.painter().line_segment([full.right_bottom() - Vec2::new(d, 2.0), full.right_bottom() - Vec2::new(2.0, d)], Stroke::new(1.0_f32, ink));
        }
        r.on_hover_cursor(egui::CursorIcon::ResizeNwSe);
        ui.painter().rect_stroke(full.shrink(0.5), 2.0, Stroke::new(1.0_f32, if active { theme::accent() } else { theme::line() }));
    }

    fn window_title(&mut self, ui: &mut egui::Ui, id: u64, w: &GraphWindow, win: &mut Win, r: Rect, active: bool) {
        if active {
            shaded(ui.painter(), r, theme::panel_2(), theme::accent_dim());
        } else {
            ui.painter().rect_filled(r, 0.0, theme::ribbon_low());
        }
        line_under(ui, r);
        // the drag area comes before the buttons: egui gives the pointer to the widget added last
        let drag = ui.interact(r, Id::new(("classic_title", id)), Sense::click_and_drag());
        let name = self.pop_name(w.sample, w.node);
        drag.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, format!("{} · {name}", self.short_sample(w.sample))));
        if drag.dragged() {
            win.at += drag.drag_delta();
            win.was = None;
        }
        let mut large = drag.double_clicked();
        let mut row = ui.new_child(egui::UiBuilder::new().max_rect(r.shrink2(Vec2::new(3.0, 1.0))).layout(Layout::right_to_left(Align::Center)).id_salt(("title", id)));
        row.set_clip_rect(r.intersect(ui.clip_rect()));
        row.spacing_mut().item_spacing.x = 1.0;
        let close = icons::button(&mut row, Icon::Close, 21.0, false, "Close this graph (Ctrl+W)").clicked();
        large |= icons::button(&mut row, if win.was.is_some() { Icon::Restore } else { Icon::Maximize }, 21.0, false, if win.was.is_some() { "Back to its size" } else { "Make it large (or double-click the title)" }).clicked();
        let room = row.available_rect_before_wrap();
        icons::paint(ui.painter(), Rect::from_center_size(Pos2::new(r.left() + 14.0, r.center().y), Vec2::splat(14.0)), if w.kind == PlotKind::Histogram { Icon::Interval } else { Icon::Axes }, theme::accent());
        let bold = if active { theme::bold(ui.ctx(), 12.5) } else { FontId::proportional(12.5) };
        let (x0, x1) = (r.left() + 26.0, room.right() - 4.0);
        let font = FontId::proportional(12.0);
        // the sample's name gives way first to a short population name, never below half the bar
        let wide = ui.painter().layout_no_wrap(format!("  {name}"), font.clone(), theme::text()).size().x;
        let sample = theme::elide_middle(ui, &self.sample_in_table(w.sample), &bold, (x1 - x0 - wide).max((x1 - x0) * 0.5));
        let a = ui.painter().text(Pos2::new(x0, r.center().y), Align2::LEFT_CENTER, sample, bold, theme::text());
        let pop = theme::elide_middle(ui, &format!("  {name}"), &font, x1 - a.right());
        ui.painter().text(Pos2::new(a.right(), r.center().y), Align2::LEFT_CENTER, pop, font, theme::muted());
        if large {
            match win.was.take() {
                Some((at, width)) => (win.at, win.width) = (at, width),
                None => {
                    let c = self.ws.classic.canvas.size();
                    win.was = Some((win.at, win.width));
                    (win.at, win.width) = (Vec2::ZERO, (c.y - AROUND + 2.0 + AXIS + PLOT_X - PLOT_Y).clamp(NARROWEST, c.x.max(NARROWEST)));
                }
            }
        }
        if close {
            self.close_graph(id);
        }
    }

    fn window_menus(&mut self, ui: &mut egui::Ui, id: u64, w: &GraphWindow, win: &mut Win) {
        let (s, n) = (w.sample, w.node);
        let press = |ui: &mut egui::Ui, on: bool, text: &str, key: &str| {
            let hit = ui.add_enabled(on, egui::Button::new(text).shortcut_text(theme::keys(key)).min_size(Vec2::new(200.0, 0.0))).clicked();
            if hit {
                ui.close_menu();
            }
            hit
        };
        ui.menu_button("File", |ui| {
            if press(ui, true, "Another window like this", "") {
                self.graph_twin(id);
            }
            ui.separator();
            self.export_menu(ui, id, w);
            ui.separator();
            if self.own.native {
                let out = self.graph_is_out(id);
                if press(ui, true, if out { "Put it in the main window" } else { "In a window of its own" }, "") {
                    if out {
                        self.put_graph_in(id);
                    } else {
                        self.ws.detached.insert(id);
                    }
                }
            }
            if press(ui, true, "Close", "Ctrl+W") {
                self.close_graph(id);
            }
            if press(ui, self.session.windows.len() > 1, "Close the others", "") {
                self.close_graphs(Some(id));
            }
        });
        ui.menu_button("Edit", |ui| {
            if press(ui, self.session.can_undo(s), &self.undo_label(s, false), "Ctrl+Z") {
                self.do_undo(s);
            }
            if press(ui, self.session.can_redo(s), &self.undo_label(s, true), "Ctrl+Y") {
                self.do_redo(s);
            }
            ui.separator();
            let gate = self.window_gate(w);
            if press(ui, gate.is_some(), "Copy gate", "Ctrl+C") {
                self.gate_copy(s, gate.unwrap());
            }
            if press(ui, self.ws.gate_clip.is_some(), "Paste gate", "Ctrl+V") {
                self.gate_paste(s, n);
            }
            if press(ui, gate.is_some(), "Delete gate", "Del") {
                self.gate_delete(s, gate.unwrap());
            }
            ui.separator();
            ui.menu_button("Gate tools", |ui| self.gate_tools_menu(ui, id));
            if press(ui, true, "Add statistics…", "") {
                self.add_stat_dialog(s, n);
            }
        });
        ui.menu_button("Graph", |ui| {
            let wall = self.is_image_wall(id);
            let mut to = None;
            for k in PlotKind::ALL {
                if ui.radio(!wall && w.kind == k, k.label()).clicked() {
                    ui.close_menu();
                    to = Some(Some(k));
                }
            }
            if self.session.images.link(&self.session.sample(s).name).is_some() && ui.radio(wall, "Images of the cells").clicked() {
                ui.close_menu();
                to = Some(None);
            }
            if let Some(k) = to {
                if let Err(e) = self.set_image_wall(id, k.is_none()) {
                    self.fail(e);
                }
                if let Some(k) = k.filter(|k| *k != w.kind) {
                    self.set_plot_kind(id, k);
                }
            }
            ui.separator();
            self.axes_menu(ui, id, w);
            ui.separator();
            if press(ui, true, "Fit the view to the cells", "") {
                self.refit_window(id);
            }
        });
        ui.menu_button("Display", |ui| {
            let g = self.ws.graphs.entry(id).or_default();
            ui.checkbox(&mut g.style.labels, "Gate names");
            ui.checkbox(&mut g.style.freqs, "Percentages");
            ui.checkbox(&mut g.style.medians, "Medians");
            ui.checkbox(&mut g.style.fill, "Tint the gates");
            ui.checkbox(&mut g.style.fmo, "FMO lines");
            ui.separator();
            let fmo = self.session.fmo(&w.x_chan).is_some() || (w.kind != PlotKind::Histogram && self.session.fmo(&w.y_chan).is_some());
            if press(ui, true, if fmo { "Clear the FMO reference" } else { "Use this as the FMO reference" }, "") {
                self.toggle_fmo_public(id);
            }
            if press(ui, true, "Every option…", "") {
                win.open[0] = true;
            }
        });
        ui.menu_button("Go", |ui| {
            let (prev, next) = (self.step_sample(s, -1), self.step_sample(s, 1));
            if press(ui, prev.is_some(), "Previous sample", "←") {
                self.step_graphs(id, -1, false);
            }
            if press(ui, next.is_some(), "Next sample", "→") {
                self.step_graphs(id, 1, false);
            }
            if press(ui, true, "Every sample, one graph each", "A") {
                self.ws.tab = Tab::Graph(id);
                self.toggle_across();
            }
            ui.separator();
            let up = self.session.tree(s).parent(n).ok().flatten();
            if press(ui, up.is_some(), "Up to the parent", "") {
                self.graph_goes(id, s, up.unwrap());
            }
            let kids = self.session.tree(s).children(n).map(|c| c.to_vec()).unwrap_or_default();
            for k in kids {
                let name = self.pop_name(s, k);
                if press(ui, true, &format!("Into {name}"), "") {
                    self.graph_goes(id, s, k);
                }
            }
        });
    }

    /// A sample's name as the table writes it: without what every sample's name shares.
    pub(super) fn sample_in_table(&self, s: usize) -> String {
        theme::distinct_names(&self.session.samples().iter().map(|s| s.name.clone()).collect::<Vec<_>>()).swap_remove(s)
    }

    /// The selected gate, when it lies directly below what this window shows.
    fn window_gate(&self, w: &GraphWindow) -> Option<sf_gating::NodeId> {
        self.session.selected.filter(|&(s, n)| s == w.sample && self.session.tree(s).is_alive(n) && self.session.tree(s).parent(n).ok().flatten() == Some(w.node)).map(|x| x.1)
    }

    /// Another window on the same cells, to look at them on other axes.
    pub(super) fn graph_twin(&mut self, id: u64) {
        let Some(w) = self.session.window(id).cloned() else { return };
        let new = self.session.open_window_like(&w);
        self.ws.tab = Tab::Graph(new);
        self.own.raise = Some(super::windows::graph_vid(new));
        self.say("A second window on the same cells. Choose other channels for it on its axis buttons.");
    }

    fn window_tools(&mut self, ui: &mut egui::Ui, id: u64, w: &GraphWindow) {
        ui.spacing_mut().item_spacing.x = 1.0;
        for (t, icon, key) in [(Tool::Pointer, Icon::Pointer, "N"), (Tool::Polygon, Icon::Polygon, "P"), (Tool::Rectangle, Icon::Rectangle, "R"), (Tool::Ellipse, Icon::Ellipse, "E"), (Tool::Interval, Icon::Interval, "I"), (Tool::Quadrant, Icon::Quadrant, "Q"), (Tool::Wand, Icon::Wand, "W"), (Tool::Lasso, Icon::Lasso, "L")] {
            let usable = w.kind != PlotKind::Histogram || matches!(t, Tool::Interval | Tool::Pointer | Tool::Wand);
            if ui.add_enabled_ui(usable, |ui| icons::button(ui, icon, 24.0, w.tool == t, &format!("{} ({key})", t.label()))).inner.clicked() {
                self.set_tool(id, t);
            }
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let all = ui.input(|i| i.modifiers.shift);
            let (prev, next) = (self.step_sample(w.sample, -1), self.step_sample(w.sample, 1));
            if ui.add_enabled_ui(next.is_some() || all, |ui| icons::button(ui, Icon::ChevronRight, 23.0, false, "Next sample (→)\nWith Shift: in every graph window")).inner.clicked() {
                self.step_graphs(id, 1, all);
            }
            if ui.add_enabled_ui(prev.is_some() || all, |ui| icons::button(ui, Icon::ChevronLeft, 23.0, false, "Previous sample (←)\nWith Shift: in every graph window")).inner.clicked() {
                self.step_graphs(id, -1, all);
            }
            if ui.available_width() > 24.0 && icons::button(ui, Icon::Fit, 23.0, false, "Fit the view to the cells").clicked() {
                self.refit_window(id);
            }
        });
    }

    fn window_path(&mut self, ui: &mut egui::Ui, id: u64, w: &GraphWindow) {
        ui.spacing_mut().item_spacing.x = 0.0;
        let crumbs = self.session.breadcrumb(w.sample, w.node);
        let font = FontId::proportional(12.0);
        let sample = theme::elide_middle(ui, &self.sample_in_table(w.sample), &font, (ui.available_width() * 0.36).max(70.0));
        let mut to = None;
        ui.menu_button(RichText::new(sample).size(12.0), |ui| {
            egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                for s in self.group_samples() {
                    if ui.radio(s == w.sample, self.short_sample(s)).clicked() {
                        ui.close_menu();
                        to = Some(s);
                    }
                }
            });
        })
        .response
        .on_hover_text("Show another sample of the chosen group here");
        // the last steps that fit; those left out are in the menu before them
        let wide = |ui: &egui::Ui, t: &str| ui.painter().layout_no_wrap(t.to_string(), font.clone(), theme::text()).size().x.min(150.0) + 12.0 + 11.0;
        let (mut room, mut first) = (ui.available_width() - 24.0, crumbs.len());
        while first > 0 {
            let need = wide(ui, &crumbs[first - 1].0);
            if need > room && first < crumbs.len() {
                break;
            }
            room -= need;
            first -= 1;
        }
        let mut go = None;
        if first > 0 {
            ui.menu_button(RichText::new("…").size(12.0), |ui| {
                for c in &crumbs[..first] {
                    if ui.button(&c.0).clicked() {
                        ui.close_menu();
                        go = Some(c.1);
                    }
                }
            });
        }
        for (name, n) in &crumbs[first..] {
            let (r, _) = ui.allocate_exact_size(Vec2::new(11.0, 16.0), Sense::hover());
            icons::paint(ui.painter(), Rect::from_center_size(r.center(), Vec2::splat(9.0)), Icon::ChevronRight, theme::faint());
            let here = *n == w.node;
            let shown = theme::elide_middle(ui, name, &font, 150.0_f32.min((ui.available_width() - 12.0).max(24.0)));
            let text = RichText::new(shown).size(12.0).color(if here { theme::text() } else { theme::muted() });
            if ui.add(egui::Button::new(text)).on_hover_text(if here { name.clone() } else { format!("Show {name} in this window") }).clicked() && !here {
                go = Some(*n);
            }
        }
        if let Some(n) = go {
            self.graph_goes(id, w.sample, n);
        }
        if let Some(s) = to.filter(|s| *s != w.sample) {
            self.hop_sample(id, s);
        }
    }

    /// The channel of each axis as a button, its scale beside it, and a second window at the corner.
    fn axis_buttons(&mut self, ui: &mut egui::Ui, id: u64, w: &GraphWindow, win: &mut Win, left: Rect, below: Rect) {
        let hist = w.kind == PlotKind::Histogram;
        let font = FontId::proportional(11.5);
        for x_axis in [false, true] {
            let whole = if x_axis { Rect::from_min_max(Pos2::new(left.right() + 1.0, below.top()), below.max) } else { left }.shrink(1.5);
            let (label, scale) = if x_axis {
                whole.split_left_right_at_x(whole.right() - 24.0)
            } else {
                let (a, b) = whole.split_top_bottom_at_y(whole.top() + 26.0);
                (b, a)
            };
            let scale = if x_axis { Rect::from_min_max(scale.min + Vec2::new(2.0, 0.0), scale.max) } else { Rect::from_min_max(scale.min, scale.max - Vec2::new(0.0, 2.0)) };
            let chan = if x_axis { &w.x_chan } else { &w.y_chan };
            let text = if hist && !x_axis { "Cells".to_string() } else { self.session.channel_label(chan) };
            let resp = ui.interact(label, Id::new(("classic_axis", id, x_axis)), Sense::click());
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &text));
            button_face(ui, label, &resp);
            let shown = theme::elide_middle(ui, &text, &font, if x_axis { label.width() } else { label.height() } - 8.0);
            let g = ui.painter().layout_no_wrap(shown, font.clone(), theme::text());
            let half = g.size() / 2.0;
            if x_axis {
                ui.painter().galley(label.center() - half, g, theme::text());
                win.x_button = label;
            } else {
                let at = Pos2::new(label.center().x - half.y, label.center().y + half.x);
                ui.painter().add(egui::epaint::TextShape::new(at, g, theme::text()).with_angle(-std::f32::consts::FRAC_PI_2));
                win.y_button = label;
            }
            if resp.on_hover_text(format!("{text}\nChoose the channel of this axis")).clicked() {
                self.try_channels(id, x_axis, label);
            }
            if hist && !x_axis {
                continue;
            }
            // ---- its scale
            let menu = self.param_menu(w.sample);
            let range = menu.range(chan);
            let was = if x_axis { w.x_scale.clone() } else { w.y_scale.clone() };
            let mut now = was.clone();
            let mut u = ui.new_child(egui::UiBuilder::new().max_rect(scale).id_salt(("scale", id, x_axis)).layout(Layout::centered_and_justified(egui::Direction::TopDown)));
            u.spacing_mut().button_padding = Vec2::ZERO;
            u.spacing_mut().interact_size = Vec2::ZERO;
            u.set_clip_rect(scale.expand(1.0).intersect(ui.clip_rect()));
            shaded(ui.painter(), scale, theme::panel_2(), theme::ribbon_low());
            (u.visuals_mut().widgets.inactive.weak_bg_fill, u.visuals_mut().widgets.inactive.bg_stroke) = (Color32::TRANSPARENT, Stroke::new(1.0_f32, theme::line()));
            u.menu_button(RichText::new("T").size(11.5), |ui| {
                ui.set_min_width(180.0);
                graph::scale_choices(ui, &mut now, range);
                ui.separator();
                graph::scale_params(ui, &mut now);
            })
            .response
            .on_hover_text("The scale of this axis and its settings");
            if now != was {
                if let Some(g) = self.session.window_mut(id) {
                    *(if x_axis { &mut g.x_scale } else { &mut g.y_scale }) = now;
                    g.drawing.cancel();
                }
                self.refit_window(id);
            }
        }
        let twin = Rect::from_min_max(Pos2::new(left.left(), below.top()), Pos2::new(left.right(), below.bottom())).shrink(1.5);
        let r = ui.interact(twin, Id::new(("classic_twin", id)), Sense::click());
        r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "Another window like this"));
        button_face(ui, twin, &r);
        icons::paint(ui.painter(), Rect::from_center_size(twin.center(), Vec2::splat(12.0)), Icon::Copy, theme::accent());
        if r.on_hover_text("Another window on the same cells, for other channels").clicked() {
            self.graph_twin(id);
        }
    }

    // ---- folds ---------------------------------------------------------------------------------------------------

    fn fold_head(&mut self, ui: &mut egui::Ui, id: u64, w: &GraphWindow, win: &mut Win, r: Rect, k: usize) {
        let resp = ui.interact(r, Id::new(("classic_fold", id, k)), Sense::click());
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, FOLDS[k]));
        shaded(ui.painter(), r, if resp.hovered() { theme::hover() } else { theme::panel_2() }, theme::ribbon_low());
        ui.painter().line_segment([r.left_top(), r.right_top()], Stroke::new(1.0_f32, theme::line()));
        let mid = r.center().y;
        icons::paint(ui.painter(), Rect::from_center_size(Pos2::new(r.left() + 12.0, mid), Vec2::splat(10.0)), if win.open[k] { Icon::ChevronDown } else { Icon::ChevronRight }, theme::muted());
        let a = ui.painter().text(Pos2::new(r.left() + 22.0, mid), Align2::LEFT_CENTER, FOLDS[k], theme::bold(ui.ctx(), 11.5), theme::text());
        let share = |app: &mut App, n| {
            let c = app.session.count(w.sample, n);
            let p = app.session.tree(w.sample).parent(n).ok().flatten().map(|p| app.session.count(w.sample, p));
            (c, p.map(|p| 100.0 * c as f64 / p.max(1) as f64))
        };
        let text = match k {
            0 => w.kind.label().to_string(),
            1 => match self.window_gate(w) {
                Some(g) => format!("{} · {:.1} %", self.pop_name(w.sample, g), share(self, g).1.unwrap_or(100.0)),
                None => "click a gate".to_string(),
            },
            _ => {
                let (c, pct) = share(self, w.node);
                format!("{} cells{}", super::shell::thousands(c), pct.map_or(String::new(), |p| format!(" · {p:.1} %")))
            }
        };
        let font = FontId::proportional(11.5);
        let text = theme::elide_middle(ui, &text, &font, r.right() - a.right() - 24.0);
        ui.painter().text(Pos2::new(r.right() - 10.0, mid), Align2::RIGHT_CENTER, text, font, theme::muted());
        if resp.clicked() {
            win.open[k] = !win.open[k];
            // on a low canvas one fold at a time, so that none runs off its edge
            let n = win.open.iter().filter(|o| **o).count() as f32;
            if win.open[k] && self.own.here == egui::ViewportId::ROOT && self.ws.classic.canvas.height() - AROUND - 190.0 < 110.0 * n {
                win.open = std::array::from_fn(|i| i == k);
            }
        }
    }

    fn fold_options(&mut self, ui: &mut egui::Ui, id: u64) {
        let Some(w) = self.session.window(id).cloned() else { return };
        self.axis_ranges(ui, id, &w);
        ui.add_space(4.0);
        self.graph_sections(ui, id, &w);
    }

    fn fold_gate(&mut self, ui: &mut egui::Ui, id: u64) {
        let Some(w) = self.session.window(id).cloned() else { return };
        let Some(n) = self.window_gate(&w) else {
            theme::caption(ui, "Click a gate in the graph to choose it, then drag it to move it.");
            return;
        };
        let s = w.sample;
        ui.horizontal_wrapped(|ui| {
            if ui.button("Open its cells").clicked() {
                if let Err(e) = self.open_tab(s, n) {
                    self.fail(e);
                }
            }
            if ui.button("Look inside here").on_hover_text("Its cells in this window").clicked() {
                self.graph_goes(id, s, n);
            }
            if ui.button("Rename").clicked() {
                self.start_rename(s, n);
            }
            if ui.button("Copy").clicked() {
                self.gate_copy(s, n);
            }
            if ui.button("Cells outside it").on_hover_text("A population of everything the gate leaves out").clicked() {
                self.gate_exclusion(s, n);
            }
            ui.menu_button("Share with", |ui| self.apply_group_menu(ui, s, n));
            let own = self.ws.gate_colors.get(&(s, n)).copied();
            let mut c = own.unwrap_or([0x17, 0x19, 0x1C]);
            if ui.color_edit_button_srgb(&mut c).on_hover_text("Colour of the gate").changed() {
                self.gate_set_color(s, n, Some(c));
            }
            if own.is_some() && ui.button("No colour").clicked() {
                self.gate_set_color(s, n, None);
            }
            if ui.button(RichText::new("Delete").color(theme::GATE_RED)).clicked() {
                self.gate_delete(s, n);
            }
        });
        if !self.session.tree(s).is_alive(n) {
            return;
        }
        let (words, _) = self.share_words(s, n);
        theme::caption(ui, words);
    }

    fn fold_stats(&mut self, ui: &mut egui::Ui, id: u64) {
        let Some(w) = self.session.window(id).cloned() else { return };
        self.axis_numbers(ui, id, &w);
        ui.add_space(4.0);
        theme::caption(ui, "Rows for the samples table, in every sample:");
        let (s, n) = (w.sample, w.node);
        let have = self.session.tree(s).path(n).ok().and_then(|p| self.session.gate_stats.get(&p).cloned()).unwrap_or_default();
        let mut chans = vec![w.x_chan.clone()];
        if w.kind != PlotKind::Histogram && w.y_chan != w.x_chan {
            chans.push(w.y_chan.clone());
        }
        let mut turn = None;
        for c in &chans {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(self.session.channel_label(c)).size(11.5).color(theme::muted()));
                for m in [Metric::Median, Metric::Mean, Metric::Cv] {
                    let mut on = have.iter().any(|x| x.metric == m && x.channel == *c);
                    if ui.checkbox(&mut on, m.label()).clicked() {
                        turn = Some((m, c.clone()));
                    }
                }
            });
        }
        if let Some((m, c)) = turn {
            self.toggle_stat(s, n, m, &c);
        }
        if ui.button("More statistics…").clicked() {
            self.add_stat_dialog(s, n);
        }
    }
}

pub(super) fn win_id(id: u64) -> Id {
    Id::new(("classic_win", id))
}

fn hint_of(t: Tool) -> &'static str {
    match t {
        Tool::Pointer => "Click a gate to choose it, double-click to open its cells",
        Tool::Polygon => "Click the corners, double-click to close",
        Tool::Rectangle => "Drag a rectangle",
        Tool::Ellipse => "Drag an ellipse",
        Tool::Interval => "Drag across the range",
        Tool::Quadrant => "Click where the four quarters meet",
        Tool::Bisector => "Click where to split in two",
        Tool::Wand => "Click in a cloud of cells to gate it",
        Tool::Lasso => "Draw round the cells",
    }
}

fn line_under(ui: &egui::Ui, r: Rect) {
    ui.painter().line_segment([r.left_bottom(), r.right_bottom()], Stroke::new(1.0_f32, theme::line().gamma_multiply(0.7)));
}

fn row_in(ui: &mut egui::Ui, r: Rect, pad: f32, salt: (&str, u64)) -> egui::Ui {
    let mut row = ui.new_child(egui::UiBuilder::new().max_rect(r.shrink2(Vec2::new(pad, 1.0))).layout(Layout::left_to_right(Align::Center)).id_salt(salt));
    row.set_clip_rect(r.intersect(ui.clip_rect()));
    row
}

/// Buttons without a frame until they are pointed at, as in a menu bar.
fn flat(ui: &mut egui::Ui) {
    let v = &mut ui.style_mut().visuals.widgets.inactive;
    (v.weak_bg_fill, v.bg_fill, v.bg_stroke) = (Color32::TRANSPARENT, Color32::TRANSPARENT, Stroke::NONE);
    ui.spacing_mut().button_padding = Vec2::new(6.0, 1.0);
    ui.spacing_mut().interact_size.y = 18.0;
    ui.spacing_mut().item_spacing.x = 1.0;
}

fn button_face(ui: &egui::Ui, r: Rect, resp: &egui::Response) {
    if resp.is_pointer_button_down_on() {
        ui.painter().rect_filled(r, 2.0, theme::accent_dim());
    } else {
        shaded(ui.painter(), r, if resp.hovered() { theme::hover() } else { theme::panel_2() }, theme::ribbon_low());
    }
    ui.painter().rect_stroke(r, 2.0, Stroke::new(1.0_f32, if resp.hovered() { theme::faint() } else { theme::line() }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_window_is_never_taller_than_a_usual_canvas() {
        for (x, y) in [(900.0, 700.0), (560.0, 560.0), (1500.0, 900.0)] {
            let w = start_width(Vec2::new(x, y));
            assert!(w >= NARROWEST && AROUND + Win::plot_height(w) <= y, "{x} x {y}: {w}");
        }
    }
}
