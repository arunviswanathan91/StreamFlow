//! Questions to the cells (approved 2026-12-23). The box above the tree takes a description of cells ("CD4+ FoxP3+")
//! as well as a population's name; keys held ask which cells sit on a gate's line (U), which are in no gate (X) and
//! where one cell is lost (C); D shows what else tells a population apart; and "CD4+ 40-60 %" says what is expected
//! of it in every sample. The answers light the cells on the graphs, and their numbers come from every event.

use super::explore::{card, Seen};
use super::linked::LIT;
use super::workstation::Tab;
use super::{theme, App};
use crate::density::PlotKind;
use crate::session::{read_cells, read_expected, Fits, GraphWindow, Hope, InNoGate, OnLine, Passed, Want, EDGE_PCT};
use eframe::egui::{self, Key, Pos2, RichText, Stroke};
use sf_gating::{GateTree, NodeId};
use std::collections::HashMap;
use std::rc::Rc;

/// A channel is offered when it tells the two groups apart at least this much (56 of 100 comparisons).
const APART: f64 = 0.06;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Ask {
    /// The cells near the selected gate's line.
    Line,
    /// The cells of the selected population that none of its gates holds.
    NoGate,
    /// The cells described in the box.
    Described,
}

#[derive(Default)]
pub struct State {
    /// Asked by a key that is held, or from a menu (then it stays until Esc).
    held: Option<Ask>,
    kept: Option<Ask>,
    /// What tells the selected population apart is shown.
    apart: bool,
    pub(super) cell: Option<OneCell>,
    looked_for_cell: bool,
    /// The keyboard goes to the box, with its text selected.
    pub(super) focus_box: bool,
    got: HashMap<(Ask, usize), (u64, Rc<Got>)>,
    told: Option<(u64, Rc<Vec<(String, f64)>>)>,
}

impl State {
    /// Every key is let go.
    pub(super) fn let_go(&mut self) {
        (self.held, self.cell) = (None, None);
    }

    /// Esc: what was opened from a menu goes away. False when nothing was open.
    pub(super) fn put_away(&mut self) -> bool {
        let open = self.kept.is_some() || self.apart;
        (self.kept, self.apart) = (None, false);
        open
    }
}

enum Got {
    Line(OnLine),
    NoGate(InNoGate),
    Fits(Fits),
    Not(String),
}

/// One cell followed through the gates.
pub(super) struct OneCell {
    pub sample: usize,
    pub row: u32,
    at: Pos2,
    way: Vec<Passed>,
}

/// The line under the box: a heading, then sentences.
pub(super) struct Answer {
    pub head: String,
    pub lines: Vec<String>,
    pub bad: bool,
}

impl Answer {
    fn new(head: impl Into<String>, lines: Vec<String>) -> Answer {
        Answer { head: head.into(), lines, bad: false }
    }
}

fn pct(n: usize, of: usize) -> f64 {
    if of > 0 { 100.0 * n as f64 / of as f64 } else { 0.0 }
}

impl App {
    /// The population the questions are about.
    fn asked_of(&self) -> (usize, NodeId) {
        let s = self.ws.tree_sample;
        self.session.selected.filter(|x| x.0 == s && self.session.tree(s).is_alive(x.1)).unwrap_or((s, GateTree::ROOT))
    }

    /// What is asked right now: a key held comes before an answer that stays.
    fn asking(&self) -> Option<Ask> {
        self.ws.asks.held.or(self.ws.asks.kept)
    }

    /// The description in the box, when it is one.
    pub(super) fn described(&self) -> Option<Vec<Want>> {
        let t = self.ws.filter.trim();
        if t.is_empty() || self.session.samples().is_empty() || read_expected(t).is_some() {
            return None;
        }
        let s = self.ws.tree_sample;
        read_cells(t, &|m| self.session.has_marker(s, m))
    }

    /// The box's text as far as it chooses rows of the tree: a description of cells or a range chooses none.
    pub(super) fn tree_filter(&self) -> String {
        if self.described().is_some() || read_expected(&self.ws.filter).is_some() {
            return String::new();
        }
        self.ws.filter.trim().to_lowercase()
    }

    // ---- the answers, worked out once per change --------------------------------------------------------

    fn got(&mut self, ask: Ask, s: usize) -> Option<Rc<Got>> {
        let n = self.same_in(self.asked_of(), s)?;
        let want = if ask == Ask::Described { Some(self.described()?) } else { None };
        let mut key = super::graph::hash_of((self.session.version(s), n));
        if want.is_some() {
            // marker names and FMO levels are not part of a sample's version
            let known: Vec<(String, u64)> = self.session.sample(s).channels.iter().map(|c| (self.session.marker(c).unwrap_or_default(), self.session.fmo(c).map_or(0, |f| f.level.to_bits()))).collect();
            key = super::graph::hash_of((key, self.ws.filter.trim(), known));
        }
        if let Some((k, g)) = self.ws.asks.got.get(&(ask, s)) {
            if *k == key {
                return Some(g.clone());
            }
        }
        let g = match ask {
            Ask::Line => self.session.cells_on_line(s, n).map(Got::Line),
            Ask::NoGate => self.session.cells_in_no_gate(s, n).map(Got::NoGate),
            Ask::Described => self.session.cells_that_fit(s, n, &want.unwrap()).map(Got::Fits),
        };
        let g = Rc::new(g.unwrap_or_else(Got::Not));
        self.ws.asks.got.insert((ask, s), (key, g.clone()));
        Some(g)
    }

    /// The cells to light on a graph for a question, with a key that changes when they do.
    fn asked_rows(&mut self, ask: Ask, s: usize) -> Option<(u64, Rc<Vec<u32>>)> {
        let g = self.got(ask, s)?;
        let key = self.ws.asks.got.get(&(ask, s))?.0;
        let rows = match &*g {
            Got::Line(l) => l.rows.clone(),
            Got::NoGate(n) if !n.gates.is_empty() => n.rows.clone(),
            Got::Fits(f) if f.lost.is_empty() => f.rows.clone(),
            _ => return None,
        };
        Some((super::graph::hash_of((key, ask)), Rc::new(rows)))
    }

    /// The cells a graph lights: what is held comes first, then the population pointed at, then the description.
    pub(super) fn lit_rows(&mut self, w: &GraphWindow, pointed: bool) -> Option<(u64, Rc<Vec<u32>>)> {
        if self.ws.asks.cell.is_some() {
            return None;
        }
        if let Some(n) = &self.ws.explore.near {
            return (n.sample == w.sample && n.id != w.id && w.kind != PlotKind::Histogram).then(|| (n.key, n.rows.clone()));
        }
        if let Some(a) = self.asking() {
            return self.asked_rows(a, w.sample);
        }
        if pointed || self.described().is_none() {
            return None;
        }
        self.asked_rows(Ask::Described, w.sample)
    }

    /// The answer under the box.
    pub(super) fn answer(&mut self) -> Option<Answer> {
        let (s, n) = self.asked_of();
        if self.session.samples().is_empty() {
            return None;
        }
        let name = self.pop_name(s, n);
        let stays = if self.ws.asks.held.is_none() { " Esc puts it away." } else { "" };
        if let Some(ask) = self.asking() {
            if ask == Ask::Line {
                if n == GateTree::ROOT {
                    return Some(Answer::new("On the line", vec!["Select a gated population first.".into()]));
                }
                if self.session.gate_of(s, n).is_none() {
                    return Some(Answer::new("On the line", vec![format!("{name} has no line of its own: it combines other gates.")]));
                }
            }
            return Some(match &*self.got(ask, s)? {
                Got::Line(l) => {
                    let up = self.session.tree(s).parent(n).ok().flatten().unwrap_or(GateTree::ROOT);
                    let (low, now, high) = l.range();
                    Answer::new(format!("On the line  {:.1} % of {}", l.share(), self.pop_name(s, up)), vec![format!("Within {EDGE_PCT:.0} % of the axis from the edge of {name}. {name} is {now:.1} %; without these cells {low:.1} %, with all of them {high:.1} %.{stays}")])
                }
                Got::NoGate(g) if g.gates.is_empty() => Answer::new("In no gate", vec![format!("{name} has no gates in it yet.{stays}")]),
                Got::NoGate(g) => Answer::new(
                    format!("In no gate  {:.1} % of {name}", pct(g.rows.len(), g.of)),
                    vec![if g.gates.len() == 1 { format!("The only gate here, {}, leaves these cells out.{stays}", g.gates[0]) } else { format!("All {} gates here leave these cells out.{stays}", g.gates.len()) }],
                ),
                Got::Fits(_) => return None,
                Got::Not(e) => Answer { head: name, lines: vec![format!("{e}.")], bad: true },
            });
        }
        let typed = self.ws.filter.trim().to_string();
        if let Some((pop, hope)) = read_expected(&typed) {
            let Some(k) = self.population_called(&pop) else { return Some(Answer { head: typed, lines: vec![format!("There is no population called {pop} in this sample.")], bad: true }) };
            return Some(match hope {
                Hope::Bad => Answer { head: pop, lines: vec!["Write the lower number first, and at most 100: CD4+ 40-60 %.".into()], bad: true },
                Hope::Forget => Answer::new(self.pop_name(s, k), vec![format!("Enter forgets what you expected of {}.", self.pop_name(s, k))]),
                Hope::Range(a, b) => {
                    let (inside, _) = self.against(s, k, a, b);
                    let of = self.session.samples().len();
                    Answer::new(self.pop_name(s, k), vec![format!("expected {a} to {b} % · {inside} of {} {}. Enter keeps this.", super::shared::plural(of, "sample", "samples"), if inside == 1 { "is" } else { "are" })])
                }
            });
        }
        self.described()?;
        Some(match &*self.got(Ask::Described, s)? {
            Got::Fits(f) if f.lost.is_empty() => Answer::new(format!("{typed}  {:.1} % of {name}", pct(f.rows.len(), f.of)), vec![format!("{} events. {}.", super::shell::thousands(f.rows.len()), f.from.join(" · "))]),
            Got::Fits(f) => Answer { head: typed, lines: vec![format!("{}.", f.lost.join(". "))], bad: true },
            Got::Not(e) => Answer { head: typed, lines: vec![format!("{e}.")], bad: true },
            _ => return None,
        })
    }

    /// The answer in one line, for when the panel that shows it is folded. Only what is already worked out.
    pub(super) fn answer_line(&self) -> Option<String> {
        if self.module != super::Module::Workstation || self.dock_open(super::docks::Side::Left) {
            return None;
        }
        let s = self.ws.tree_sample;
        let got = self.ws.asks.got.get(&(self.asking()?, s))?;
        Some(match &*got.1 {
            Got::Line(l) => {
                let (low, now, high) = l.range();
                format!("On the line {:.1} %: {now:.1} % is {low:.1} % without these cells and {high:.1} % with all of them.", l.share())
            }
            Got::NoGate(g) => format!("In no gate: {:.1} %.", pct(g.rows.len(), g.of)),
            Got::Not(e) => format!("{e}."),
            Got::Fits(_) => return None,
        })
    }

    // ---- the box ----------------------------------------------------------------------------------------------

    pub(super) fn cell_box(&mut self, ui: &mut egui::Ui) {
        let id = egui::Id::new("cell_box");
        let r = ui.add(egui::TextEdit::singleline(&mut self.ws.filter).id(id).hint_text(RichText::new("Population, or cells: CD4+ FoxP3+").color(theme::muted())).desired_width(f32::INFINITY));
        if std::mem::take(&mut self.ws.asks.focus_box) {
            r.request_focus();
            let mut st = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
            st.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(self.ws.filter.chars().count()))));
            st.store(ui.ctx(), id);
        }
        // Esc and Enter both give the keyboard up, so they are read when the box loses it
        if r.lost_focus() || r.has_focus() {
            let (esc, enter) = ui.input(|i| (i.key_pressed(Key::Escape), i.key_pressed(Key::Enter)));
            if esc {
                self.ws.filter.clear();
            } else if enter {
                self.keep_expected();
            }
        }
        if let Some(a) = self.answer() {
            ui.add_space(2.0);
            ui.add(egui::Label::new(RichText::new(&a.head).size(12.5).strong()).wrap());
            for l in &a.lines {
                ui.add(egui::Label::new(RichText::new(l).size(11.5).color(if a.bad { theme::warn() } else { theme::muted() })).wrap());
            }
        }
        if self.ws.asks.apart {
            self.apart_line(ui);
        }
    }

    /// F: the keyboard goes to the box.
    pub(super) fn find_cells(&mut self) {
        if self.focus {
            self.focus = false;
        }
        self.set_dock(super::docks::Side::Left, true);
        self.ws.asks.focus_box = true;
    }

    // ---- what is expected ---------------------------------------------------------------------------------------

    fn population_called(&self, name: &str) -> Option<NodeId> {
        let s = self.ws.tree_sample;
        let same = |n: NodeId| self.session.tree(s).name(n).is_ok_and(|x| x.eq_ignore_ascii_case(name));
        let sel = self.asked_of().1;
        if sel != GateTree::ROOT && same(sel) {
            return Some(sel);
        }
        self.session.tree(s).self_and_descendants(GateTree::ROOT).unwrap_or_default().into_iter().skip(1).find(|n| same(*n))
    }

    /// How many samples have a population's share within a range, and the names of those that do not.
    fn against(&mut self, s: usize, n: NodeId, a: f64, b: f64) -> (usize, Vec<String>) {
        let (mut inside, mut out) = (0, Vec::new());
        for i in 0..self.session.samples().len() {
            let Some(k) = self.same_in((s, n), i) else { continue };
            let up = self.session.tree(i).parent(k).ok().flatten().unwrap_or(GateTree::ROOT);
            let v = pct(self.session.count(i, k), self.session.count(i, up));
            if (a..=b).contains(&v) { inside += 1 } else { out.push(self.short_sample(i)) }
        }
        (inside, out)
    }

    /// Enter in the box: keep (or forget) the range written there.
    pub fn keep_expected(&mut self) {
        let Some((pop, hope)) = read_expected(self.ws.filter.trim()) else { return };
        let s = self.ws.tree_sample;
        let Some(n) = self.population_called(&pop) else { return };
        let name = self.pop_name(s, n);
        let range = match hope {
            Hope::Bad => return,
            Hope::Forget => None,
            Hope::Range(a, b) => Some((a, b)),
        };
        if let Err(e) = self.session.set_expected(s, n, range) {
            self.fail(e);
            return;
        }
        self.session.selected = Some((s, n));
        self.ws.filter.clear();
        self.status = match range {
            None => format!("Nothing is expected of '{name}' any more. Ctrl+Z to undo."),
            Some((a, b)) => {
                let (_, out) = self.against(s, n, a, b);
                let who = if out.is_empty() { "every sample is".into() } else { format!("{} {} outside", out.iter().take(5).cloned().collect::<Vec<_>>().join(", ") + &if out.len() > 5 { format!(" and {} more", out.len() - 5) } else { String::new() }, if out.len() == 1 { "is" } else { "are" }) };
                format!("'{name}' expected {a} to {b} %: {who}. Ctrl+Z to undo.")
            }
        };
    }

    // ---- keys held ------------------------------------------------------------------------------------------------

    pub(super) fn asks_held(&mut self, ctx: &egui::Context, line: bool, none: bool, one: bool) {
        self.ws.asks.held = if line { Some(Ask::Line) } else if none { Some(Ask::NoGate) } else { None };
        if !one {
            (self.ws.asks.cell, self.ws.asks.looked_for_cell) = (None, false);
        } else if self.ws.asks.cell.is_none() && !std::mem::replace(&mut self.ws.asks.looked_for_cell, true) {
            self.follow_cell(ctx);
        }
        // with the panel folded nothing else asks for the answer
        if self.ws.asks.held.is_some() && !self.session.samples().is_empty() && !self.dock_open(super::docks::Side::Left) {
            let (ask, s) = (self.ws.asks.held.unwrap(), self.ws.tree_sample);
            self.got(ask, s);
        }
    }

    /// C: the cell under the pointer, on every graph.
    fn follow_cell(&mut self, ctx: &egui::Context) {
        let over = ctx.input(|i| i.pointer.hover_pos()).and_then(|p| self.plot_at(ctx, p).map(|s| (p, s)));
        let Some((p, (seen, w))) = over.filter(|o| o.1 .1.kind != PlotKind::Histogram) else {
            self.say("Point at a dot on a graph and hold C to follow that one cell.");
            return;
        };
        let near = self.ws.graphs.get(&w.id).and_then(|g| g.points()).and_then(|pts| pts.iter().enumerate().map(|(i, d)| (i, seen.map.to_screen(*d).distance(p))).filter(|x| x.1 <= 8.0).min_by(|a, b| a.1.total_cmp(&b.1)));
        let row = near.and_then(|(i, _)| self.session.population_rows(w.sample, w.node).ok()?.get(i).copied());
        let Some(row) = row else {
            self.say("No cell right there. Point at a dot.");
            return;
        };
        match self.session.cell_path(w.sample, row) {
            Ok(way) => {
                self.ws.asks.cell = Some(OneCell { sample: w.sample, row: row as u32, at: p, way });
                self.say("One cell on every graph. A dashed mark: it was lost before that graph.");
            }
            Err(e) => self.say(format!("{e}.")),
        }
    }

    /// The followed cell on a graph: a ring, dashed where a gate before this graph left it out.
    pub(super) fn draw_cell(&mut self, painter: &egui::Painter, seen: &Seen, w: &GraphWindow) {
        let Some((sample, row, at)) = self.ws.asks.cell.as_ref().map(|c| (c.sample, c.row, c.at)) else { return };
        if sample == w.sample {
            let here = self.session.holds_rows(sample, w.node, &[row]) == 1;
            let axes = ((w.x_chan.as_str(), &w.x_scale), (w.y_chan.as_str(), &w.y_scale));
            // where it is on these axes, whether or not the population holds it
            if let Some(d) = self.session.points_of_rows(sample, GateTree::ROOT, &[row], axes.0, axes.1).ok().and_then(|p| p.first().copied()) {
                let (c, plot, pen) = (seen.map.to_screen(d), seen.map.rect, Stroke::new(2.0_f32, LIT));
                let line: Vec<Pos2> = if w.kind == PlotKind::Histogram {
                    vec![Pos2::new(c.x, plot.top()), Pos2::new(c.x, plot.bottom())]
                } else {
                    (0..=32).map(|i| c + 8.0 * egui::Vec2::angled(i as f32 * std::f32::consts::TAU / 32.0)).collect()
                };
                let painter = painter.with_clip_rect(plot.intersect(painter.clip_rect()));
                if here {
                    painter.add(egui::Shape::line(line, pen));
                } else {
                    painter.extend(egui::Shape::dashed_line(&line, pen, 4.0, 4.0));
                }
            }
        }
        if self.session.windows.last().map(|x| x.id) == Some(w.id) || self.ws.maxed == Some(w.id) {
            let c = self.ws.asks.cell.as_ref().unwrap();
            let mut rows = vec![("This one cell".to_string(), String::new())];
            rows.extend(c.way.iter().map(|p| (format!("{}{}", "  ".repeat(p.depth.min(8)), p.name), if p.inside { "in".into() } else { p.out_by.map_or("out".into(), |o| format!("out by {o:.1} % of the axis")) })));
            if c.way.is_empty() {
                rows.push(("There are no gates yet".into(), String::new()));
            }
            card(&painter.ctx().clone(), "cell_card", at, &rows);
        }
    }

    // ---- what else tells them apart ----------------------------------------------------------------------------------

    /// D: show or put away what tells the selected population from the rest of its parent.
    pub fn toggle_apart(&mut self) {
        self.ws.asks.apart = !self.ws.asks.apart;
        if self.ws.asks.apart {
            if self.asked_of().1 == GateTree::ROOT {
                self.ws.asks.apart = false;
                self.say("Select a gated population first.");
            } else if !self.dock_open(super::docks::Side::Left) {
                self.set_dock(super::docks::Side::Left, true);
            }
        }
    }

    /// The channels that tell a population from the rest of its parent, the strongest first: (channel, chance that a
    /// cell of the population is higher). The gate's own channels are left out: they do so by definition.
    fn tells_apart(&mut self, s: usize, n: NodeId) -> Rc<Vec<(String, f64)>> {
        let key = super::graph::hash_of((self.session.version(s), s, n));
        if let Some((k, t)) = &self.ws.asks.told {
            if *k == key {
                return t.clone();
            }
        }
        let bare = |c: &str| c.strip_prefix(crate::sample::COMP_PREFIX).unwrap_or(c).to_string();
        let own: Vec<String> = self.session.gate_of(s, n).map(|g| std::iter::once(&g.x_chan).chain(g.y_chan.iter()).map(|c| bare(c)).collect()).unwrap_or_default();
        let channels: Vec<String> = super::discover_view::default_features(self.session.sample(s)).into_iter().filter(|c| !own.contains(&bare(c))).collect();
        let t: Vec<(String, f64)> = crate::describe::describe(&mut self.session, s, n, &channels, 150.0).map(|d| d.markers.into_iter().filter(|m| (m.auc - 0.5).abs() >= APART).take(4).map(|m| (m.channel, m.auc)).collect()).unwrap_or_default();
        let t = Rc::new(t);
        self.ws.asks.told = Some((key, t.clone()));
        t
    }

    fn apart_line(&mut self, ui: &mut egui::Ui) {
        let (s, n) = self.asked_of();
        if n == GateTree::ROOT {
            return;
        }
        let up = self.session.tree(s).parent(n).ok().flatten().unwrap_or(GateTree::ROOT);
        let (name, parent) = (self.pop_name(s, n), self.pop_name(s, up));
        let told = self.tells_apart(s, n);
        ui.add_space(2.0);
        ui.add(egui::Label::new(RichText::new(format!("{name} against the rest of {parent}")).size(12.5).strong()).wrap());
        let mut open = None;
        for (c, auc) in told.iter() {
            let more = *auc >= 0.5;
            let label = format!("{} {}  {:.0} of 100", if more { "more" } else { "less" }, self.marker_word(c), 100.0 * if more { *auc } else { 1.0 - auc });
            if ui.button(label).on_hover_text(format!("Take one cell of {name} and one of the others: in this many of 100 pairs the first has {} of it. Click to see it on a graph.", if more { "more" } else { "less" })).clicked() {
                open = Some(c.clone());
            }
        }
        let note = if told.is_empty() { format!("No other channel tells {name} from the rest of {parent}. Esc puts it away.") } else { "50 of 100 would be no difference. Esc puts it away.".into() };
        ui.add(egui::Label::new(RichText::new(note).size(11.5).color(theme::muted())).wrap());
        if let Some(c) = open {
            self.show_channel(s, n, up, &c);
        }
    }

    /// Bring up the graph of the parent that shows `channel`, or open one beside its other graphs.
    fn show_channel(&mut self, s: usize, n: NodeId, up: NodeId, channel: &str) {
        self.end_looks();
        self.leave_across();
        let have = self.session.windows.iter().find(|w| (w.sample, w.node) == (s, up) && (w.x_chan == channel || w.kind != PlotKind::Histogram && w.y_chan == channel)).map(|w| w.id);
        let id = match have {
            Some(id) => id,
            None => {
                let like = match self.session.windows.iter().find(|w| (w.sample, w.node) == (s, up)).cloned() {
                    Some(w) => w,
                    None => {
                        let Ok(id) = self.session.open_population(s, up) else { return };
                        let w = self.session.window(id).cloned().unwrap();
                        self.session.close_window(id);
                        w
                    }
                };
                let (x, xs) = self.session.gate_of(s, n).map_or((like.x_chan.clone(), like.x_scale.clone()), |g| (g.x_chan.clone(), g.x_scale.clone()));
                let ys = self.session.default_scale_of(s, channel);
                let id = self.session.open_window_like(&GraphWindow { x_chan: x, x_scale: xs, y_chan: channel.to_string(), y_scale: ys, kind: if like.kind == PlotKind::Histogram { PlotKind::Pseudocolor } else { like.kind }, ..like });
                self.session.selected = Some((s, n));
                id
            }
        };
        self.ws.tab = Tab::Graph(id);
        if self.ws.maxed.is_some() {
            self.ws.maxed = Some(id);
        }
        self.ws.explore.reveal_graph = Some(id);
        let text = format!("{} of {}.", self.marker_word(channel), self.pop_name(s, up));
        self.say(text);
    }

    // ---- the menus ---------------------------------------------------------------------------------------------------

    /// "Ask about X": in the Gate menu, on a right-click in the tree and on a gate.
    pub(super) fn ask_items(&mut self, ui: &mut egui::Ui, s: usize, n: NodeId) {
        ui.set_min_width(260.0);
        let gated = n != GateTree::ROOT;
        let mut go = None;
        for (what, key, on, k) in [("Which cells sit on the line?", "hold U", gated, 0), ("Which cells are in no gate?", "hold X", true, 1), ("What else tells them apart?", "D", gated, 2), ("Follow one cell", "hold C on a dot", true, 3), ("What do you expect of it?", "", gated, 4)] {
            if ui.add_enabled(on, egui::Button::new(what).shortcut_text(key)).clicked() {
                ui.close_menu();
                go = Some(k);
            }
        }
        ui.separator();
        for (w, on) in [(super::sheet::Work::Together, true), (super::sheet::Work::Rare, true), (super::sheet::Work::AgainstControl, self.session.samples().len() > 1), (super::sheet::Work::Candidates, gated), (super::sheet::Work::Edges, true)] {
            self.sheet_item(ui, w, on, s, n);
        }
        let Some(k) = go else { return };
        if s != self.ws.tree_sample {
            self.show_sample(s);
        }
        self.session.selected = Some((s, n));
        if k < 3 || k == 4 {
            self.focus = false;
            self.set_dock(super::docks::Side::Left, true);
        }
        match k {
            0 => self.ws.asks.kept = Some(Ask::Line),
            1 => self.ws.asks.kept = Some(Ask::NoGate),
            2 => self.ws.asks.apart = true,
            3 => self.say("Point at a dot on a graph and hold C to follow that one cell."),
            _ => {
                let path = self.session.tree(s).path(n).unwrap_or_default();
                self.ws.filter = match self.session.expected(&path) {
                    Some((a, b)) => format!("{} {a}-{b} %", self.pop_name(s, n)),
                    // what the samples have now, to start from
                    None => {
                        let mut v: Vec<f64> = Vec::new();
                        for i in 0..self.session.samples().len() {
                            let Some(k) = self.same_in((s, n), i) else { continue };
                            let up = self.session.tree(i).parent(k).ok().flatten().unwrap_or(GateTree::ROOT);
                            v.push(pct(self.session.count(i, k), self.session.count(i, up)));
                        }
                        let (lo, hi) = v.iter().fold((100.0f64, 0.0f64), |m, x| (m.0.min(*x), m.1.max(*x)));
                        let lo = lo.floor().min(99.0);
                        format!("{} {lo}-{} %", self.pop_name(s, n), hi.ceil().max(lo + 1.0))
                    }
                };
                self.ws.asks.focus_box = true;
            }
        }
    }
}
