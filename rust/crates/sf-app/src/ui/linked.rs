//! The parts of the Workstation answer each other (demo-v2.3, approved 2026-12-23): the Samples list shows the
//! selected population in every sample, pointing at a population lights its cells on the graphs above it, holding a
//! sample shows it until release, a dragged gate shows old and new percentages, and Undo names what it takes back.
//!
//! Pointing and holding never write to the status line: every status text is a step of the Analysis Log.

use super::{theme, App};
use crate::density::Range;
use crate::session::GraphWindow;
use eframe::egui::{self, Color32, FontId, Pos2, Rect, RichText, Sense, Stroke};
use sf_core::stats;
use sf_gating::{Gate, GateTree, NodeId, NodeKind};
use std::collections::HashMap;

/// The colour of lit cells: not in the pseudocolour ramp, and not the red of the gates.
pub(super) const LIT: Color32 = Color32::from_rgb(0xC2, 0x00, 0x8F);
/// How long the pointer rests on a population before its cells light up, and a sample is held before it shows.
const REST: f64 = 0.26;
const HOLD: f64 = 0.28;
/// Nudges closer together than this are one undo step.
const BURST: f64 = 0.9;
/// Events of the parent a dragged gate is counted on, at most (more: an even part of them, and the result says ≈).
const DRAG_EVENTS: usize = 500_000;

#[derive(Default)]
pub struct State {
    /// Cells are not lit when pointing (the choice is kept in a file beside the theme's).
    pub lit_off: bool,
    /// The population under the pointer in this frame, and since when the pointer has been on it.
    pub(super) under: Option<(usize, NodeId)>,
    over: Option<((usize, NodeId), f64)>,
    /// The population whose cells are lit now.
    pub lit: Option<(usize, NodeId)>,
    press: Option<(usize, f64)>,
    peek: Option<Peek>,
    /// The press that ended a peek is not also a click.
    pub(super) peeked: bool,
    /// Events and % of parent of the selected population per sample, for one version of that sample.
    shares: HashMap<usize, (u64, Vec<String>, Option<(usize, f64)>)>,
    pub(super) moving: Option<Moving>,
    names: HashMap<u64, String>,
    burst: Option<Burst>,
}

impl State {
    pub(super) fn new(lit_off: bool) -> State {
        State { lit_off, ..Default::default() }
    }
}

/// What the graphs showed before a sample was held.
struct Peek {
    windows: Vec<(u64, usize, NodeId, Option<Range>)>,
    tree_sample: usize,
    selected: Option<(usize, NodeId)>,
}

struct Burst {
    gate: (usize, NodeId),
    at: f64,
    before: u64,
    last: u64,
}

/// A gate being dragged: its parent's events, and which of them the gates below it would keep.
pub(super) struct Moving {
    window: u64,
    sample: usize,
    node: NodeId,
    /// The dragged gate's % of parent as last shown beside the pointer.
    pct: Option<f64>,
    points: Vec<(f64, f64)>,
    part: bool,
    /// Name, % of parent before, the row holding its parent, and per event whether the gates below the dragged one
    /// keep it. The first row is the dragged gate itself.
    rows: Vec<(String, f64, usize, Vec<bool>)>,
}

impl Moving {
    /// (name, % before, % now) with the dragged gate at `gate`; rows below it that do not change are left out.
    fn now(&self, gate: &Gate) -> Vec<(String, f64, f64)> {
        let inside: Vec<bool> = self.points.iter().map(|p| gate.contains(p.0, p.1) != gate.invert).collect();
        let kept = |row: usize| self.rows[row].3.iter().zip(&inside).filter(|(a, b)| **a && **b).count() as f64;
        let mut out = Vec::new();
        for (k, (name, was, up, _)) in self.rows.iter().enumerate() {
            let whole = if k == 0 { self.points.len() as f64 } else { kept(*up) };
            let now = if whole > 0.0 { 100.0 * kept(k) / whole } else { 0.0 };
            if k == 0 || (now - was).abs() >= 0.05 {
                out.push((name.clone(), *was, now));
            }
        }
        out.truncate(5);
        out
    }
}

/// The samples whose share stands out: a robust z above 3, as in Gate review. The spread of three or four samples is
/// too weak to say so alone, so with fewer than five the difference must also be 10 points or more.
pub(super) fn odd_samples(shares: &[(usize, f64)]) -> Vec<usize> {
    if shares.len() < 3 {
        return Vec::new();
    }
    let v: Vec<f64> = shares.iter().map(|s| s.1).collect();
    let mid = stats::median(&v);
    let spread = 1.4826 * stats::median(&v.iter().map(|x| (x - mid).abs()).collect::<Vec<_>>());
    shares.iter().filter(|s| spread > 0.0 && (s.1 - mid).abs() / spread > 3.0 && (shares.len() >= 5 || (s.1 - mid).abs() >= 10.0)).map(|s| s.0).collect()
}

/// A status message cut to what was done: "Changed 'CD4+': 100 → 90 events. Ctrl+Z to undo." is "Changed 'CD4+'".
/// Marks inside a quoted name do not end it.
pub(super) fn step_name(status: &str) -> String {
    let mut quoted = false;
    let chars: Vec<(usize, char)> = status.char_indices().collect();
    for (k, &(at, c)) in chars.iter().enumerate() {
        let next = chars.get(k + 1).map(|n| n.1);
        let prev = if k > 0 { Some(chars[k - 1].1) } else { None };
        if c == '\'' && (quoted && next.map_or(true, |n| !n.is_alphanumeric()) || !quoted && prev.map_or(true, |p| !p.is_alphanumeric())) {
            quoted = !quoted;
        }
        let ends = matches!(c, ':' | '.' | ';') && next.map_or(true, char::is_whitespace) || c == ' ' && next == Some('(');
        if ends && !quoted {
            return status[..at].trim().to_string();
        }
    }
    status.trim().to_string()
}

fn pref_path() -> Option<std::path::PathBuf> {
    super::plot_export::prefs_path().map(|p| p.with_file_name("light-cells.txt"))
}

/// The saved choice (cells are lit when nothing is saved).
pub(super) fn load_lit_off() -> bool {
    pref_path().and_then(|p| std::fs::read_to_string(p).ok()).is_some_and(|s| s.trim() == "off")
}

impl App {
    pub(super) fn set_lit(&mut self, on: bool) {
        self.ws.linked.lit_off = !on;
        self.ws.linked.lit = None;
        if let Some(p) = pref_path() {
            let _ = p.parent().map(std::fs::create_dir_all);
            let _ = std::fs::write(p, if on { "on" } else { "off" });
        }
    }

    // ---- the Samples list ---------------------------------------------------------------------------

    /// The selected population's name and path (`None` for All Events and for no selection).
    fn linked_path(&self) -> Option<Vec<String>> {
        let (s, n) = self.session.selected.filter(|(s, n)| *n != GateTree::ROOT && *s < self.session.samples().len())?;
        self.session.tree(s).path(n).ok().filter(|p| !p.is_empty())
    }

    /// The selected population in sample `i`, worked out at most once per change of that sample. `None` = not yet.
    fn share_of(&mut self, i: usize, path: &[String], may_work: bool) -> Option<Option<(usize, f64)>> {
        let v = self.session.version(i);
        if let Some((kv, kp, s)) = self.ws.linked.shares.get(&i) {
            if *kv == v && kp == path {
                return Some(*s);
            }
        }
        if !may_work {
            return None;
        }
        let refs: Vec<&str> = path.iter().map(String::as_str).collect();
        let share = self.session.tree(i).find(&refs).map(|n| {
            let up = self.session.tree(i).parent(n).ok().flatten().unwrap_or(GateTree::ROOT);
            let (c, whole) = (self.session.count(i, n), self.session.count(i, up));
            (c, if whole > 0 { 100.0 * c as f64 / whole as f64 } else { 0.0 })
        });
        self.ws.linked.shares.insert(i, (v, path.to_vec(), share));
        Some(share)
    }

    pub(super) fn samples_list(&mut self, ui: &mut egui::Ui) {
        let n = self.session.samples().len();
        let path = self.linked_path();
        // gating many large files again takes a while: a few per frame, the others follow
        let started = std::time::Instant::now();
        let mut shares: Vec<Option<Option<(usize, f64)>>> = Vec::with_capacity(n);
        if let Some(p) = &path {
            for i in 0..n {
                let s = self.share_of(i, p, started.elapsed().as_millis() < 12);
                shares.push(s);
            }
            if shares.iter().any(Option::is_none) {
                ui.ctx().request_repaint();
            }
        }
        // while its gate is dragged, the list follows
        let live = self.ws.linked.moving.as_ref().filter(|m| self.session.selected == Some((m.sample, m.node))).and_then(|m| m.pct.map(|p| (m.sample, p, m.part)));
        let known: Vec<(usize, f64)> = shares.iter().enumerate().filter_map(|(i, s)| s.flatten().map(|s| (i, s.1))).collect();
        let odd = if shares.iter().all(Option::is_some) { odd_samples(&known) } else { Vec::new() };
        let hope = path.as_ref().and_then(|p| self.session.expected(p));
        let own = self.selected_gate().and_then(|(s, k)| self.shared_by(s, k)).map(|h| h.own.clone()).unwrap_or_default();
        ui.horizontal(|ui| {
            ui.label(RichText::new("Samples").size(12.5).strong());
            let what = match &path {
                Some(p) => format!("% {}{}", p.last().unwrap(), hope.map_or(String::new(), |(a, b)| format!(", {a}–{b}"))),
                None => format!("{n} loaded, events"),
            };
            ui.add(egui::Label::new(RichText::new(what).size(11.5).color(theme::muted())).truncate());
        });
        let names = theme::distinct_names(&self.session.samples().iter().map(|s| s.name.clone()).collect::<Vec<_>>());
        const ROW: f32 = 22.0;
        let tall = ROW * n.min(8) as f32;
        let (now, down) = ui.input(|i| (i.time, i.pointer.primary_down()));
        let mut pick = None;
        let mut held = None;
        egui::ScrollArea::vertical().id_salt("samples_list").max_height(tall).min_scrolled_height(tall).auto_shrink([false, true]).show_rows(ui, ROW - ui.spacing().item_spacing.y, n, |ui, rows| {
            for i in rows {
                let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW - ui.spacing().item_spacing.y), Sense::click());
                if i == self.ws.tree_sample {
                    ui.painter().rect_filled(rect, 5.0, theme::accent_dim());
                } else if resp.hovered() {
                    ui.painter().rect_filled(rect, 5.0, theme::raised());
                }
                if self.gate_over(ui, rect, i, sf_gating::GateTree::ROOT) {
                    ui.painter().rect_stroke(rect.shrink(1.0), 5.0, egui::Stroke::new(1.5_f32, theme::accent()));
                }
                let stands_out = odd.contains(&i);
                let (num, about) = match (&path, shares.get(i)) {
                    (Some(_), _) if live.is_some_and(|l| l.0 == i) => (live.map(|l| format!("{}{:.1}", if l.2 { "≈ " } else { "" }, l.1)).unwrap_or_default(), String::new()),
                    (None, _) => (super::shell::thousands(self.session.samples()[i].n_events), String::new()),
                    (_, Some(Some(Some((c, pct))))) => (format!("{pct:.1}"), format!("\n{} events, {pct:.1}% of parent{}", super::shell::thousands(*c), if stands_out { ". Differs strongly from the other samples." } else { "" })),
                    (_, Some(Some(None))) => ("–".into(), "\nThis sample has no such population.".into()),
                    _ => ("…".into(), String::new()),
                };
                // against what the user expects of it
                let off = hope.and_then(|(a, b)| shares.get(i).copied().flatten().flatten().and_then(|s| if s.1 < a { Some("low") } else if s.1 > b { Some("high") } else { None }));
                let about = match (off, hope) {
                    (Some(_), Some((a, b))) => format!("{about}\nYou expect {a} to {b} %."),
                    _ => about,
                };
                let about = if own.contains(&i) { format!("{about}\nHere {} has its own position.", path.as_ref().and_then(|p| p.last()).map_or("the gate", String::as_str)) } else { about };
                let ink = if stands_out || off.is_some() { theme::warn() } else { theme::muted() };
                let num = ui.painter().text(egui::pos2(rect.right() - 8.0, rect.center().y), egui::Align2::RIGHT_CENTER, num, FontId::monospace(11.5), ink);
                let mut end = num.left() - 6.0;
                if stands_out {
                    let mark = Rect::from_center_size(egui::pos2(end - 6.0, rect.center().y), egui::Vec2::splat(13.0));
                    super::icons::paint(ui.painter(), mark, super::icons::Icon::Warning, ink);
                    end = mark.left() - 4.0;
                }
                for word in [off, own.contains(&i).then_some("own")].into_iter().flatten() {
                    let r = ui.painter().text(egui::pos2(end, rect.center().y), egui::Align2::RIGHT_CENTER, word, FontId::proportional(11.0), theme::warn());
                    end = r.left() - 6.0;
                }
                let font = FontId::proportional(12.5);
                let shown = theme::elide_middle(ui, &names[i], &font, (end - rect.left() - 8.0).max(24.0));
                ui.painter().text(egui::pos2(rect.left() + 8.0, rect.center().y), egui::Align2::LEFT_CENTER, shown, font, theme::text());
                if resp.is_pointer_button_down_on() && down {
                    held = Some(i);
                }
                if resp.clicked() {
                    pick = Some((i, ui.input(|i| i.modifiers.command)));
                }
                resp.on_hover_text(format!("{}{about}\nClick: show it on the graphs. Hold: look at it until you let go. Ctrl+click: only its populations.", self.session.samples()[i].name));
            }
        });
        // hold to look, release to come back
        match held {
            Some(i) if self.ws.linked.peek.is_none() => {
                if self.ws.linked.press.map(|p| p.0) != Some(i) {
                    self.ws.linked.press = Some((i, now));
                    self.ws.linked.peeked = false;
                }
                let since = now - self.ws.linked.press.unwrap().1;
                if self.ws.shared.across.is_some() {
                    // every sample is on screen already
                } else if since >= HOLD && i != self.ws.tree_sample {
                    self.peek_at(i);
                } else {
                    ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64((HOLD - since).max(0.01)));
                }
            }
            Some(_) => {}
            None => self.ws.linked.press = None,
        }
        if let Some((i, only_tree)) = pick {
            if std::mem::take(&mut self.ws.linked.peeked) {
                // the end of a hold
            } else if only_tree {
                self.ws.tree_sample = i;
            } else {
                self.show_sample(i);
            }
        }
    }

    /// Show sample `to` on every graph that shows the panel's current sample. Graphs of other samples stay, so two
    /// samples can still be compared side by side.
    pub fn show_sample(&mut self, to: usize) {
        let from = self.ws.tree_sample;
        if to == from || to >= self.session.samples().len() {
            return;
        }
        if self.ws.shared.across.is_some() {
            self.across_go(to);
            return;
        }
        let path = self.session.selected.filter(|(s, _)| *s == from).and_then(|(s, n)| self.session.tree(s).path(n).ok());
        let ids: Vec<u64> = self.session.windows.iter().filter(|w| w.sample == from).map(|w| w.id).collect();
        let mut missing = Vec::new();
        for id in ids {
            let (_, node) = self.session.window(id).map(|w| (w.id, w.node)).unwrap();
            let p = self.session.tree(from).path(node).unwrap_or_default();
            let refs: Vec<&str> = p.iter().map(String::as_str).collect();
            if !refs.is_empty() && self.session.tree(to).find(&refs).is_none() {
                missing.push(p.join(" ▸ "));
            } else if self.session.retarget_window(id, to).is_ok() {
                if let Some(g) = self.ws.graphs.get_mut(&id) {
                    g.refit = true;
                }
            }
        }
        self.ws.tree_sample = to;
        self.session.selected = path.and_then(|p| self.session.tree(to).find(&p.iter().map(String::as_str).collect::<Vec<_>>())).map(|n| (to, n));
        if !missing.is_empty() {
            missing.dedup();
            let names = |s: usize| self.session.samples()[s].name.trim_end_matches(".fcs").to_string();
            self.fail(format!("{} has no {}: that graph still shows {}.", names(to), missing.join(", "), names(from)));
        }
    }

    fn peek_at(&mut self, i: usize) {
        let from = self.ws.tree_sample;
        let path = self.linked_path();
        let mut windows = Vec::new();
        for k in 0..self.session.windows.len() {
            let (id, node) = (self.session.windows[k].id, self.session.windows[k].node);
            if self.session.windows[k].sample != from {
                continue;
            }
            let p = self.session.tree(from).path(node).unwrap_or_default();
            // a graph whose population the held sample lacks stays as it is
            let to = if p.is_empty() { Some(GateTree::ROOT) } else { self.session.tree(i).find(&p.iter().map(String::as_str).collect::<Vec<_>>()) };
            let Some(to) = to else { continue };
            // the same view, so the two samples can be compared by eye
            windows.push((id, from, node, self.ws.graphs.get(&id).and_then(|g| g.range)));
            (self.session.windows[k].sample, self.session.windows[k].node) = (i, to);
        }
        self.ws.linked.peek = Some(Peek { windows, tree_sample: from, selected: self.session.selected });
        self.ws.tree_sample = i;
        self.session.selected = path.and_then(|p| self.session.tree(i).find(&p.iter().map(String::as_str).collect::<Vec<_>>())).map(|n| (i, n));
    }

    /// Whether a sample is being held.
    pub fn peeking(&self) -> bool {
        self.ws.linked.peek.is_some()
    }

    /// What the status bar says while a sample is held. It never becomes the status itself, so it is not logged.
    pub(super) fn peek_text(&self) -> Option<String> {
        let p = self.ws.linked.peek.as_ref()?;
        let name = |s: usize| self.session.samples()[s].name.trim_end_matches(".fcs").to_string();
        Some(format!("Showing {} while you hold. Release to return to {}.", name(self.ws.tree_sample), name(p.tree_sample)))
    }

    /// Run at the start of every frame: a hold ends wherever the button is released, on any screen.
    pub(super) fn linked_frame(&mut self, ctx: &egui::Context) {
        if self.ws.linked.peek.is_some() && ctx.input(|i| !i.pointer.primary_down() || !i.focused) {
            self.end_peek();
            self.ws.linked.press = None;
            self.ws.linked.peeked = true;
        }
    }

    /// The graphs go back to the sample they showed before one was held.
    pub(super) fn end_peek(&mut self) {
        if let Some(p) = self.ws.linked.peek.take() {
            for (id, sample, node, range) in p.windows {
                if let Some(w) = self.session.window_mut(id) {
                    (w.sample, w.node) = (sample, node);
                }
                if let Some(g) = self.ws.graphs.get_mut(&id) {
                    g.range = range;
                }
            }
            self.ws.tree_sample = p.tree_sample;
            self.session.selected = p.selected;
        }
    }

    // ---- lit cells ------------------------------------------------------------------------------------

    /// After the populations panel is drawn: light the population the pointer has rested on.
    pub(super) fn linked_light(&mut self, ctx: &egui::Context) {
        let l = &mut self.ws.linked;
        let now = ctx.input(|i| i.time);
        let under = l.under.take().filter(|u| !l.lit_off && u.1 != GateTree::ROOT && !ctx.input(|i| i.pointer.any_down()));
        let Some(u) = under else {
            (l.over, l.lit) = (None, None);
            return;
        };
        if l.over.map(|o| o.0) != Some(u) {
            l.over = Some((u, now));
        }
        let since = now - l.over.unwrap().1;
        // once cells are lit, moving to the next row answers at once
        if since >= REST || l.lit.is_some() {
            l.lit = Some(u);
        } else {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64((REST - since).max(0.01)));
        }
    }

    /// The population to light on this graph: only on graphs of the populations above it, where it says something.
    pub(super) fn lit_on(&self, w: &GraphWindow) -> Option<NodeId> {
        let (s, n) = self.ws.linked.lit.filter(|l| l.0 == w.sample && l.1 != w.node)?;
        let mut up = self.session.tree(s).parent(n).ok().flatten();
        while let Some(p) = up {
            if p == w.node {
                return Some(n);
            }
            up = self.session.tree(s).parent(p).ok().flatten();
        }
        None
    }

    // ---- a gate being dragged ---------------------------------------------------------------------------

    fn begin_moving(&mut self, id: u64, w: &GraphWindow, node: NodeId) -> Option<Moving> {
        let rows = self.session.population_rows(w.sample, w.node).ok()?;
        let step = rows.len().div_ceil(DRAG_EVENTS).max(1);
        let rows: Vec<usize> = rows.into_iter().step_by(step).collect();
        let on = |app: &App, g: &Gate| -> Option<Vec<(f64, f64)>> {
            let s = app.session.sample(w.sample);
            let d = s.channels.len();
            let (xi, tx) = (s.channel_index(&g.x_chan)?, g.x_scale.build().ok()?);
            let y = match &g.y_chan {
                Some(y) => Some((s.channel_index(y)?, g.y_scale.build().ok()?)),
                None => None,
            };
            Some(rows.iter().map(|r| (tx.forward(s.events[r * d + xi] as f64), y.as_ref().map_or(0.0, |(yi, ty)| ty.forward(s.events[r * d + yi] as f64)))).collect())
        };
        let gate = |app: &App, n: NodeId| match app.session.tree(w.sample).kind(n) {
            Ok(NodeKind::Gate(g)) => Some(g.clone()),
            _ => None,
        };
        let points = on(self, &gate(self, node)?)?;
        let pct = |app: &mut App, n: NodeId, up: NodeId| 100.0 * app.session.count(w.sample, n) as f64 / app.session.count(w.sample, up).max(1) as f64;
        let name = |app: &App, n: NodeId| app.session.tree(w.sample).name(n).unwrap_or("?").to_string();
        let mut out = vec![(name(self, node), pct(self, node, w.node), 0, vec![true; rows.len()])];
        let mut at = vec![node];
        for n in self.session.tree(w.sample).self_and_descendants(node).unwrap_or_default().into_iter().skip(1).take(12) {
            let Some(up) = self.session.tree(w.sample).parent(n).ok().flatten() else { continue };
            let Some(k) = at.iter().position(|a| *a == up) else { continue };
            // Boolean, event-list and percentile populations do not follow from their own outline alone
            let Some(g) = gate(self, n).filter(|g| !g.is_dynamic() && !matches!(g.kind, sf_gating::GateKind::Indexed(_) | sf_gating::GateKind::CurlyQuad(_))) else { continue };
            let Some(p) = on(self, &g) else { continue };
            let keep: Vec<bool> = p.iter().zip(&out[k].3).map(|(p, up)| *up && g.contains(p.0, p.1) != g.invert).collect();
            out.push((name(self, n), pct(self, n, up), k, keep));
            at.push(n);
        }
        Some(Moving { window: id, sample: w.sample, node, pct: None, points, part: step > 1, rows: out })
    }

    /// (name, % before, % now) for the gate being dragged on this graph and the populations below it.
    pub(super) fn moving_rows(&mut self, id: u64, w: &GraphWindow) -> Option<(Vec<(String, f64, f64)>, bool)> {
        let Some((node, orig, preview)) = self.ws.graphs.get(&id).and_then(|g| g.edit.as_ref()).map(|e| (e.node, e.orig.clone(), e.preview.clone())) else {
            if self.ws.linked.moving.as_ref().is_some_and(|m| m.window == id) {
                self.ws.linked.moving = None;
            }
            return None;
        };
        let gate = preview.filter(|g| *g != orig)?;
        if self.ws.linked.moving.as_ref().map(|m| (m.window, m.node)) != Some((id, node)) {
            self.ws.linked.moving = self.begin_moving(id, w, node);
        }
        let m = self.ws.linked.moving.as_mut()?;
        let rows = m.now(&gate);
        m.pct = rows.first().map(|r| r.2);
        Some((rows, m.part))
    }

    pub(super) fn draw_moving(&mut self, ctx: &egui::Context, id: u64, w: &GraphWindow) {
        let Some((rows, part)) = self.moving_rows(id, w) else { return };
        let Some(at) = ctx.input(|i| i.pointer.interact_pos()) else { return };
        let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("gate_moving")));
        let (font, ink) = (FontId::proportional(12.0), theme::text());
        let line = |s: String, c: Color32| p.layout_no_wrap(s, font.clone(), c);
        let cells: Vec<_> = rows.iter().map(|(n, a, b)| (line(if n.chars().count() > 24 { format!("{}…", n.chars().take(23).collect::<String>()) } else { n.clone() }, ink), line(format!("{a:.1} →"), theme::muted()), line(format!("{}{b:.1}%", if part { "≈ " } else { "" }), ink))).collect();
        let width = |f: &dyn Fn(usize) -> f32| (0..cells.len()).map(f).fold(0.0, f32::max);
        let (a, b, c) = (width(&|i| cells[i].0.size().x), width(&|i| cells[i].1.size().x), width(&|i| cells[i].2.size().x));
        // where the move goes when the button is released
        let node = self.ws.graphs.get(&id).and_then(|g| g.edit.as_ref()).map(|e| e.node);
        let place = node.and_then(|n| self.where_changed(w.sample, n)).map(|(t, only)| if only || ctx.input(|i| i.modifiers.alt) || node.and_then(|n| self.shared_by(w.sample, n)).is_some_and(|h| !self.session.moves_together(&h.group)) { "only in this sample".to_string() } else { t });
        let place = place.map(|t| line(t, theme::muted()));
        let size = egui::vec2((a + b + c + 34.0).max(place.as_ref().map_or(0.0, |g| g.size().x + 18.0)), (cells.len() + place.is_some() as usize) as f32 * 18.0 + 10.0);
        // beside the pointer and below it, never on it, and never outside the window
        let room = ctx.screen_rect().shrink(8.0);
        let min = Pos2::new((at.x + 18.0).min(room.right() - size.x).max(room.left()), if at.y + 14.0 + size.y > room.bottom() { at.y - 14.0 - size.y } else { at.y + 14.0 });
        let rect = Rect::from_min_size(min, size);
        p.rect(rect, 4.0, theme::raised(), Stroke::new(1.0_f32, theme::line()));
        for (i, (n, was, now)) in cells.into_iter().enumerate() {
            let y = rect.top() + 6.0 + i as f32 * 18.0;
            p.galley(Pos2::new(rect.left() + 9.0, y), n, ink);
            p.galley(Pos2::new(rect.left() + 9.0 + a + 10.0 + b - was.size().x, y), was, ink);
            p.galley(Pos2::new(rect.right() - 9.0 - now.size().x, y), now, ink);
        }
        if let Some(g) = place {
            p.galley(Pos2::new(rect.left() + 9.0, rect.bottom() - 21.0), g, theme::muted());
        }
    }

    // ---- undo ---------------------------------------------------------------------------------------------

    /// Nudges in quick succession become one undo step. Call before a nudge (with the time), and after it.
    pub(super) fn nudge_begins(&mut self, gate: (usize, NodeId), now: f64) {
        let seq = self.session.undo_seq();
        let goes_on = self.ws.linked.burst.as_ref().is_some_and(|b| b.gate == gate && (0.0..BURST).contains(&(now - b.at)) && b.last == seq && self.session.undo_steps_after(gate.0, b.before) > 0);
        if goes_on {
            self.ws.linked.burst.as_mut().unwrap().at = now;
        } else {
            self.ws.linked.burst = Some(Burst { gate, at: now, before: seq, last: seq });
        }
    }

    pub(super) fn nudge_ends(&mut self) {
        let Some(before) = self.ws.linked.burst.as_ref().map(|b| b.before) else { return };
        // a gate shared by a group changed in every member
        for s in 0..self.session.samples().len() {
            let k = self.session.undo_steps_after(s, before);
            self.session.squash_undo(s, k);
        }
        let last = self.session.undo_seq();
        self.ws.linked.burst.as_mut().unwrap().last = last;
    }

    /// Remember what the undo steps after `seen` did, from the message that reported them.
    pub(super) fn name_steps(&mut self, seen: u64, status: &str) {
        let name = step_name(status);
        for seq in seen + 1..=self.session.undo_seq() {
            self.ws.linked.names.insert(seq, name.clone());
        }
    }

    /// What Undo (or Redo) would take back (or do again) on a sample; `None` when that is not known.
    pub fn undo_name(&self, sample: usize, redo: bool) -> Option<String> {
        self.session.next_step(sample, redo).and_then(|s| self.ws.linked.names.get(&s)).cloned()
    }

    /// "Undo: Changed 'CD4+'", or just "Undo".
    pub(super) fn undo_label(&self, sample: usize, redo: bool) -> String {
        let verb = if redo { "Redo" } else { "Undo" };
        self.undo_name(sample, redo).map_or(verb.to_string(), |n| format!("{verb}: {n}"))
    }

    /// A step done again keeps its name in every sample it reached.
    pub(super) fn keep_step_names(&mut self, seen: u64, name: Option<String>) {
        if let Some(n) = name {
            for seq in seen + 1..=self.session.undo_seq() {
                self.ws.linked.names.insert(seq, n.clone());
            }
        }
    }

    /// The undo number from before the nudges that are going on.
    pub(super) fn nudge_since(&self) -> Option<u64> {
        self.ws.linked.burst.as_ref().map(|b| b.before)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_is_named_by_what_was_done_and_marks_inside_a_name_do_not_end_it() {
        for (status, name) in [
            ("Changed 'CD4+': 100 → 90 events. Ctrl+Z to undo.", "Changed 'CD4+'"),
            ("Moved 'BV711: CD4 (bright)' (12 events). Ctrl+arrows nudge 0.4%.", "Moved 'BV711: CD4 (bright)'"),
            ("Renamed 'a. b' to 'c'.", "Renamed 'a. b' to 'c'"),
            ("Moved 'Arun's gate: 2' (3 events).", "Moved 'Arun's gate: 2'"),
            ("Applied 0.5 to all", "Applied 0.5 to all"),
            ("", ""),
        ] {
            assert_eq!(step_name(status), name);
        }
    }

    #[test]
    fn a_sample_stands_out_by_robust_z_and_with_few_samples_by_ten_points_too() {
        assert!(odd_samples(&[(0, 50.0), (1, 1.0)]).is_empty(), "two samples cannot say");
        assert!(odd_samples(&[(0, 28.6), (1, 27.3), (2, 37.8)]).is_empty(), "9 points among three samples");
        assert_eq!(odd_samples(&[(0, 48.7), (1, 32.1), (2, 50.0)]), [1]);
        assert_eq!(odd_samples(&[(3, 10.0), (4, 10.2), (5, 9.9), (6, 10.1), (7, 12.0)]), [7], "with five the spread is enough");
        assert!(odd_samples(&[(0, 5.0), (1, 5.0), (2, 5.0), (3, 90.0)]).is_empty(), "no spread, no z: as Gate review");
    }
}
