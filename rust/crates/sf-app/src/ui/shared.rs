//! One gate, shared by every sample (approved 2026-12-23). There is no "this sample / all samples" switch: a gate is
//! the same everywhere unless a sample was given its own position, and that is always visible: in the toolbar's
//! place for it, in the Samples list, in the tree and on the graph. Also here: one graph on every sample side by
//! side (A), the sample that stands out (O), dips for range gates, other channels tried from an axis name, graphs by
//! number, and a result copied as text.

use super::workstation::Tab;
use super::{theme, App};
use crate::density::{PlotKind, Range};
use crate::session::{DrawTarget, GraphWindow, Sharing, ALL_SAMPLES};
use eframe::egui::{self, Color32, FontId, Rect, RichText, Sense};
use sf_core::scale::ScaleSpec;
use sf_gating::{GateKind, GateTree, NodeId, NodeKind};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

#[derive(Default)]
pub struct State {
    /// One graph on every sample, in place of the open graphs.
    pub across: Option<Across>,
    offer: Option<Offer>,
    pub(super) trying: Option<Trying>,
    known: ((u64, u64), HashMap<(usize, NodeId), Option<Rc<Sharing>>>),
}

/// The open graphs, put aside while one of them is shown on every sample.
pub struct Across {
    /// The graph it was opened from.
    source: u64,
    windows: Vec<GraphWindow>,
    detached: HashSet<u64>,
    maxed: Option<u64>,
    sample: usize,
    view: View,
    /// Samples without this population or its channels.
    pub missing: Vec<usize>,
}

impl Across {
    /// The graphs to come back to.
    pub(super) fn kept(&self) -> impl Iterator<Item = u64> + '_ {
        self.windows.iter().map(|w| w.id)
    }
}

/// What every graph of the side-by-side view has in common.
#[derive(Clone, PartialEq)]
struct View {
    x: String,
    y: String,
    kind: PlotKind,
    range: Option<Range>,
}

/// The other choice for a change just reported: only here, or in every sample.
struct Offer {
    status: String,
    seq: u64,
    sample: usize,
    node: NodeId,
    only: bool,
}

/// An axis whose channel is being chosen: pointing at one shows it, a click keeps it.
pub(super) struct Trying {
    pub id: u64,
    pub x_axis: bool,
    pub was: (String, String, ScaleSpec, ScaleSpec),
    pub at: Rect,
    pub fresh: bool,
}

/// A range gate's edges as (index in `xs`) under a point, within `tol`.
fn edge_at(g: &sf_gating::Gate, x: f64, tol: f64) -> Option<usize> {
    if g.kind != GateKind::Interval {
        return None;
    }
    (0..2).filter(|&k| (g.xs[k] - x).abs() <= tol).min_by(|&a, &b| (g.xs[a] - x).abs().total_cmp(&(g.xs[b] - x).abs()))
}

pub(super) fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

impl App {
    pub(super) fn short_sample(&self, s: usize) -> String {
        self.session.samples().get(s).map(|x| x.name.trim_end_matches(".fcs").to_string()).unwrap_or_default()
    }

    pub(super) fn pop_name(&self, s: usize, n: NodeId) -> String {
        if n == GateTree::ROOT { "All Events".into() } else { self.session.tree(s).name(n).unwrap_or("population").to_string() }
    }

    /// "1,234 events, 71.5 % of Single cells"
    pub(super) fn result_text(&mut self, s: usize, n: NodeId) -> String {
        let c = self.session.count(s, n);
        match self.session.tree(s).parent(n).ok().flatten() {
            Some(p) => format!("{} events, {:.1} % of {}", super::shell::thousands(c), 100.0 * c as f64 / self.session.count(s, p).max(1) as f64, self.pop_name(s, p)),
            None => format!("{} events", super::shell::thousands(c)),
        }
    }

    /// The same population in another sample.
    pub(super) fn same_in(&self, (s, n): (usize, NodeId), to: usize) -> Option<NodeId> {
        if s == to || n == GateTree::ROOT {
            return Some(n);
        }
        let p = self.session.tree(s).path(n).ok()?;
        self.session.tree(to).find(&p.iter().map(String::as_str).collect::<Vec<_>>())
    }

    /// The selected gate (not a Boolean population, not All Events).
    pub(super) fn selected_gate(&self) -> Option<(usize, NodeId)> {
        self.session.selected.filter(|&(s, n)| s < self.session.samples().len() && matches!(self.session.tree(s).kind(n), Ok(NodeKind::Gate(g)) if !matches!(g.kind, GateKind::Indexed(_))))
    }

    /// Where a gate is shared, worked out once per change of the gating.
    pub(super) fn shared_by(&mut self, s: usize, n: NodeId) -> Option<Rc<Sharing>> {
        let now = (self.session.undo_seq(), (0..self.session.samples().len()).map(|i| self.session.version(i)).sum());
        if self.ws.shared.known.0 != now {
            self.ws.shared.known = (now, HashMap::new());
        }
        if let Some(k) = self.ws.shared.known.1.get(&(s, n)) {
            return k.clone();
        }
        let h = self.session.sharing(s, n).map(Rc::new);
        self.ws.shared.known.1.insert((s, n), h.clone());
        h
    }

    /// Where a gate stands, in words, and whether samples differ.
    pub fn share_words(&mut self, s: usize, n: NodeId) -> (String, bool) {
        let total = self.session.samples().len();
        let Some(h) = self.shared_by(s, n) else { return (if total > 1 { "only in this sample".into() } else { String::new() }, false) };
        if h.own.contains(&s) {
            return ("own position here".into(), true);
        }
        if !h.own.is_empty() {
            return (plural(h.own.len(), "sample differs", "samples differ"), true);
        }
        let k = h.samples.len();
        (if total == 1 { String::new() } else if h.group != ALL_SAMPLES { format!("same in {k} of {}", h.group) } else if k == total { format!("same in all {k}") } else { format!("same in {k} of {total}") }, false)
    }

    // ---- what changed and where, with the other choice one click away --------------------------------

    /// Report a change of a gate made after undo step `seq`: where it was made, what it gives here, and the link to
    /// the other choice. `before` is the count before.
    pub(super) fn tell_gate(&mut self, s: usize, n: NodeId, seq: u64, before: usize) {
        let name = self.pop_name(s, n);
        let Some((place, only)) = self.where_changed(s, n) else {
            let after = self.session.count(s, n);
            self.status = format!("Changed '{name}': {before} → {after} events. Ctrl+Z to undo.");
            return;
        };
        self.status = format!("Changed '{name}' {place}: {}. Ctrl+Z to undo.", self.result_text(s, n));
        self.offer_other(s, n, seq, only);
    }

    pub(super) fn offer_other(&mut self, s: usize, n: NodeId, seq: u64, only: bool) {
        self.ws.shared.offer = Some(Offer { status: self.status.clone(), seq, sample: s, node: n, only });
    }

    /// "in all 3 samples", "in 2 samples, 1 keeps its own" or "only in S1" (then true); `None` for a gate not shared.
    pub(super) fn where_changed(&mut self, s: usize, n: NodeId) -> Option<(String, bool)> {
        let h = self.shared_by(s, n).filter(|h| h.samples.len() > 1)?;
        let (only, k) = (h.own.contains(&s), h.own.len());
        let place = if only {
            format!("only in {}", self.short_sample(s))
        } else {
            let n = h.samples.len() - k;
            let all = if k == 0 && n == self.session.samples().len() { format!("all {n} samples") } else { plural(n, "sample", "samples") };
            format!("{all}{}", if k > 0 { format!(", {k} {}", if k == 1 { "keeps its own" } else { "keep their own" }) } else { String::new() })
        };
        Some((if only { place } else { format!("in {place}") }, only))
    }

    /// The link after Undo in the status bar, when the reported change could also have been made the other way.
    pub(super) fn share_offer(&self) -> Option<String> {
        let o = self.ws.shared.offer.as_ref().filter(|o| o.status == self.status && self.session.changed_since(o.seq))?;
        Some(if o.only { format!("Use in all {} samples", self.session.samples().len()) } else { format!("Only in {}", self.short_sample(o.sample)) })
    }

    pub fn take_share_offer(&mut self) {
        let Some(o) = self.ws.shared.offer.take().filter(|o| o.status == self.status) else { return };
        if o.only {
            self.share_everywhere(o.sample, o.node);
            return;
        }
        self.session.keep_only_in(o.sample, o.seq);
        self.tell_gate(o.sample, o.node, o.seq, 0);
        // the step is still there (in this sample alone), so Undo stays on offer under its new name
        let status = self.status.clone();
        self.name_steps(o.seq, &status);
        self.undo_offer = Some((status, o.seq));
        self.redraw_graphs();
    }

    pub(super) fn redraw_graphs(&mut self) {
        for g in self.ws.graphs.values_mut() {
            g.key = 0;
        }
    }

    /// Make this sample's position the shared one.
    pub fn share_everywhere(&mut self, s: usize, n: NodeId) {
        let name = self.pop_name(s, n);
        match self.session.share_position(s, n) {
            Ok(k) => self.status = format!("'{name}' now has this position in {} samples: {}. Ctrl+Z to undo.", k + 1, self.result_text(s, n)),
            Err(e) => self.fail(e),
        }
        self.redraw_graphs();
    }

    /// Give this sample its own position, or take it away again.
    pub fn share_own(&mut self, s: usize, n: NodeId) {
        if self.shared_by(s, n).is_some_and(|h| h.own.contains(&s)) {
            return self.share_back(s, n, Some(s));
        }
        let (name, at) = (self.pop_name(s, n), self.short_sample(s));
        match self.session.give_own(s, n) {
            Ok(()) => self.status = format!("'{name}' can now be moved in {at} without moving it elsewhere. Ctrl+Z to undo."),
            Err(e) => self.fail(e),
        }
    }

    /// Put one sample, or every sample with its own position, back to the shared one.
    pub fn share_back(&mut self, s: usize, n: NodeId, which: Option<usize>) {
        let name = self.pop_name(s, n);
        match self.session.back_to_shared(s, n, which) {
            Ok(0) => self.status = format!("'{name}' has no own position in any sample."),
            Ok(k) => {
                let place = which.map_or_else(|| plural(k, "sample", "samples"), |w| self.short_sample(w));
                self.status = format!("'{name}' is back to the shared position in {place}: {}. Ctrl+Z to undo.", self.result_text(s, n));
            }
            Err(e) => self.fail(e),
        }
        self.redraw_graphs();
    }

    // ---- dips --------------------------------------------------------------------------------------------

    /// Double-click on an edge of a range gate: it goes to the nearest dip.
    pub(super) fn settle_edge_at(&mut self, w: &GraphWindow, x: f64, tol: f64) -> bool {
        let kids = self.session.tree(w.sample).children(w.node).map(|c| c.to_vec()).unwrap_or_default();
        let hit = kids.iter().rev().find_map(|&k| match self.session.tree(w.sample).kind(k) {
            Ok(NodeKind::Gate(g)) if super::graph::gate_on_axes(g, w) => edge_at(g, x, tol).map(|e| (k, e)),
            _ => None,
        });
        let Some((k, e)) = hit else { return false };
        self.settle_edge(w.sample, k, e);
        true
    }

    pub fn settle_edge(&mut self, s: usize, n: NodeId, edge: usize) {
        self.session.selected = Some((s, n));
        let Some(at) = self.session.dip_near(s, n, edge) else {
            self.say("No clear dip near this edge, so it stays.");
            return;
        };
        let Some(mut g) = self.session.gate_of(s, n) else { return };
        g.xs[edge] = at;
        let (seq, before) = (self.session.undo_seq(), self.session.count(s, n));
        match self.session.edit_gate(s, n, g) {
            Ok(_) => self.tell_gate(s, n, seq, before),
            Err(e) => self.fail(format!("Could not change the gate: {e}")),
        }
        self.redraw_graphs();
    }

    /// Fit a range gate's edges to the dip in each sample on its own; a sample without a clear dip is left alone.
    pub fn fit_to_dips(&mut self, s: usize, n: NodeId) {
        let name = self.pop_name(s, n);
        let Some(h) = self.shared_by(s, n) else { return };
        let (mut moved, mut none) = (Vec::new(), Vec::new());
        for &k in &h.samples {
            let Some(node) = self.same_in((s, n), k) else { continue };
            let Some(mut g) = self.session.gate_of(k, node) else { continue };
            let dips: Vec<Option<f64>> = (0..2).map(|e| self.session.dip_near(k, node, e)).collect();
            if dips.iter().all(Option::is_none) {
                none.push(k);
                continue;
            }
            (0..2).for_each(|e| g.xs[e] = dips[e].unwrap_or(g.xs[e]));
            moved.push((k, node, g));
        }
        if moved.is_empty() {
            self.fail(format!("No clear dip near an edge of '{name}' in any sample. Nothing was moved."));
            return;
        }
        let k = moved.len();
        let done = self.session.only_here(|x| moved.into_iter().try_for_each(|(k, node, g)| x.edit_gate(k, node, g).map(|_| ())));
        if let Err(e) = done {
            self.fail(format!("Could not change the gate: {e}"));
            return;
        }
        let left = if none.is_empty() { String::new() } else { format!(". No clear dip in {}: left as it was", none.iter().take(4).map(|&i| self.short_sample(i)).collect::<Vec<_>>().join(", ") + if none.len() > 4 { " and others" } else { "" }) };
        self.show_across();
        self.status = format!("'{name}' fitted to the dip in {}{left}. Ctrl+Z to undo.", plural(k, "sample", "samples"));
        self.redraw_graphs();
    }

    // ---- the toolbar's place, the menus, the Inspector -----------------------------------------------------

    pub(super) fn share_button(&mut self, ui: &mut egui::Ui) {
        let n = self.session.samples().len();
        let (name, words, differs) = match self.selected_gate() {
            Some((s, k)) => {
                let (w, d) = self.share_words(s, k);
                (self.pop_name(s, k), w, d)
            }
            None => ("Gates".into(), match &self.session.draw_target {
                DrawTarget::Group(g) if g == ALL_SAMPLES => if n > 1 { format!("shared by all {n} samples") } else { String::new() },
                DrawTarget::Group(g) => format!("new ones go to {g}"),
                DrawTarget::ThisSample => "new ones only here".into(),
            }, false),
        };
        let name = theme::elide_middle(ui, &name, &FontId::proportional(13.0), 96.0);
        let mut text = egui::text::LayoutJob::default();
        let part = |c: Color32| egui::TextFormat { font_id: FontId::proportional(13.0), color: c, ..Default::default() };
        text.append(&name, 0.0, part(theme::text()));
        if !words.is_empty() {
            text.append(&words, 7.0, part(if differs { theme::warn() } else { theme::muted() }));
        }
        text.append("⏷", 6.0, part(theme::muted()));
        ui.menu_button(text, |ui| self.share_items(ui)).response.on_hover_text("A gate is the same in every sample. Alt+drag moves it only in the sample you see.");
    }

    /// Where the selected gate is shared, and what can be done about it (toolbar, Gate menu).
    pub(super) fn share_items(&mut self, ui: &mut egui::Ui) {
        ui.set_min_width(250.0);
        let total = self.session.samples().len();
        let key = |t: String, k: &str| egui::Button::new(t).shortcut_text(k.to_string());
        let tick = |on: bool, t: &str| format!("{}{t}", if on { "✔ " } else { "" });
        let across = self.ws.shared.across.is_some();
        let gate = self.selected_gate();
        match gate {
            Some((s, n)) => {
                let (w, _) = self.share_words(s, n);
                ui.label(RichText::new(format!("{}{}", self.pop_name(s, n), if w.is_empty() { String::new() } else { format!(" · {w}") })).color(theme::muted()));
            }
            None => {
                ui.label(RichText::new("Select a gate to see where it is shared").color(theme::muted()));
            }
        }
        if ui.add_enabled(total > 1, key(tick(across, if gate.is_some() { "See it on every sample" } else { "See this graph on every sample" }), "A")).clicked() {
            ui.close_menu();
            self.toggle_across();
        }
        if let Some((s, n)) = gate {
            ui.separator();
            match self.shared_by(s, n) {
                Some(h) => {
                    let (own, k) = (h.own.contains(&s), h.own.len());
                    if ui.add_enabled(h.samples.len() > 1, key(tick(own, &format!("Own position in {}", self.short_sample(s))), "Alt+drag")).clicked() {
                        ui.close_menu();
                        self.share_own(s, n);
                    }
                    if ui.add_enabled(own, egui::Button::new(format!("Use this position in all {} samples", h.samples.len()))).clicked() {
                        ui.close_menu();
                        self.share_everywhere(s, n);
                    }
                    if ui.add_enabled(k > 0, egui::Button::new("Put every sample back to the shared position")).clicked() {
                        ui.close_menu();
                        self.share_back(s, n, None);
                    }
                    if self.session.gate_of(s, n).is_some_and(|g| g.kind == GateKind::Interval) && ui.button("Fit its edges to the dip in each sample").clicked() {
                        ui.close_menu();
                        self.fit_to_dips(s, n);
                    }
                }
                None => {
                    if ui.add_enabled(total > 1, egui::Button::new(format!("Share it with all {total} samples"))).clicked() {
                        ui.close_menu();
                        self.gate_apply_group(s, n, ALL_SAMPLES);
                    }
                }
            }
        }
        if let Some(h) = gate.and_then(|(s, n)| self.shared_by(s, n)) {
            self.together_box(ui, &h.group);
        }
        ui.separator();
        ui.menu_button("A gate drawn next goes to", |ui| {
            if self.draw_target_items(ui) {
                ui.close_menu();
            }
        });
    }

    /// A workspace saved while a move stayed in one sample keeps that until the user ticks this; nothing is shown otherwise.
    pub(super) fn together_box(&mut self, ui: &mut egui::Ui, group: &str) {
        let mut on = self.session.moves_together(group);
        if on || !ui.checkbox(&mut on, "Moving a gate moves it in every sample").on_hover_text("This workspace was saved with a move changing one sample only.").clicked() {
            return;
        }
        match self.session.groups.iter_mut().find(|g| g.name == group) {
            Some(g) => g.synced = true,
            None => self.session.all_synced = true,
        }
    }

    /// The Inspector's "Where it is shared", for the population a graph shows (or the gate selected on it).
    pub(super) fn share_section(&mut self, ui: &mut egui::Ui, w: &GraphWindow) {
        let Some((s, n)) = self.selected_gate().filter(|g| g.0 == w.sample) else { return };
        let Some(h) = self.shared_by(s, n).filter(|h| h.samples.len() > 1) else { return };
        ui.add_space(6.0);
        theme::section(ui, "Where it is shared");
        let name = self.pop_name(s, n);
        let text = if h.own.is_empty() {
            let how = if self.session.moves_together(&h.group) { "Alt+drag gives the sample you see its own position." } else { "In this workspace a drag moves only the sample you see." };
            format!("{name}: the same in {} samples. {how}", h.samples.len())
        } else {
            let who: Vec<String> = h.own.iter().take(6).map(|&i| self.short_sample(i)).collect();
            format!("{name}: own position in {}{}. The other samples share one.", who.join(", "), if h.own.len() > 6 { format!(" and {} more", h.own.len() - 6) } else { String::new() })
        };
        ui.add(egui::Label::new(RichText::new(text).size(12.0)).wrap());
        if self.ws.shared.across.is_some() && h.own.is_empty() {
            return;
        }
        ui.horizontal(|ui| {
            if self.ws.shared.across.is_none() && ui.button("See on every sample").clicked() {
                self.toggle_across();
            }
            if !h.own.is_empty() && ui.button("Back to shared").clicked() {
                self.share_back(s, n, None);
            }
        });
    }

    // ---- one graph on every sample -------------------------------------------------------------------------

    pub fn toggle_across(&mut self) {
        if self.ws.shared.across.is_some() {
            self.leave_across();
            self.say("Back to your graphs.");
        } else {
            self.show_across();
        }
    }

    fn show_across(&mut self) {
        if self.ws.shared.across.is_some() {
            return;
        }
        self.end_looks();
        // the graph the selected gate is drawn on, else the active one
        let gate = self.selected_gate();
        let on = gate.and_then(|(s, n)| {
            let g = self.session.gate_of(s, n)?;
            let up = self.session.tree(s).parent(n).ok().flatten()?;
            self.session.windows.iter().find(|w| w.sample == s && w.node == up && super::graph::gate_on_axes(&g, w)).map(|w| w.id)
        });
        let Some(src) = on.or_else(|| self.active_graph()).and_then(|id| self.session.window(id).cloned()) else {
            self.say("Open a graph first, then A shows it on every sample.");
            return;
        };
        let total = self.session.samples().len();
        if total < 2 {
            self.say("There is only one sample.");
            return;
        }
        let channels = [Some(&src.x_chan), (src.kind != PlotKind::Histogram).then_some(&src.y_chan)];
        let (at, missing): (Vec<_>, Vec<_>) = (0..total)
            .map(|s| (s, self.same_in((src.sample, src.node), s).filter(|_| channels.iter().flatten().all(|c| self.session.sample(s).channel_index(c).is_some()))))
            .partition(|x| x.1.is_some());
        let at: Vec<(usize, NodeId)> = at.into_iter().map(|(s, n)| (s, n.unwrap())).collect();
        let missing: Vec<usize> = missing.into_iter().map(|x| x.0).collect();
        let (range, plot, style) = self.ws.graphs.get(&src.id).map(|g| (g.range, g.plot.clone(), Some(g.style.clone()))).unwrap_or_default();
        let windows = self.session.spread_window(&src, &at);
        for k in 0..self.session.windows.len() {
            let (id, s) = (self.session.windows[k].id, self.session.windows[k].sample);
            // a gate drawn on this sample's own scale is shown on that scale
            if let Some(g) = gate.and_then(|x| self.same_in(x, s)).and_then(|n| self.session.gate_of(s, n)).filter(|g| g.x_chan == src.x_chan) {
                let w = &mut self.session.windows[k];
                w.x_scale = g.x_scale.clone();
                if g.y_chan.as_ref() == Some(&src.y_chan) {
                    w.y_scale = g.y_scale.clone();
                }
            }
            let mut g = super::graph::GraphUi::new();
            (g.range, g.plot, g.refit) = (range, plot.clone(), range.is_none());
            if let Some(st) = &style {
                g.style = st.clone();
            }
            self.ws.graphs.insert(id, g);
        }
        let here = self.session.windows.iter().find(|w| w.sample == src.sample).map(|w| w.id);
        self.ws.shared.across = Some(Across { source: src.id, windows, detached: std::mem::take(&mut self.ws.detached), maxed: self.ws.maxed.take(), sample: self.ws.tree_sample, view: View { x: src.x_chan.clone(), y: src.y_chan.clone(), kind: src.kind, range }, missing });
        self.ws.tree_sample = src.sample;
        if let Some(id) = here {
            self.ws.tab = Tab::Graph(id);
            self.ws.explore.reveal_graph = Some(id);
        }
        let what = gate.filter(|_| on.is_some()).map(|(s, n)| self.pop_name(s, n));
        self.say(match what {
            Some(g) => format!("{g} on every sample. Drag it to move it everywhere, Alt+drag for one sample. Esc goes back."),
            None => format!("{} on every sample. Esc goes back.", self.pop_name(src.sample, src.node)),
        });
    }

    /// Put the user's own graphs in place for a moment (call it twice).
    pub(super) fn swap_across(&mut self) {
        if let Some(a) = self.ws.shared.across.as_mut() {
            std::mem::swap(&mut a.windows, &mut self.session.windows);
        }
    }

    /// Show another sample while one graph is on every sample: its graph becomes the active one.
    pub(super) fn across_go(&mut self, to: usize) {
        let sel = self.session.selected.and_then(|sel| self.same_in(sel, to));
        self.session.selected = sel.map(|n| (to, n));
        self.ws.tree_sample = to;
        if let Some(id) = self.session.windows.iter().find(|w| w.sample == to).map(|w| w.id) {
            self.ws.tab = Tab::Graph(id);
            if self.ws.maxed.is_some() {
                self.ws.maxed = Some(id);
            }
            self.ws.explore.reveal_graph = Some(id);
        }
    }

    pub(super) fn leave_across(&mut self) {
        let Some(a) = self.ws.shared.across.take() else { return };
        let made: Vec<u64> = self.session.windows.iter().map(|w| w.id).collect();
        made.iter().for_each(|id| {
            self.ws.graphs.remove(id);
        });
        let axes = self.session.windows.first().map(|w| (w.x_chan.clone(), w.y_chan.clone(), w.x_scale.clone(), w.y_scale.clone(), w.kind));
        self.session.put_back_windows(a.windows);
        // axes chosen while it was on every sample stay with the graph
        if let (Some((x, y, xs, ys, kind)), Some(w)) = (axes, self.session.window_mut(a.source)) {
            if (&w.x_chan, &w.y_chan, w.kind) != (&x, &y, kind) {
                (w.x_chan, w.y_chan, w.x_scale, w.y_scale, w.kind) = (x, y, xs, ys, kind);
                self.refit_window(a.source);
            }
        }
        self.ws.detached = a.detached;
        self.ws.maxed = a.maxed.filter(|m| self.session.window(*m).is_some());
        if self.ws.tab != Tab::Overview {
            self.ws.tab = if self.session.window(a.source).is_some() { Tab::Graph(a.source) } else { self.session.windows.last().map_or(Tab::Overview, |w| Tab::Graph(w.id)) };
        }
        let to = a.sample.min(self.session.samples().len().saturating_sub(1));
        self.session.selected = self.session.selected.and_then(|sel| self.same_in(sel, to)).map(|n| (to, n));
        self.ws.tree_sample = to;
        self.ws.explore.reveal_graph = Some(a.source);
        self.redraw_graphs();
    }

    /// Axes, plot type and view stay the same on every sample: what one graph changes, all follow.
    fn across_follow(&mut self) {
        let Some(a) = &self.ws.shared.across else { return };
        let was = a.view.clone();
        let view = |app: &App, w: &GraphWindow| View { x: w.x_chan.clone(), y: w.y_chan.clone(), kind: w.kind, range: app.ws.graphs.get(&w.id).and_then(|g| g.range) };
        let changed = self.session.windows.iter().find_map(|w| {
            let v = view(self, w);
            (v != was && v.range.is_some()).then(|| (w.clone(), v))
        });
        let Some((from, now)) = changed else { return };
        let axes = (&now.x, &now.y, now.kind) != (&was.x, &was.y, was.kind);
        for k in 0..self.session.windows.len() {
            let (id, s) = (self.session.windows[k].id, self.session.windows[k].sample);
            if axes && id != from.id && [&now.x, &now.y].iter().all(|c| self.session.sample(s).channel_index(c).is_some()) {
                let (xs, ys) = (if now.x == was.x { self.session.windows[k].x_scale.clone() } else { self.session.default_scale_of(s, &now.x) }, if now.y == was.y { self.session.windows[k].y_scale.clone() } else { self.session.default_scale_of(s, &now.y) });
                let w = &mut self.session.windows[k];
                (w.x_chan, w.y_chan, w.x_scale, w.y_scale, w.kind) = (now.x.clone(), now.y.clone(), xs, ys, now.kind);
            }
            if let Some(g) = self.ws.graphs.get_mut(&id) {
                g.range = now.range;
                g.refit = false;
            }
        }
        self.ws.shared.across.as_mut().unwrap().view = now;
    }

    /// The bar's sentence while one graph is on every sample; true when the user goes back.
    pub(super) fn across_bar(&mut self, ui: &mut egui::Ui) -> bool {
        let n = self.session.windows.len();
        let what = self.across_gate().map(|(s, k)| self.pop_name(s, k)).or_else(|| self.session.windows.first().map(|w| (w.sample, w.node)).map(|(s, k)| self.pop_name(s, k))).unwrap_or_default();
        let missing = self.ws.shared.across.as_ref().map(|a| a.missing.clone()).unwrap_or_default();
        ui.label(RichText::new(format!("{what} on {}", plural(n, "sample", "samples"))).size(12.5).strong());
        if !missing.is_empty() {
            ui.label(RichText::new(format!("{} not", plural(missing.len(), "has it", "have it"))).size(11.5).color(theme::muted())).on_hover_text(missing.iter().map(|&s| self.short_sample(s)).collect::<Vec<_>>().join("\n"));
        }
        ui.button(RichText::new("Back to your graphs").size(12.0)).on_hover_text("Esc or A").clicked()
    }

    /// The selected gate when it is drawn on the side-by-side graphs.
    fn across_gate(&self) -> Option<(usize, NodeId)> {
        let (s, n) = self.selected_gate()?;
        let g = self.session.gate_of(s, n)?;
        let up = self.session.tree(s).parent(n).ok().flatten()?;
        self.session.windows.iter().any(|w| w.sample == s && w.node == up && super::graph::gate_on_axes(&g, w)).then_some((s, n))
    }

    pub(super) fn across_grid(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        self.across_follow();
        let ids: Vec<u64> = self.session.windows.iter().map(|w| w.id).collect();
        let (gap, area) = (6.0, ui.available_rect_before_wrap().shrink(6.0));
        let cols = ids.len().min(3).max(1);
        let rows = ids.len().div_ceil(cols);
        let w = ((area.width() - gap * (cols as f32 - 1.0)) / cols as f32).max(200.0);
        // every row when they fit; with many samples a readable size and scrolling
        let h = ((area.height() - gap * (rows as f32 - 1.0)) / rows as f32).max(240.0).min((w + 60.0).max(260.0));
        let gate = self.across_gate();
        let shares = gate.map(|g| (0..self.session.samples().len()).filter_map(|s| {
            let n = self.same_in(g, s)?;
            let up = self.session.tree(s).parent(n).ok().flatten()?;
            let whole = self.session.count(s, up);
            Some((s, if whole > 0 { 100.0 * self.session.count(s, n) as f64 / whole as f64 } else { 0.0 }))
        }).collect::<Vec<_>>()).unwrap_or_default();
        let odd = super::linked::odd_samples(&shares);
        let reveal = self.ws.explore.reveal_graph.take();
        theme::keep_scroll(ui, egui::ScrollArea::both().id_salt("across_grid").auto_shrink([false, false]), |ui| {
            let origin = ui.cursor().min + egui::Vec2::splat(6.0);
            ui.allocate_space(egui::vec2(cols as f32 * (w + gap), rows as f32 * (h + gap) + 6.0));
            for (k, id) in ids.iter().enumerate() {
                let rect = Rect::from_min_size(origin + egui::vec2((k % cols) as f32 * (w + gap), (k / cols) as f32 * (h + gap)), egui::vec2(w, h));
                if reveal == Some(*id) {
                    ui.scroll_to_rect(rect, None);
                }
                // only what is in view is worked out and kept: 200 samples would not fit in memory
                if ui.clip_rect().intersects(rect) {
                    self.graph_tile(ui, ctx, *id, rect);
                    if let (Some(g), Some(s)) = (gate, self.session.window(*id).map(|w| w.sample)) {
                        self.across_head(ui, rect, g, s, shares.iter().find(|x| x.0 == s).map(|x| x.1), odd.contains(&s));
                    }
                } else if let Some(g) = self.ws.graphs.get_mut(id) {
                    g.forget_points();
                }
            }
        });
    }

    /// The gate's share on one sample's graph header, with its marks.
    fn across_head(&mut self, ui: &mut egui::Ui, tile: Rect, gate: (usize, NodeId), s: usize, share: Option<f64>, odd: bool) {
        let own = self.shared_by(gate.0, gate.1).is_some_and(|h| h.own.contains(&s));
        let Some(v) = share else { return };
        // the sample and its share, in place of the header's own words (the population is the same on every graph)
        let ink = if odd || own { theme::warn() } else { theme::text() };
        let text = format!("{v:.1} %{}{}", if own { "  own" } else { "" }, if odd { "  stands out" } else { "" });
        let g = ui.painter().layout_no_wrap(text, FontId::proportional(12.0), ink);
        let room = Rect::from_min_max(tile.min + egui::vec2(3.0, 3.0), egui::pos2(tile.right() - 58.0, tile.top() + 27.0));
        ui.painter().rect_filled(room, 0.0, theme::panel_2());
        let y = room.center().y;
        let at = egui::pos2(room.right() - 4.0 - g.size().x, y - g.size().y / 2.0);
        let font = FontId::proportional(12.5);
        let names = theme::distinct_names(&self.session.samples().iter().map(|s| s.name.clone()).collect::<Vec<_>>());
        let who = theme::elide_middle(ui, &names[s], &font, at.x - room.left() - 14.0);
        ui.painter().galley(at, g, ink);
        ui.painter().text(egui::pos2(room.left() + 6.0, y), egui::Align2::LEFT_CENTER, who, font, theme::text());
    }

    // ---- the odd one out ------------------------------------------------------------------------------------

    pub fn next_odd(&mut self) {
        let Some((s, n)) = self.session.selected.filter(|x| x.1 != GateTree::ROOT) else {
            self.say("Select a population first; O then goes to the samples where it stands out.");
            return;
        };
        let total = self.session.samples().len();
        let mut shares = Vec::new();
        for i in 0..total {
            let Some(k) = self.same_in((s, n), i) else { continue };
            let up = self.session.tree(i).parent(k).ok().flatten().unwrap_or(GateTree::ROOT);
            let whole = self.session.count(i, up);
            shares.push((i, if whole > 0 { 100.0 * self.session.count(i, k) as f64 / whole as f64 } else { 0.0 }));
        }
        let name = self.pop_name(s, n);
        let odd = super::linked::odd_samples(&shares);
        let now = self.ws.tree_sample;
        let Some(to) = (1..=total).map(|k| (now + k) % total).find(|i| odd.contains(i)) else {
            self.say(if shares.len() < 3 { format!("Three samples with {name} are needed to say which one stands out.") } else { format!("No sample stands out for {name}.") });
            return;
        };
        if to != now {
            if let Some(k) = self.same_in((s, n), to) {
                self.go_to(to, k);
            }
        }
        let mid = sf_core::stats::median(&shares.iter().map(|x| x.1).collect::<Vec<_>>());
        let v = shares.iter().find(|x| x.0 == to).map_or(0.0, |x| x.1);
        self.say(format!("{}: {name} is {v:.1} %, the middle sample has {mid:.1} %.{}", self.short_sample(to), if to == now { " It is the only one." } else { "" }));
    }

    // ---- graphs by number -------------------------------------------------------------------------------------

    /// Graph `k` (from 0) large, and back; with one graph on every sample, sample `k`.
    pub fn graph_by_number(&mut self, k: usize) {
        let ids: Vec<u64> = self.session.windows.iter().map(|w| w.id).filter(|id| !self.ws.detached.contains(id)).collect();
        let Some(&id) = ids.get(k) else { return };
        self.ws.maxed = if self.ws.maxed == Some(id) { None } else { Some(id) };
        self.ws.tab = Tab::Graph(id);
        self.ws.explore.reveal_graph = Some(id);
    }

    /// The selected result as one line of text: "Live: 71.5 % of Single cells (1,234 events), sample 1".
    pub fn result_line(&mut self, s: usize, n: NodeId) -> String {
        let c = super::shell::thousands(self.session.count(s, n));
        let name = self.pop_name(s, n);
        match self.session.tree(s).parent(n).ok().flatten() {
            Some(p) => format!("{name}: {:.1} % of {} ({c} events), {}", 100.0 * self.session.count(s, n) as f64 / self.session.count(s, p).max(1) as f64, self.pop_name(s, p), self.short_sample(s)),
            None => format!("{name}: {c} events, {}", self.short_sample(s)),
        }
    }

    // ---- other channels, tried by pointing at them --------------------------------------------------------------

    /// An axis name on a graph: a click opens the channels beside the graph.
    pub(super) fn axis_name(&mut self, ui: &mut egui::Ui, id: u64, x_axis: bool, rect: Rect) {
        let r = ui.interact(rect.expand(2.0), egui::Id::new(("axis_name", id, x_axis)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("Click to try other channels");
        if r.hovered() {
            ui.painter().line_segment([rect.left_bottom(), rect.right_bottom()], egui::Stroke::new(1.0_f32, Color32::from_gray(60)));
        }
        if r.clicked() {
            self.try_channels(id, x_axis, rect);
        }
    }

    /// Open the channels of an axis beside the graph (or close them when they are open).
    pub(super) fn try_channels(&mut self, id: u64, x_axis: bool, rect: Rect) {
        let open = self.ws.shared.trying.as_ref().is_some_and(|t| t.id == id && t.x_axis == x_axis);
        self.stop_trying();
        if !open {
            let Some(w) = self.session.window(id).cloned() else { return };
            self.ws.tab = Tab::Graph(id);
            self.ws.shared.trying = Some(Trying { id, x_axis, was: (w.x_chan.clone(), w.y_chan.clone(), w.x_scale.clone(), w.y_scale.clone()), at: self.ws.graphs.get(&id).and_then(|g| g.canvas_rect).unwrap_or(rect), fresh: true });
        }
    }

    /// Close the channel list; the graph shows what it showed before.
    pub(super) fn stop_trying(&mut self) {
        if let Some(t) = self.ws.shared.trying.take() {
            self.show_axes(t.id, t.was);
        }
    }

    pub(super) fn show_axes(&mut self, id: u64, axes: (String, String, ScaleSpec, ScaleSpec)) {
        let Some(w) = self.session.window_mut(id) else { return };
        if (&w.x_chan, &w.y_chan) != (&axes.0, &axes.1) {
            (w.x_chan, w.y_chan, w.x_scale, w.y_scale) = axes;
            w.drawing.cancel();
            self.refit_window(id);
        }
    }

    pub(super) fn trying_list(&mut self, ctx: &egui::Context) {
        let Some(t) = &self.ws.shared.trying else { return };
        let (id, x_axis, was, at, fresh) = (t.id, t.x_axis, t.was.clone(), t.at, t.fresh);
        let Some(w) = self.session.window(id).cloned() else {
            self.ws.shared.trying = None;
            return;
        };
        let menu = self.param_menu(w.sample);
        let mine = if x_axis { &was.0 } else { &was.1 };
        let (mut over, mut picked, mut to_hist) = (None, None, false);
        // beside the graph, so the graph stays in view
        let (room, wide) = (ctx.screen_rect().shrink(8.0), 230.0);
        let left = if at.right() + wide + 12.0 < room.right() { at.right() + 6.0 } else { (at.left() - wide - 12.0).max(room.left()) };
        let tall = (menu.channels.len() as f32 * 22.0 + 40.0).min(room.height() * 0.7);
        let top = if x_axis { at.bottom() - tall } else { at.top() }.clamp(room.top(), (room.bottom() - tall).max(room.top()));
        let path = self.session.tree(w.sample).path(w.node).unwrap_or_default();
        let area = egui::Area::new(egui::Id::new("try_channels")).order(egui::Order::Foreground).fixed_pos(egui::pos2(left, top)).show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_width(wide);
                ui.label(RichText::new("Point to try, click to keep").size(11.5).color(theme::muted()));
                egui::ScrollArea::vertical().max_height(tall - 34.0).auto_shrink([false, true]).show(ui, |ui| {
                    ui.spacing_mut().interact_size.y = 20.0;
                    ui.spacing_mut().button_padding.y = 1.0;
                    ui.spacing_mut().item_spacing.y = 2.0;
                    // Classic: the graph's own axis button stands for the plot type too
                    if self.look == theme::Look::Classic && !x_axis && w.kind != PlotKind::Histogram && ui.add_sized([ui.available_width(), 20.0], egui::SelectableLabel::new(false, "Histogram of the X channel")).clicked() {
                        to_hist = true;
                    }
                    for (c, l) in menu.channels.iter().zip(&menu.labels) {
                        let r = ui.add_sized([ui.available_width(), 20.0], egui::SelectableLabel::new(c == mine, "")).on_hover_text(c);
                        if ui.is_rect_visible(r.rect) {
                            // each channel in the population on the graph, beside its name
                            let curve = egui::Rect::from_min_max(egui::pos2(r.rect.right() - 74.0, r.rect.top() + 2.0), r.rect.right_bottom() - egui::vec2(8.0, 3.0));
                            let ink = if c == mine { ui.visuals().selection.stroke.color } else { theme::text() };
                            let font = egui::FontId::proportional(13.0);
                            let name = theme::elide_middle(ui, l, &font, curve.left() - r.rect.left() - 14.0);
                            ui.painter().text(egui::pos2(r.rect.left() + 6.0, r.rect.center().y), egui::Align2::LEFT_CENTER, name, font, ink);
                            let s = self.shapes(ctx, &[w.sample], &path, c);
                            super::glance::draw_shapes(ui.painter(), curve, &s, ink);
                        }
                        if c == mine && fresh {
                            r.scroll_to_me(Some(egui::Align::Center));
                        }
                        if r.hovered() {
                            over = Some(c.clone());
                        }
                        if r.clicked() {
                            picked = Some(c.clone());
                        }
                    }
                });
            });
        });
        if let Some(t) = self.ws.shared.trying.as_mut() {
            t.fresh = false;
        }
        let show = picked.clone().or(over).unwrap_or_else(|| mine.clone());
        let axes = if show == *mine { was.clone() } else if x_axis { (show.clone(), was.1.clone(), menu.default_scale(&show), was.3.clone()) } else { (was.0.clone(), show.clone(), was.2.clone(), menu.default_scale(&show)) };
        self.show_axes(id, axes);
        if to_hist {
            self.ws.shared.trying = None;
            self.set_plot_kind(id, PlotKind::Histogram);
        } else if picked.is_some() {
            // a channel for the Y axis of a histogram makes it a plot of two channels again
            if !x_axis && w.kind == PlotKind::Histogram {
                self.set_plot_kind(id, self.ws.graphs.get(&id).and_then(|g| g.last_2d).unwrap_or(PlotKind::Pseudocolor));
            }
            self.ws.shared.trying = None;
            if show != *mine {
                self.status = format!("{} axis: {}", if x_axis { "X" } else { "Y" }, self.session.channel_label(&show));
            }
        } else if !fresh && ctx.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| !area.response.rect.contains(p))) {
            self.stop_trying();
        }
    }
}
