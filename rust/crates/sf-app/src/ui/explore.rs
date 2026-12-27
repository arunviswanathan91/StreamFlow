//! Finding the way (approved 2026-12-23): back and forward through the places looked at, the tree walked with the
//! arrow keys, a look inside a gate while Space is held, the cells under the pointer named while Shift is held, and
//! the gates as they were before the last step while Undo is held.
//!
//! Looking never changes the analysis: nothing here writes a status text, because every status text is a step of the
//! Analysis Log.

use super::graph::Mapper;
use super::workstation::Tab;
use super::{theme, App, Module};
use crate::density::{PlotKind, Range};
use crate::drawing::Tool;
use crate::session::{Before, GraphWindow};
use eframe::egui::{self, Color32, FontId, Key, Modifiers, Pos2, Rect, Stroke};
use sf_gating::{GateTree, NodeId};
use std::rc::Rc;

const TRAIL: usize = 60;
/// Undo is held this long before it shows how it was.
const HOLD: f64 = 0.28;
/// Cells this near to the pointer are named while Shift is held (points).
const NEAR: f32 = 9.0;
const NEAR_HIST: f32 = 3.0;

#[derive(Default)]
pub struct State {
    trail: Vec<Place>,
    at: usize,
    said: Option<(String, String, u64)>,
    /// A graph to bring into view, and whether the selected row is to be brought into view in the tree.
    pub(super) reveal_graph: Option<u64>,
    pub(super) reveal_row: bool,
    /// The row of the tree under the pointer, and the graphs drawn, in the last frame.
    pub(super) row: Option<(usize, NodeId)>,
    pub(super) seen: Vec<Seen>,
    inside: Option<Inside>,
    pub(super) near: Option<Near>,
    before: Option<Was>,
    press: Option<f64>,
    looked: bool,
}

/// Where a graph's plot was drawn.
#[derive(Clone, Copy)]
pub(super) struct Seen {
    pub id: u64,
    pub map: Mapper,
    pub clip: Rect,
    pub layer: egui::LayerId,
    pub window: egui::ViewportId,
}

/// A place in the app: what Backspace goes back to.
#[derive(Clone, PartialEq)]
struct Place {
    module: Module,
    sample: usize,
    selected: Option<Vec<String>>,
    graph: Option<u64>,
    maxed: Option<u64>,
    /// What every open graph showed.
    shown: Vec<(u64, usize, Vec<String>)>,
}

impl Place {
    fn same(&self, o: &Place) -> bool {
        (self.module, self.sample, &self.selected, self.graph, self.maxed) == (o.module, o.sample, &o.selected, o.graph, o.maxed)
    }
}

/// A graph showing the inside of a gate while Space is held.
struct Inside {
    was: GraphWindow,
    range: Option<Range>,
    text: String,
}

/// The gates before the last step, while Undo is held.
struct Was {
    kept: Before,
    text: String,
    tab: Tab,
    maxed: Option<u64>,
}

/// The cells around the pointer while Shift is held.
pub(super) struct Near {
    pub id: u64,
    pub sample: usize,
    pub at: Pos2,
    pub rows: Rc<Vec<u32>>,
    pub key: u64,
    /// The populations they are in, with their share of these cells.
    pub parts: Vec<(String, f64)>,
}

impl State {
    /// Whether Undo is being held (its button then stays usable although the step is not there to take back).
    pub(super) fn held_undo(&self) -> bool {
        self.before.is_some()
    }
}

impl App {
    /// Say where the user now is, or what is being looked at: shown in the status line's place until something
    /// happens, and never logged.
    pub(super) fn say(&mut self, text: impl Into<String>) {
        self.ws.explore.said = Some((text.into(), self.status.clone(), self.session.undo_seq()));
    }

    /// The text of [`App::say`], or of what is being held.
    pub fn look_text(&self) -> Option<String> {
        let e = &self.ws.explore;
        if let Some(i) = &e.inside {
            return Some(i.text.clone());
        }
        if let Some(b) = &e.before {
            return Some(b.text.clone());
        }
        if let Some(a) = self.answer_line() {
            return Some(a);
        }
        e.said.as_ref().filter(|s| s.1 == self.status && s.2 == self.session.undo_seq()).map(|s| s.0.clone())
    }

    /// Every look ends: what is being held is let go, and the graphs show what they showed. Called before anything
    /// that reads or changes the workspace from outside (an agent's command, saving).
    pub(super) fn end_looks(&mut self) {
        self.end_before();
        self.end_inside();
        self.end_peek();
        self.stop_trying();
        self.ws.explore.near = None;
        self.ws.asks.let_go();
    }

    // ---- keys -------------------------------------------------------------------------------------------

    /// Run at the start of every frame, before the screens see the keys.
    pub(super) fn look_frame(&mut self, ctx: &egui::Context) {
        let (down, focused) = ctx.input(|i| (i.pointer.primary_down(), i.focused));
        if !down || !focused {
            self.ws.explore.press = None;
            if self.ws.explore.before.is_some() {
                self.end_before();
                self.say("Back to now. Nothing was undone.");
            } else {
                // the click that ends a look is over
                self.ws.explore.looked &= ctx.input(|i| i.pointer.any_released());
            }
        }
        let typing = ctx.wants_keyboard_input();
        let ws = self.module == Module::Workstation;
        let plain = ctx.input(|i| i.modifiers.is_none());
        let holds = |k: Key| ctx.input(|i| i.key_down(k) && i.focused) && plain && !typing && ws;
        let space = holds(Key::Space);
        if !space {
            self.end_inside();
        }
        self.near_frame(ctx, ws && !typing);
        self.asks_held(ctx, holds(Key::U), holds(Key::X), holds(Key::C));
        // back and forward: Backspace in every screen but the layout editor, whose own keys come first
        let (mut back, mut on) = ctx.input(|i| (i.pointer.button_pressed(egui::PointerButton::Extra1), i.pointer.button_pressed(egui::PointerButton::Extra2)));
        if !typing && !self.layout_editor_active() {
            on |= ctx.input_mut(|i| i.consume_key(Modifiers::SHIFT, Key::Backspace));
            back |= ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Backspace));
        }
        if back || on {
            self.go_back(on);
        }
        if typing || !ws || self.session.samples().is_empty() {
            return;
        }
        if space && self.ws.explore.inside.is_none() && self.ws.explore.before.is_none() {
            self.look_inside(ctx);
        }
        if ctx.input(|i| i.key_pressed(Key::Escape)) && self.escape_look() {
            ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
        }
        if !plain {
            return;
        }
        let hit = |k: Key| ctx.input_mut(|i| i.consume_key(Modifiers::NONE, k));
        for (k, dir) in [(Key::ArrowUp, -1), (Key::ArrowDown, 1)] {
            if hit(k) {
                self.walk_tree(dir);
            }
        }
        if hit(Key::A) {
            self.toggle_across();
        }
        if hit(Key::O) {
            self.next_odd();
        }
        if hit(Key::D) {
            self.toggle_apart();
        }
        if hit(Key::F) {
            self.find_cells();
        }
        for (k, key) in [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6, Key::Num7, Key::Num8, Key::Num9].into_iter().enumerate() {
            if hit(key) {
                self.graph_by_number(k);
            }
        }
    }

    /// Esc closes the topmost thing opened here; false when there is none (Esc then does what it always did).
    fn escape_look(&mut self) -> bool {
        let busy = self.ws.graphs.values().any(|g| g.edit.is_some() || g.quad_drag.is_some()) || self.session.windows.iter().any(|w| w.drawing.is_active());
        if busy {
            return false;
        }
        if self.ws.shared.trying.is_some() {
            self.stop_trying();
            return true;
        }
        if self.ws.asks.put_away() {
            return true;
        }
        if self.ws.shared.across.is_some() && self.ws.maxed.is_none() && !self.focus {
            self.toggle_across();
            return true;
        }
        false
    }

    /// The graph whose plot is under a point, with nothing (a menu, a window) over it.
    pub(super) fn plot_at(&self, ctx: &egui::Context, p: Pos2) -> Option<(Seen, GraphWindow)> {
        let top = ctx.layer_id_at(p);
        let s = *self.ws.explore.seen.iter().rev().find(|s| s.window == self.own.here && s.map.rect.contains(p) && s.clip.contains(p) && top.map_or(s.layer.order == egui::Order::Background, |t| t == s.layer))?;
        Some((s, self.session.window(s.id)?.clone()))
    }

    // ---- back and forward ---------------------------------------------------------------------------------

    fn place(&self) -> Place {
        let sample = self.ws.tree_sample;
        let path = |s: usize, n: NodeId| self.session.tree(s).path(n).unwrap_or_default();
        Place {
            module: self.module,
            sample,
            selected: self.session.selected.filter(|s| s.0 == sample && s.0 < self.session.samples().len()).map(|(s, n)| path(s, n)),
            graph: self.active_graph(),
            maxed: self.ws.maxed,
            shown: self.session.windows.iter().map(|w| (w.id, w.sample, path(w.sample, w.node))).collect(),
        }
    }

    /// Whether something is only being looked at, so that where the app is now is not a place to come back to.
    pub(super) fn looking(&self) -> bool {
        self.ws.explore.inside.is_some() || self.ws.explore.before.is_some() || self.peeking() || self.ws.shared.across.is_some()
    }

    /// Run at the end of every frame: a new place is remembered.
    pub(super) fn keep_place(&mut self) {
        if self.session.samples().is_empty() || self.looking() {
            return;
        }
        let now = self.place();
        let e = &mut self.ws.explore;
        if e.trail.get(e.at).is_some_and(|p| p.same(&now)) {
            e.trail[e.at] = now;
            return;
        }
        if !e.trail.is_empty() {
            e.trail.truncate(e.at + 1);
        }
        e.trail.push(now);
        if e.trail.len() > TRAIL {
            e.trail.remove(0);
        }
        e.at = e.trail.len() - 1;
    }

    fn find_path(&self, s: usize, p: &[String]) -> Option<NodeId> {
        if s >= self.session.samples().len() {
            return None;
        }
        if p.is_empty() { Some(GateTree::ROOT) } else { self.session.tree(s).find(&p.iter().map(String::as_str).collect::<Vec<_>>()) }
    }

    /// Back to the place before (or forward again). Places whose population is gone are passed over.
    pub fn go_back(&mut self, forward: bool) {
        if self.looking() {
            // one graph on every sample is left first: its place is the graphs it was opened from
            self.end_looks();
            if self.ws.shared.across.is_some() {
                self.toggle_across();
                return;
            }
        }
        let e = &self.ws.explore;
        let at = e.at;
        let next = |i: usize| if forward { Some(i + 1).filter(|k| *k < e.trail.len()) } else { i.checked_sub(1) };
        let mut i = next(at);
        while let Some(k) = i {
            let p = &e.trail[k];
            if p.sample < self.session.samples().len() && p.selected.as_ref().map_or(true, |s| self.find_path(p.sample, s).is_some()) {
                break;
            }
            i = next(k);
        }
        let Some(k) = i else {
            self.say(if forward { "This is the newest place." } else { "This is where you started." });
            return;
        };
        let p = self.ws.explore.trail[k].clone();
        for (id, s, path) in &p.shown {
            let Some(n) = self.find_path(*s, path) else { continue };
            let Some(w) = self.session.window_mut(*id) else { continue };
            if (w.sample, w.node) != (*s, n) {
                (w.sample, w.node) = (*s, n);
                w.drawing.cancel();
                self.refit_window(*id);
            }
        }
        self.module = p.module;
        self.ws.tree_sample = p.sample;
        self.session.selected = p.selected.as_ref().and_then(|s| self.find_path(p.sample, s)).map(|n| (p.sample, n));
        self.ws.maxed = p.maxed.filter(|m| self.session.window(*m).is_some());
        self.ws.tab = match p.graph {
            Some(g) if self.session.window(g).is_some() => Tab::Graph(g),
            Some(_) => self.session.windows.last().map_or(Tab::Overview, |w| Tab::Graph(w.id)),
            None => Tab::Overview,
        };
        self.unfold_selected();
        self.ws.explore.reveal_graph = self.active_graph();
        self.ws.explore.at = k;
        // what is there now counts as this place, also when a graph of it has been closed since
        let now = self.place();
        self.ws.explore.trail[k] = now;
        let what = if p.module != Module::Workstation {
            p.module.label().to_string()
        } else {
            let at = self.session.selected.map_or("the graphs".into(), |(s, n)| self.pop_name(s, n));
            format!("{at} in {}", self.short_sample(p.sample))
        };
        self.say(format!("{} to {what}.", if forward { "Forward" } else { "Back" }));
    }

    // ---- the tree by keyboard ---------------------------------------------------------------------------------

    /// Every population above the selected one is unfolded and its row brought into view.
    fn unfold_selected(&mut self) {
        let Some((s, n)) = self.session.selected else { return };
        let mut up = self.session.tree(s).parent(n).ok().flatten();
        while let Some(p) = up {
            self.ws.collapsed.remove(&(s, p));
            up = self.session.tree(s).parent(p).ok().flatten();
        }
        self.ws.explore.reveal_row = true;
    }

    /// Select a population: its row comes into view and its graph, when one is open, becomes the active one.
    pub(super) fn go_to(&mut self, s: usize, n: NodeId) {
        if s != self.ws.tree_sample {
            // Classic: a graph window stays with its sample
            if self.look == theme::Look::Classic && self.ws.shared.across.is_none() {
                self.ws.tree_sample = s;
            } else {
                self.show_sample(s);
            }
        }
        self.session.selected = Some((s, n));
        self.unfold_selected();
        if self.ws.shared.across.is_some() {
            return;
        }
        let graph = self.session.windows.iter().find(|w| w.sample == s && w.node == n && !self.ws.detached.contains(&w.id)).map(|w| w.id);
        if let Some(id) = graph {
            self.ws.tab = Tab::Graph(id);
            if self.ws.maxed.is_some() {
                self.ws.maxed = Some(id);
            }
            self.ws.explore.reveal_graph = Some(id);
        }
    }

    fn walk_tree(&mut self, dir: i32) {
        if self.look == theme::Look::Classic && self.ws.shared.across.is_none() {
            return self.table_walk(dir);
        }
        let s = self.ws.tree_sample;
        let rows: Vec<NodeId> = self.tree_rows(s).into_iter().map(|r| r.0).collect();
        let now = self.session.selected.filter(|x| x.0 == s).and_then(|x| rows.iter().position(|r| *r == x.1));
        let to = match now {
            Some(k) => k as i64 + dir as i64,
            None => 0,
        };
        let Some(&n) = usize::try_from(to).ok().and_then(|k| rows.get(k)) else { return };
        self.go_to(s, n);
        let text = format!("{}: {}.", self.pop_name(s, n), self.result_text(s, n));
        self.say(text);
    }

    // ---- Space: inside a gate -----------------------------------------------------------------------------------

    /// Start showing the inside of the gate (or the tree row) under the pointer.
    fn look_inside(&mut self, ctx: &egui::Context) {
        if self.ws.shared.across.is_some() || self.peeking() {
            return;
        }
        let over = ctx.input(|i| i.pointer.hover_pos()).and_then(|p| self.plot_at(ctx, p).map(|s| (p, s)));
        let (id, (s, n)) = if let Some((p, (seen, w))) = over {
            let Some(k) = self.gate_label_at(w.id, p).or_else(|| self.gate_under(&w, seen.map.to_data(p))) else { return };
            (w.id, (w.sample, k))
        } else if let Some(row) = self.ws.explore.row {
            let Some(id) = self.ws.maxed.or_else(|| self.active_graph()) else { return };
            (id, row)
        } else {
            return;
        };
        let Some(was) = self.session.window(id).cloned() else { return };
        if (was.sample, was.node) == (s, n) {
            return;
        }
        // the axes this population is open on, else those it was last shown on, else the gate's own
        let open = self.session.windows.iter().find(|w| w.id != id && (w.sample, w.node) == (s, n)).cloned();
        let range = self.ws.graphs.get(&id).and_then(|g| g.range);
        let mut w = open.clone().unwrap_or_else(|| was.clone());
        if open.is_none() {
            let (x, y) = self.session.remembered_axes(s, n).unwrap_or_else(|| self.session.default_axes(s));
            (w.x_scale, w.y_scale) = (self.session.default_scale_of(s, &x), self.session.default_scale_of(s, &y));
            (w.x_chan, w.y_chan, w.kind) = (x, y, PlotKind::Pseudocolor);
        }
        (w.id, w.sample, w.node, w.tool) = (id, s, n, Tool::Pointer);
        w.drawing.cancel();
        let text = format!("Inside {}: {} events. Let go of Space to come back.", self.pop_name(s, n), super::shell::thousands(self.session.count(s, n)));
        *self.session.window_mut(id).unwrap() = w;
        self.refit_window(id);
        self.ws.explore.inside = Some(Inside { was, range, text });
    }

    fn end_inside(&mut self) {
        let Some(i) = self.ws.explore.inside.take() else { return };
        let id = i.was.id;
        if !self.session.tree(i.was.sample).is_alive(i.was.node) {
            return;
        }
        if let Some(w) = self.session.window_mut(id) {
            *w = i.was;
        }
        if let Some(g) = self.ws.graphs.get_mut(&id) {
            (g.range, g.refit) = (i.range, i.range.is_none());
        }
    }

    // ---- Undo held: how it was ------------------------------------------------------------------------------------

    /// The Undo button: a click takes the last step back, holding it shows how it was. True when it was clicked.
    pub(super) fn undo_pressed(&mut self, r: &egui::Response, sample: usize) -> bool {
        if r.is_pointer_button_down_on() && self.ws.explore.before.is_none() {
            let now = r.ctx.input(|i| i.time);
            let since = now - *self.ws.explore.press.get_or_insert(now);
            if since < HOLD {
                r.ctx.request_repaint_after(std::time::Duration::from_secs_f64((HOLD - since).max(0.01)));
            } else if !self.ws.explore.looked {
                self.look_before(sample);
            }
        }
        r.clicked() && !std::mem::take(&mut self.ws.explore.looked)
    }

    fn look_before(&mut self, sample: usize) {
        self.end_looks();
        let name = self.undo_name(sample, false);
        self.ws.explore.looked = true;
        let (tab, maxed) = (self.ws.tab, self.ws.maxed);
        match self.session.show_before(sample) {
            Some(kept) => {
                let text = format!("Before “{}”. Let go to come back to now.", name.unwrap_or("the last step".into()));
                self.ws.explore.before = Some(Was { kept, text, tab, maxed });
                self.redraw_graphs();
            }
            None => self.say("This step also changed the compensation, so how it was cannot be shown this way."),
        }
    }

    fn end_before(&mut self) {
        let Some(b) = self.ws.explore.before.take() else { return };
        self.session.show_now(b.kept);
        (self.ws.tab, self.ws.maxed) = (b.tab, b.maxed);
        self.redraw_graphs();
    }

    /// Graphs that are only out of sight for the moment: what is known about them is kept.
    pub(super) fn graphs_kept(&self) -> Vec<u64> {
        let before = self.ws.explore.before.iter().flat_map(|b| b.kept.windows.iter().map(|w| w.id));
        before.chain(self.ws.shared.across.iter().flat_map(|a| a.kept())).collect()
    }

    // ---- Shift: the cells under the pointer -------------------------------------------------------------------------

    fn near_frame(&mut self, ctx: &egui::Context, may: bool) {
        let at = ctx.input(|i| (i.modifiers.shift_only() && i.focused && !i.pointer.any_down()).then(|| i.pointer.hover_pos()).flatten());
        let over = at.filter(|_| may && !self.looking()).and_then(|p| self.plot_at(ctx, p).map(|s| (p, s)));
        let Some((p, (seen, w))) = over.filter(|o| o.1 .1.tool == Tool::Pointer) else {
            self.ws.explore.near = None;
            return;
        };
        let key = super::graph::hash_of((w.id, self.session.version(w.sample), p.x.to_bits(), p.y.to_bits(), seen.map.range.x0.to_bits(), seen.map.range.y0.to_bits(), &w.x_chan, &w.y_chan));
        if self.ws.explore.near.as_ref().is_some_and(|n| n.key == key) {
            return;
        }
        let hist = w.kind == PlotKind::Histogram;
        let Some(pts) = self.ws.graphs.get(&w.id).and_then(|g| g.points()) else { return };
        let hits: Vec<usize> = pts
            .iter()
            .enumerate()
            .filter(|(_, d)| {
                let s = seen.map.to_screen(**d);
                if hist { (s.x - p.x).abs() <= NEAR_HIST } else { (s.x - p.x).abs() <= NEAR && s.distance(p) <= NEAR }
            })
            .map(|(i, _)| i)
            .collect();
        // the points are in the order of the population's events
        let all = self.session.population_rows(w.sample, w.node).unwrap_or_default();
        let rows: Vec<u32> = hits.into_iter().filter_map(|i| all.get(i).map(|r| *r as u32)).collect();
        let tree = self.session.tree(w.sample);
        let kids = |n: NodeId| tree.children(n).map(|c| c.to_vec()).unwrap_or_default();
        let mut pops: Vec<NodeId> = kids(w.node);
        pops.extend(kids(w.node).into_iter().flat_map(kids));
        if let Some((_, n)) = self.session.selected.filter(|s| s.0 == w.sample) {
            pops.extend(kids(n));
        }
        let mut seen_pops = std::collections::HashSet::new();
        pops.retain(|n| seen_pops.insert(*n));
        let mut parts: Vec<(String, f64)> = Vec::new();
        for n in pops {
            let share = 100.0 * self.session.holds_rows(w.sample, n, &rows) as f64 / rows.len().max(1) as f64;
            if share >= 1.0 {
                parts.push((self.pop_name(w.sample, n), share));
            }
        }
        parts.sort_by(|a, b| b.1.total_cmp(&a.1));
        parts.truncate(5);
        self.ws.explore.near = Some(Near { id: w.id, sample: w.sample, at: p, rows: Rc::new(rows), key, parts });
        ctx.request_repaint();
    }

    /// The ring around the pointer and what is in it; on a histogram of another graph, where those cells lie.
    pub(super) fn draw_near(&self, painter: &egui::Painter, seen: &Seen, w: &GraphWindow, marks: &[(f64, f64)]) {
        let Some(n) = &self.ws.explore.near else { return };
        let ink = super::linked::LIT;
        if n.id == w.id {
            let fill = Color32::from_rgba_unmultiplied(ink.r(), ink.g(), ink.b(), 36);
            if w.kind == PlotKind::Histogram {
                let band = Rect::from_x_y_ranges(n.at.x - NEAR_HIST..=n.at.x + NEAR_HIST, seen.map.rect.y_range());
                painter.with_clip_rect(seen.map.rect).rect(band, 0.0, fill, Stroke::new(1.0_f32, ink));
            } else {
                painter.circle(n.at, NEAR, fill, Stroke::new(1.5_f32, ink));
            }
            let mut rows = vec![(format!("{} events here", super::shell::thousands(n.rows.len())), String::new())];
            rows.extend(n.parts.iter().map(|(p, s)| (p.clone(), format!("{s:.0} %"))));
            card(&painter.ctx().clone(), "near_card", n.at, &rows);
        } else {
            for d in marks {
                let x = seen.map.to_screen(*d).x;
                if seen.map.rect.x_range().contains(x) {
                    painter.line_segment([Pos2::new(x, seen.map.rect.bottom()), Pos2::new(x, seen.map.rect.bottom() - 16.0)], Stroke::new(1.0_f32, ink));
                }
            }
        }
    }
}

/// A small table beside the pointer: the first row is its heading. Never under the pointer, never outside the window.
pub(super) fn card(ctx: &egui::Context, id: &str, at: Pos2, rows: &[(String, String)]) {
    let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::new(id)));
    let font = FontId::proportional(12.0);
    let cells: Vec<_> = rows
        .iter()
        .enumerate()
        .map(|(k, (a, b))| {
            let a = if a.chars().count() > 28 { format!("{}…", a.chars().take(27).collect::<String>()) } else { a.clone() };
            (p.layout_no_wrap(a, font.clone(), if k == 0 { theme::muted() } else { theme::text() }), p.layout_no_wrap(b.clone(), font.clone(), theme::text()))
        })
        .collect();
    let (a, b) = cells.iter().fold((0.0f32, 0.0f32), |m, c| (m.0.max(c.0.size().x), m.1.max(c.1.size().x)));
    let size = egui::vec2(a + b + if b > 0.0 { 32.0 } else { 18.0 }, cells.len() as f32 * 18.0 + 10.0);
    let room = ctx.screen_rect().shrink(8.0);
    let min = Pos2::new((at.x + 18.0).min(room.right() - size.x).max(room.left()), if at.y + 14.0 + size.y > room.bottom() { at.y - 14.0 - size.y } else { at.y + 14.0 });
    let rect = Rect::from_min_size(min, size);
    p.rect(rect, 4.0, theme::raised(), Stroke::new(1.0_f32, theme::line()));
    for (i, (l, r)) in cells.into_iter().enumerate() {
        let y = rect.top() + 6.0 + i as f32 * 18.0;
        p.galley(Pos2::new(rect.left() + 9.0, y), l, theme::text());
        p.galley(Pos2::new(rect.right() - 9.0 - r.size().x, y), r, theme::text());
    }
}
