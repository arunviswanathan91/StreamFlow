//! Windows of their own: a graph, a screen (Compensation, Layout, Clustering…) or a large dialog in a real window of
//! the operating system, which can lie anywhere, on a second monitor too. Every one of them works on the same
//! session, so a gate moved in one is moved in all, and Undo reaches it from any of them.
//!
//! The Classic look opens graphs and screens this way unless the user turns it off (View ▸ Windows of their own); in
//! the StreamFLOW look a graph or a screen is taken out with its button. Where the system has no further windows (and
//! in headless runs) everything stays inside the main window, as before.

use super::classic_graph as cg;
use super::workstation::Tab;
use super::{docks, theme, App, Module, PLOT_CAPTURE};
use eframe::egui::{self, Pos2, Rect, Vec2, ViewportBuilder, ViewportCommand, ViewportId};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// The program's icon, for every window (set once at the start).
pub static ICON: OnceLock<Arc<egui::IconData>> = OnceLock::new();

/// A title bar and borders around a window's inside, about.
const FRAME: Vec2 = Vec2::new(16.0, 40.0);
/// Kept free at the bottom of the monitor (the task bar).
const TASKBAR: f32 = 48.0;

/// Where a window opens, and where it is.
#[derive(Debug, Clone, Copy, Default)]
struct Place {
    at: Option<Pos2>,
    size: Vec2,
    now: Option<Rect>,
}

pub struct State {
    /// The user's choice for each look (StreamFLOW, Classic); the look's own way when there is none.
    pub choice: [Option<bool>; 2],
    /// Whether the system gives the program more windows.
    pub native: bool,
    /// Screens in a window of their own, oldest first.
    pub screens: Vec<Module>,
    /// Screens the user put back into the main window.
    inside: HashSet<Module>,
    /// A screen an agent asked for: shown in the main window, where its picture is taken.
    pub asked: Option<Module>,
    /// The window that has the keyboard, the one dialogs open in, and the one being drawn.
    key: ViewportId,
    host: ViewportId,
    pub here: ViewportId,
    /// A dialog is open in `host`.
    pub floating: bool,
    /// To bring to the front.
    pub raise: Option<ViewportId>,
    waited: bool,
    /// Put the graph windows side by side (true) or stacked at the end of this frame.
    pub arrange: Option<bool>,
    places: HashMap<ViewportId, Place>,
    alive: HashSet<ViewportId>,
    /// The main window made room for the graphs, and where it was put (its frame).
    made_room: bool,
    planned: Option<(Rect, u8)>,
    origin: Pos2,
    /// The pixels of a window other than the main one, once drawn.
    pixels: Arc<Mutex<Option<egui::ColorImage>>>,
    /// Where the main screen goes after a screen in its own window asked for another.
    go: Option<Module>,
    last: Option<Instant>,
}

impl State {
    /// No more than about 75 frames a second, however many windows are drawn in each.
    pub(super) fn keep_pace(&mut self) {
        const FRAME: Duration = Duration::from_millis(13);
        if let Some(left) = self.last.and_then(|l| FRAME.checked_sub(l.elapsed())) {
            std::thread::sleep(left);
        }
        self.last = Some(Instant::now());
    }
}

impl Default for State {
    fn default() -> Self {
        State {
            choice: theme::load_windows(),
            native: false,
            screens: Vec::new(),
            inside: HashSet::new(),
            asked: None,
            key: ViewportId::ROOT,
            host: ViewportId::ROOT,
            here: ViewportId::ROOT,
            floating: false,
            raise: None,
            waited: false,
            arrange: None,
            places: HashMap::new(),
            alive: HashSet::new(),
            made_room: false,
            planned: None,
            origin: Pos2::ZERO,
            pixels: Arc::default(),
            go: None,
            last: None,
        }
    }
}

pub(super) fn graph_vid(id: u64) -> ViewportId {
    ViewportId::from_hash_of(("graph window", id))
}

pub(super) fn screen_vid(m: Module) -> ViewportId {
    ViewportId::from_hash_of(("screen window", m.label()))
}

pub(super) fn builder(title: &str, size: Vec2, least: [f32; 2]) -> ViewportBuilder {
    let b = ViewportBuilder::default().with_title(title).with_inner_size(size).with_min_inner_size(least);
    match ICON.get() {
        Some(i) => b.with_icon(i.clone()),
        None => b,
    }
}

/// The size and place of an inside dialog (names the closure's type for the compiler).
pub(super) fn shaped<F: for<'a> FnOnce(egui::Window<'a>) -> egui::Window<'a>>(f: F) -> F {
    f
}

/// A dialog that can be a window of its own (`own`), else one inside the window it was opened from. `shape` gives the
/// inside one its size and place.
pub(super) fn dialog(ctx: &egui::Context, own: bool, key: &str, title: &str, size: [f32; 2], open: &mut bool, shape: impl for<'a> FnOnce(egui::Window<'a>) -> egui::Window<'a>, add: impl FnOnce(&mut egui::Ui)) {
    if !own {
        shape(egui::Window::new(title).open(open)).show(ctx, add);
        return;
    }
    let mut add = Some(add);
    ctx.show_viewport_immediate(ViewportId::from_hash_of(("dialog window", key)), builder(title, size.into(), [380.0, 260.0]), |ctx, _| {
        let Some(add) = add.take() else { return };
        egui::CentralPanel::default().frame(egui::Frame::none().fill(theme::panel_2()).inner_margin(egui::Margin::same(12.0))).show(ctx, |ui| {
            egui::ScrollArea::both().id_salt(("dialog window", key)).auto_shrink([false, false]).show(ui, add);
        });
        if ctx.input(|i| i.viewport().close_requested()) {
            *open = false;
        }
    });
}

impl App {
    /// Whether new graphs, screens and large dialogs open in windows of their own.
    pub(super) fn own_on(&self) -> bool {
        self.own.native && self.own_chosen()
    }

    pub(super) fn own_chosen(&self) -> bool {
        let classic = self.look == theme::Look::Classic;
        self.own.choice[classic as usize].unwrap_or(classic)
    }

    /// View ▸ Windows of their own.
    pub(super) fn set_own(&mut self, on: bool) {
        self.own.choice[(self.look == theme::Look::Classic) as usize] = Some(on);
        self.own_settle();
        let text = if on { "Graphs and screens open in windows of their own." } else { "Graphs and screens stay in the main window." };
        self.status = if cfg!(test) { text.into() } else { theme::save_windows(self.own.choice).map_or_else(|e| format!("{text} It could not be saved for the next start: {e}"), |()| text.into()) };
    }

    /// The look or the choice changed: take everything out, or bring everything in.
    pub(super) fn own_settle(&mut self) {
        self.own.inside.clear();
        self.ws.sent_out.clear();
        if !self.own_on() {
            self.ws.detached.clear();
            self.own.screens.clear();
        }
    }

    /// Whether this graph is drawn in a window of its own (not merely apart from the tiles).
    pub(super) fn graph_is_out(&self, id: u64) -> bool {
        self.own.native && self.ws.shared.across.is_none() && self.ws.detached.contains(&id)
    }

    pub(super) fn put_graph_in(&mut self, id: u64) {
        self.ws.detached.remove(&id);
        self.ws.tab = Tab::Graph(id);
        self.own.raise = Some(ViewportId::ROOT);
    }

    /// The screen button beside the panel buttons: out into a window, or back into the main one.
    pub(super) fn screen_out(&mut self, m: Module) {
        self.own.inside.remove(&m);
        if !self.own.screens.contains(&m) {
            self.own.screens.push(m);
        }
        self.own.raise = Some(screen_vid(m));
    }

    pub(super) fn screen_in(&mut self, m: Module) {
        self.own.inside.insert(m);
        self.own.screens.retain(|x| *x != m);
        self.own.go = Some(m);
        self.own.raise = Some(ViewportId::ROOT);
    }

    /// At the start of a frame, in the main window: what the system gives, who has the keyboard, where dialogs go.
    pub(super) fn own_start(&mut self, ctx: &egui::Context) {
        self.own.native = !ctx.embed_viewports();
        if !self.own.native {
            return;
        }
        let focused = ctx.input(|i| i.raw.viewports.iter().find(|(_, v)| v.focused == Some(true)).map(|v| *v.0));
        if let Some(f) = focused.filter(|f| *f == ViewportId::ROOT || self.own.alive.contains(f)) {
            // a window of the graphs or screens tells of its own focus itself (it becomes the active graph)
            if f == ViewportId::ROOT {
                self.own.key = f;
            }
        }
        for v in [self.own.key, self.own.host] {
            if v != ViewportId::ROOT && !self.own.alive.contains(&v) {
                (self.own.key, self.own.host, self.own.floating) = (ViewportId::ROOT, ViewportId::ROOT, false);
            }
        }
        if !self.own.floating {
            self.own.host = self.own.key;
        }
        self.own.alive.clear();
        if let Some(m) = self.own.go.take() {
            self.module = m;
        }
        self.own_send_out();
        // new graphs go out as they open
        if self.own_on() && !self.looking() && self.ws.shared.across.is_none() {
            let ids: Vec<u64> = self.session.windows.iter().map(|w| w.id).collect();
            for id in ids {
                if self.ws.sent_out.insert(id) {
                    self.ws.detached.insert(id);
                    if self.is_classic() {
                        self.make_room(ctx);
                    }
                }
            }
        }
    }

    /// The keys belong to the window being drawn.
    pub(super) fn has_keys(&self) -> bool {
        self.own.key == self.own.here
    }

    /// Dialogs open in the window being drawn.
    pub(super) fn hosts(&self) -> bool {
        self.own.host == self.own.here
    }

    /// A screen that has, or gets, a window of its own leaves the main window.
    pub(super) fn own_send_out(&mut self) {
        let m = self.module;
        if self.own.asked.is_some_and(|a| a != m) {
            self.own.asked = None;
        }
        if !self.own.native || m == Module::Workstation || self.own.asked == Some(m) {
            return;
        }
        if self.own.screens.contains(&m) || (self.own_on() && !self.own.inside.contains(&m)) {
            self.screen_out(m);
            self.module = Module::Workstation;
        }
    }

    /// The first graph in the Classic look: a main window that fills the monitor gives the graphs its right part.
    fn make_room(&mut self, ctx: &egui::Context) {
        if self.own.made_room {
            return;
        }
        self.own.made_room = true;
        let (max, outer, mon) = ctx.input(|i| (i.viewport().maximized, i.viewport().outer_rect, i.viewport().monitor_size));
        let (Some(true), Some(outer), Some(mon)) = (max, outer, mon) else { return };
        let wide = (mon.x * 0.46).clamp(640.0, 900.0);
        if mon.x - wide < cg::NARROWEST + 40.0 {
            return;
        }
        // a maximised window's frame lies a few points outside its monitor
        self.own.origin = Pos2::new((outer.min.x + 8.0).round(), (outer.min.y + 8.0).round());
        let to = Rect::from_min_size(self.own.origin, Vec2::new(wide, mon.y - TASKBAR));
        self.own.planned = Some((to, 20));
        ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(Vec2::new(600.0, 460.0)));
        ctx.send_viewport_cmd(ViewportCommand::Maximized(false));
        ctx.send_viewport_cmd(ViewportCommand::OuterPosition(to.min));
        ctx.send_viewport_cmd(ViewportCommand::InnerSize(to.size() - FRAME));
    }

    /// Where graph windows open: beside the main window when there is room, else over its canvas.
    fn own_area(&mut self, ctx: &egui::Context) -> Option<Rect> {
        let (outer, inner, mon) = ctx.input(|i| (i.viewport().outer_rect, i.viewport().inner_rect, i.viewport().monitor_size));
        let main = match &mut self.own.planned {
            Some((r, n)) if *n > 0 => {
                *n -= 1;
                *r
            }
            _ => outer?,
        };
        if let Some(mon) = mon {
            let all = Rect::from_min_size(self.own.origin, mon - Vec2::new(0.0, TASKBAR));
            let right = Rect::from_min_max(Pos2::new(main.right(), all.top()), all.max);
            if all.contains(main.center()) && right.width() >= cg::NARROWEST + FRAME.x {
                return Some(right);
            }
        }
        let inner = inner?;
        let c = self.ws.classic.canvas;
        let canvas = c.is_finite() && c.width() > cg::NARROWEST && self.is_classic();
        Some(if canvas { c.translate(inner.min.to_vec2()) } else { inner.shrink(40.0) })
    }

    /// The first free place in `area` for a window of this size (with its frame).
    fn own_place(&self, area: Rect, size: Vec2) -> Pos2 {
        let taken: Vec<Rect> = self.own.places.iter().filter(|p| self.own.alive.contains(p.0)).filter_map(|p| p.1.now.or(p.1.at.map(|a| Rect::from_min_size(a, p.1.size + FRAME)))).filter(|r| r.intersects(area)).collect();
        let fits = |a: Pos2| {
            let r = Rect::from_min_size(a, size + FRAME);
            r.right() <= area.right() + 1.0 && r.bottom() <= area.bottom() + 1.0 && !taken.iter().any(|t| t.shrink(9.0).intersects(r.shrink(9.0)))
        };
        let mut tries = vec![area.min];
        for t in &taken {
            tries.push(Pos2::new(t.right(), t.top()));
            tries.push(Pos2::new(area.left(), t.bottom()));
        }
        tries.sort_by(|a, b| (a.y, a.x).partial_cmp(&(b.y, b.x)).unwrap_or(std::cmp::Ordering::Equal));
        tries.into_iter().find(|t| fits(*t)).unwrap_or_else(|| area.min + Vec2::splat(28.0 * (taken.len() % 8) as f32))
    }

    /// At the end of a frame, in the main window: every graph and screen that is out.
    pub(super) fn own_windows(&mut self, ctx: &egui::Context) {
        if !self.own.native {
            return;
        }
        let live: HashSet<u64> = self.session.windows.iter().map(|w| w.id).collect();
        let kept: HashSet<u64> = self.graphs_kept().into_iter().collect();
        self.ws.detached.retain(|id| live.contains(id) || kept.contains(id));
        self.ws.sent_out.retain(|id| live.contains(id) || kept.contains(id));
        let mut graphs: Vec<u64> = live.into_iter().filter(|id| self.graph_is_out(*id)).collect();
        graphs.sort_unstable();
        if let (Some(tile), Some(area)) = (self.own.arrange.take().filter(|_| !graphs.is_empty()), self.own_area(ctx)) {
            self.own_arrange(ctx, &graphs, area, tile);
        }
        for id in graphs {
            self.own_graph(ctx, id);
        }
        for m in self.own.screens.clone() {
            self.own_screen(ctx, m);
        }
        let alive = std::mem::take(&mut self.own.alive);
        self.own.places.retain(|k, _| alive.contains(k));
        self.own.alive = alive;
        // a window asked for from another one is drawn in the next frame only: it is waited for that long
        match self.own.raise {
            Some(v) if v == ViewportId::ROOT || self.own.alive.contains(&v) => {
                ctx.send_viewport_cmd_to(v, ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd_to(v, ViewportCommand::Focus);
                (self.own.raise, self.own.waited) = (None, false);
            }
            Some(_) if self.own.waited => (self.own.raise, self.own.waited) = (None, false),
            Some(_) => {
                self.own.waited = true;
                ctx.request_repaint();
            }
            None => {}
        }
    }

    fn own_arrange(&mut self, ctx: &egui::Context, ids: &[u64], area: Rect, tile: bool) {
        let n = ids.len();
        let tall = |w: f32| cg::own_height(w - FRAME.x) + FRAME.y;
        let most = ((area.width() / (cg::NARROWEST + FRAME.x)) as usize).max(1);
        let width = |c: usize| (area.width() / c as f32).min(580.0);
        let cols = (1..=most).find(|&c| n.div_ceil(c) as f32 * tall(width(c)) <= area.height()).unwrap_or(most.min(n));
        for (k, &id) in ids.iter().enumerate() {
            let (at, size) = if tile {
                let w = width(cols);
                // more rows than the monitor holds are stepped over one another
                let rows = n.div_ceil(cols).max(1);
                let step = if rows > 1 { ((area.height() - tall(w)) / (rows - 1) as f32).min(tall(w)) } else { 0.0 };
                (area.min + Vec2::new((k % cols) as f32 * w, (k / cols) as f32 * step.max(0.0)), Vec2::new(w, tall(w)) - FRAME)
            } else {
                let w = cg::own_width(area.size() - FRAME);
                (area.min + Vec2::splat(32.0 * (k % 8) as f32), Vec2::new(w, cg::own_height(w)))
            };
            let v = graph_vid(id);
            let p = self.own.places.entry(v).or_insert(Place { at: Some(at), size, now: None });
            if p.now.is_none() {
                (p.at, p.size) = (Some(at), size);
            }
            ctx.send_viewport_cmd_to(v, ViewportCommand::Maximized(false));
            ctx.send_viewport_cmd_to(v, ViewportCommand::OuterPosition(at));
            ctx.send_viewport_cmd_to(v, ViewportCommand::InnerSize(size));
            ctx.send_viewport_cmd_to(v, ViewportCommand::Focus);
        }
        self.say(if tile { "Graph windows side by side." } else { "Graph windows stacked." });
    }

    /// One window: its keys, what `body` draws, the dialogs opened from it, and pictures taken of it. Returns whether
    /// it was closed.
    fn own_window(&mut self, ctx: &egui::Context, v: ViewportId, title: &str, least: [f32; 2], module: Module, graph: Option<u64>, body: &mut dyn FnMut(&mut App, &egui::Context)) -> bool {
        let p = self.own.places[&v];
        self.own.alive.insert(v);
        let mut b = builder(title, p.size, least);
        if let Some(at) = p.at {
            b = b.with_position(at);
        }
        ctx.show_viewport_immediate(v, b, |ctx, _| {
            let (focused, outer, close) = ctx.input(|i| (i.viewport().focused == Some(true), i.viewport().outer_rect, i.viewport().close_requested()));
            if let Some(q) = self.own.places.get_mut(&v) {
                q.now = outer;
            }
            if focused && self.own.key != v {
                self.own.key = v;
                if let Some(id) = graph {
                    self.ws.tab = Tab::Graph(id);
                    self.ws.classic.front = Some(id);
                }
            }
            let was = (std::mem::replace(&mut self.module, module), std::mem::replace(&mut self.own.here, v));
            if self.has_keys() {
                self.look_frame(ctx);
                if graph.is_none() {
                    self.dock_shortcuts(ctx);
                }
                self.shortcuts(ctx);
            }
            self.ws.explore.seen.retain(|s| s.window != v);
            body(self, ctx);
            if self.hosts() {
                self.floats(ctx);
                self.floats_after(ctx);
                self.own.floating = Self::dialog_shown(ctx);
            }
            self.plot_request(ctx);
            if self.has_keys() {
                self.late_keys(ctx);
            }
            self.own_picture(ctx, v);
            // a button here led to another screen: it opens beside this one
            if self.module != module {
                self.own.go = Some(self.module);
                if self.module == Module::Workstation {
                    self.own.raise = Some(ViewportId::ROOT);
                }
            }
            (self.module, self.own.here) = was;
            close
        })
    }

    /// Whether a dialog (not a graph on the canvas) is open in this window.
    pub(super) fn dialog_shown(ctx: &egui::Context) -> bool {
        ctx.memory(|m| m.areas().visible_layer_ids().into_iter().any(|l| l.order == egui::Order::Middle && !m.data.get_temp::<bool>(l.id.with("no dialog")).unwrap_or(false)))
    }

    fn own_graph(&mut self, ctx: &egui::Context, id: u64) {
        let Some(w) = self.session.window(id).cloned() else { return };
        let (v, classic) = (graph_vid(id), self.is_classic());
        if !self.own.places.contains_key(&v) {
            let area = self.own_area(ctx);
            let size = match area {
                Some(a) if classic => {
                    let w = cg::own_width(a.size() - FRAME);
                    Vec2::new(w, cg::own_height(w))
                }
                _ => Vec2::new(860.0, 660.0),
            };
            let at = area.map(|a| self.own_place(a, size));
            self.own.places.insert(v, Place { at, size, now: None });
        }
        let title = format!("{} · {}", self.sample_in_table(w.sample), self.pop_name(w.sample, w.node));
        let least = if classic { [cg::NARROWEST, 380.0] } else { [420.0, 360.0] };
        let closed = self.own_window(ctx, v, &title, least, Module::Workstation, Some(id), &mut |app, ctx| {
            if classic {
                app.own_graph_body(ctx, id);
            } else {
                let fill = egui::Frame::none().fill(theme::panel_2());
                egui::CentralPanel::default().frame(fill).show(ctx, |ui| app.detached_body(ui, ctx, id, &w));
            }
            if app.ws.shared.trying.as_ref().is_some_and(|t| t.id == id) {
                app.trying_list(ctx);
            }
        });
        if closed {
            self.close_graph(id);
            self.ws.detached.remove(&id);
        }
    }

    fn own_screen(&mut self, ctx: &egui::Context, m: Module) {
        let v = screen_vid(m);
        if !self.own.places.contains_key(&v) {
            let (inner, mon) = ctx.input(|i| (i.viewport().inner_rect, i.viewport().monitor_size));
            let room = mon.unwrap_or(Vec2::new(1280.0, 800.0)) - Vec2::new(60.0, TASKBAR + 70.0);
            let size = Vec2::new(1180.0, 760.0).min(room);
            let step = 28.0 * self.own.screens.iter().position(|x| *x == m).unwrap_or(0) as f32;
            let at = inner.map(|r| Pos2::new(r.left().max(self.own.origin.x) + 40.0 + step, r.top().max(self.own.origin.y) + 30.0 + step));
            // on the monitor as a whole
            let at = at.map(|a| mon.map_or(a, |mon| a.min(self.own.origin + mon - size - FRAME - Vec2::new(0.0, TASKBAR)).max(self.own.origin)));
            self.own.places.insert(v, Place { at, size, now: None });
        }
        let closed = self.own_window(ctx, v, &format!("{} · StreamFLOW", m.label()), [720.0, 460.0], m, None, &mut |app, ctx| {
            app.toolbar(ctx);
            app.status_bar(ctx);
            egui::CentralPanel::default().frame(egui::Frame::none().fill(theme::bg())).show(ctx, |ui| app.screen_body(ui, ctx));
        });
        if closed {
            self.own.screens.retain(|x| *x != m);
            if self.own.go == Some(m) {
                self.own.go = None;
            }
        }
    }

    /// Every window beside the main one: what it shows, and its handle.
    pub(super) fn own_list(&self) -> Vec<(String, ViewportId)> {
        let mut l: Vec<(String, ViewportId)> = self.session.windows.iter().filter(|w| self.graph_is_out(w.id)).map(|w| (format!("{} · {}", self.sample_in_table(w.sample), self.pop_name(w.sample, w.node)), graph_vid(w.id))).collect();
        l.extend(self.own.screens.iter().filter(|_| self.own.native).map(|m| (m.label().to_string(), screen_vid(*m))));
        l
    }

    /// The Classic canvas while its graphs are out: which are open, and where they are.
    pub(super) fn own_canvas(&mut self, ui: &mut egui::Ui) {
        let list: Vec<(u64, String, usize)> = self.session.windows.iter().map(|w| (w.id, w.sample, w.node)).filter(|w| self.graph_is_out(w.0)).collect::<Vec<_>>().into_iter().map(|(id, s, n)| (id, format!("{} · {}", self.sample_in_table(s), self.pop_name(s, n)), self.session.count(s, n))).collect();
        let wide = (ui.available_width() - 32.0).min(460.0);
        egui::Frame::none().inner_margin(egui::Margin::same(16.0)).show(ui, |ui| {
            ui.label(egui::RichText::new(format!("{} open in {} own", if list.len() == 1 { "1 graph is".into() } else { format!("{} graphs are", list.len()) }, if list.len() == 1 { "a window of its" } else { "windows of their" })).size(13.0).color(theme::muted()));
            ui.add_space(6.0);
            egui::ScrollArea::vertical().id_salt("own_canvas").max_height((ui.available_height() - 40.0).max(60.0)).show(ui, |ui| {
                for (id, name, cells) in list {
                    let (r, resp) = ui.allocate_exact_size(Vec2::new(wide, 24.0), egui::Sense::click());
                    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &name));
                    if resp.hovered() || self.ws.tab == Tab::Graph(id) {
                        ui.painter().rect_filled(r, 2.0, if resp.hovered() { theme::hover() } else { theme::row_sel() });
                    }
                    let font = egui::FontId::proportional(12.5);
                    let n = ui.painter().text(Pos2::new(r.right() - 8.0, r.center().y), egui::Align2::RIGHT_CENTER, format!("{} cells", super::shell::thousands(cells)), font.clone(), theme::muted());
                    let name = theme::elide_middle(ui, &name, &font, n.left() - r.left() - 20.0);
                    ui.painter().text(Pos2::new(r.left() + 8.0, r.center().y), egui::Align2::LEFT_CENTER, name, font, theme::text());
                    if resp.on_hover_text("Bring this window to the front").clicked() {
                        self.ws.tab = Tab::Graph(id);
                        self.own.raise = Some(graph_vid(id));
                    }
                }
            });
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                if ui.button("Side by side").clicked() {
                    self.own.arrange = Some(true);
                }
                if ui.button("Bring them in here").on_hover_text("Graphs and screens stay inside this window from now on").clicked() {
                    self.set_own(false);
                }
            });
        });
    }

    /// The screen of the current module.
    pub(super) fn screen_body(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        // screens with no side dock draw no dock at all: their Activity dock comes first
        if docks::sides(self.module).iter().all(|(_, t)| t.is_none()) {
            self.agent_bottom_dock(ui);
        }
        self.screen(ui, ctx);
    }

    // ---- pictures of these windows ----------------------------------------------------------------------------

    /// The main window is photographed by the system layer; it does not do that for the others, so their pixels are
    /// read as the last thing drawn in them.
    pub(super) fn own_picture(&mut self, ctx: &egui::Context, v: ViewportId) {
        let got = self.own.pixels.lock().ok().and_then(|mut p| p.take());
        let mut ask = false;
        if let Some(c) = self.capture.as_mut().filter(|c| c.window == v) {
            ctx.request_repaint();
            if c.frames > 0 {
                c.frames -= 1;
            } else if let (true, Some(img)) = (c.requested, got.as_ref()) {
                let c = self.capture.take().unwrap();
                self.finish_capture(c, img, ctx.pixels_per_point());
            } else {
                (c.requested, ask) = (true, true);
            }
        }
        if ask {
            let to = self.own.pixels.clone();
            read_pixels(ctx, move |img| {
                if let Ok(mut p) = to.lock() {
                    *p = Some(img);
                }
            });
        }
        // `--screenshot`: these windows beside the main one, as name-1.png, name-2.png…
        if let Some(path) = self.shot_soon() {
            let k = self.own.alive.len();
            let path = path.with_file_name(format!("{}-{k}.png", path.file_stem().and_then(|s| s.to_str()).unwrap_or("window")));
            read_pixels(ctx, move |img| {
                if let Err(e) = super::write_png(&path, &img) {
                    eprintln!("screenshot failed: {e}");
                }
            });
        }
    }

    /// A plot asked to be copied or saved (analysis screens).
    pub(super) fn plot_request(&mut self, ctx: &egui::Context) {
        let req: Option<super::CaptureRequest> = ctx.data_mut(|d| d.remove_temp(egui::Id::new(PLOT_CAPTURE)));
        if let Some((rect, dest)) = req.and_then(|r| r.lock().ok().and_then(|mut g| g.take())) {
            self.begin_capture(rect, dest);
        }
    }
}

/// This area is a graph or belongs to one: it does not hold the dialogs in its window.
pub(super) fn not_a_dialog(ctx: &egui::Context, area: egui::Id) {
    ctx.data_mut(|d| d.insert_temp(area.with("no dialog"), true));
}

/// Read this window's pixels once everything in it is painted.
fn read_pixels(ctx: &egui::Context, then: impl Fn(egui::ColorImage) + Send + Sync + 'static) {
    let screen = ctx.screen_rect();
    let layer = egui::LayerId::new(egui::Order::Debug, egui::Id::new("read pixels"));
    let call = eframe::egui_glow::CallbackFn::new(move |info, painter| then(painter.read_screen_rgba(info.screen_size_px)));
    ctx.layer_painter(layer).add(egui::PaintCallback { rect: screen, callback: Arc::new(call) });
}
