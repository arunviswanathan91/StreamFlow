//! Looking at a cluster and deciding what it is, kept apart. A click only looks: an outline is drawn on the map and the
//! cluster's name, its share of every sample and its marker curves show beside it. A name or a tick decides. Clusters
//! given one name become one population. The list holds, one row per cluster, what four lists held before.

use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::sync::Arc;

use eframe::egui::{self, Align, Color32, Key, Layout, Modifiers, Pos2, Rect, RichText, Sense, Stroke, Vec2};
use sf_core::stats;
use sf_gating::{GateTree, NodeId};

use super::discover_panels::{clus_key, stability_verdict, StabilityReport};
use super::discover_view::PALETTE;
use super::docks::Side;
use super::shell::thousands;
use super::{theme, App, Module};
use crate::density::Range;
use crate::embed::{self, ClusterMethod, Scope};
use crate::jobs::{self, Job};
use crate::session::short_name;

/// Where an approved cluster is in the gating trees.
#[derive(Debug, Clone, PartialEq)]
pub struct Placed {
    pub nodes: Vec<(usize, NodeId)>,
    pub scope: Scope,
}

/// Events per sample and cluster when every event of the file is placed, worked out in the background.
struct Whole {
    key: u64,
    /// For each pooled sample: the events of the population the map was made of, and those in each cluster.
    got: Vec<Option<(usize, Vec<usize>)>>,
    /// The same events one by one, for the approval.
    placed: Vec<Option<Arc<embed::PlacedEvents>>>,
    /// The size that population had: another gate means other counts.
    of: Vec<usize>,
    /// The session's version of each sample when that was last compared.
    seen: Vec<u64>,
    job: Option<(usize, Job<(Vec<usize>, embed::PlacedEvents)>)>,
    failed: Option<String>,
}

type Line = [(f64, f64); 2];

/// What the user decided, for Ctrl+Z on these two screens.
#[derive(Clone)]
struct Decided {
    given: BTreeMap<usize, String>,
    picked: Vec<bool>,
}

enum Past {
    Said(Decided),
    /// An action on the gating trees: its sample and the step it left on top of that sample's history.
    Trees(usize, Option<u64>),
}

#[derive(Default)]
pub struct Look {
    /// The clusters looked at.
    pub sel: Vec<bool>,
    hover: Option<usize>,
    /// The names typed by the user (or an agent); they outlive a change of the naming method, rules and thresholds.
    pub given: BTreeMap<usize, String>,
    /// The population each cluster was approved into.
    pub placed: Vec<Option<Placed>>,
    /// "Map events only" was chosen instead of whole files.
    pub map_only: bool,
    typing: Option<(egui::Id, String)>,
    /// Put the cursor in the name field.
    to_name: bool,
    whole: Option<Whole>,
    /// Clusters whose approval was asked for before the whole files were placed: done as soon as they are.
    waiting: Option<(u64, Vec<usize>)>,
    stab: Option<(u64, Job<embed::Stability>)>,
    stab_failed: Option<u64>,
    outlines: HashMap<Vec<usize>, Rc<Vec<Line>>>,
    outlines_of: (u64, usize),
    curves: HashMap<(usize, Vec<usize>), Rc<Vec<f32>>>,
    curves_of: u64,
    past: Vec<Past>,
    future: Vec<Past>,
    /// The part of the setup to scroll to, asked for from the line above the map.
    pub goto: Option<&'static str>,
}

impl Look {
    pub(super) fn on(&self) -> Vec<usize> {
        self.sel.iter().enumerate().filter(|x| *x.1).map(|x| x.0).collect()
    }

    /// The stability of the clusters is being worked out.
    pub(super) fn checking(&self) -> bool {
        self.stab.is_some()
    }

    /// Another clustering: nothing said about the last one holds.
    /// Forget which cluster each event of the files is in, and any approval waiting for it.
    #[cfg(test)]
    pub(super) fn forget_whole(&mut self) {
        (self.whole, self.waiting) = (None, None);
    }

    pub(super) fn stop_waiting(&mut self) {
        self.waiting = None;
    }

    pub(super) fn reset(&mut self, k: usize) {
        *self = Look { sel: vec![false; k], placed: vec![None; k], map_only: self.map_only, ..Default::default() };
    }
}

const G: usize = 110;
const PAD: f64 = 8.0;

/// A line round 9 of 10 of the events `which`, on a smoothed count grid (marching squares), in the map's coordinates.
/// It only shows where they lie: the cluster is its events, not this line.
pub(super) fn outline(xy: &[f64], which: &dyn Fn(usize) -> bool) -> Vec<Line> {
    let n = xy.len() / 2;
    let (mut x0, mut x1, mut y0, mut y1) = (f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY);
    for p in xy.chunks_exact(2).filter(|p| p[0].is_finite() && p[1].is_finite()) {
        (x0, x1, y0, y1) = (x0.min(p[0]), x1.max(p[0]), y0.min(p[1]), y1.max(p[1]));
    }
    if !(x1 > x0 && y1 > y0) {
        return vec![];
    }
    let u = G as f64 - 1.0 - 2.0 * PAD;
    let cell = |v: f64, lo: f64, hi: f64| PAD + (v - lo) / (hi - lo) * u;
    let back = |g: f64, lo: f64, hi: f64| lo + (g - PAD) / u * (hi - lo);
    let mut g = vec![0.0f32; G * G];
    let mut at = Vec::new();
    for i in (0..n).filter(|&i| which(i) && xy[2 * i].is_finite() && xy[2 * i + 1].is_finite()) {
        let c = cell(xy[2 * i + 1], y0, y1).round() as usize * G + cell(xy[2 * i], x0, x1).round() as usize;
        g[c] += 1.0;
        at.push(c);
    }
    if at.is_empty() {
        return vec![];
    }
    for _ in 0..3 {
        for d in [1, G] {
            let mut o = vec![0.0f32; G * G];
            for i in 2 * G..G * G - 2 * G {
                o[i] = (g[i - 2 * d] + 2.0 * g[i - d] + 3.0 * g[i] + 2.0 * g[i + d] + g[i + 2 * d]) / 9.0;
            }
            g = o;
        }
    }
    let mut v: Vec<f32> = at.iter().map(|&c| g[c]).collect();
    v.sort_by(f32::total_cmp);
    let t = (v[v.len() / 10] * 0.999).max(1e-6);
    let f = |a: f32, b: f32| ((t - a) / (b - a)) as f64;
    let mut out = Vec::new();
    for y in 0..G - 1 {
        for x in 0..G - 1 {
            let (a, b, c, d) = (g[y * G + x], g[y * G + x + 1], g[(y + 1) * G + x + 1], g[(y + 1) * G + x]);
            let (xf, yf) = (x as f64, y as f64);
            let mut p: Vec<(f64, f64)> = Vec::with_capacity(4);
            if (a > t) != (b > t) {
                p.push((xf + f(a, b), yf));
            }
            if (b > t) != (c > t) {
                p.push((xf + 1.0, yf + f(b, c)));
            }
            if (d > t) != (c > t) {
                p.push((xf + f(d, c), yf + 1.0));
            }
            if (a > t) != (d > t) {
                p.push((xf, yf + f(a, d)));
            }
            for q in p.chunks_exact(2) {
                let m = |s: (f64, f64)| (back(s.0, x0, x1), back(s.1, y0, y1));
                out.push([m(q[0]), m(q[1])]);
            }
        }
    }
    out
}

/// Methods whose ten re-runs take seconds, so stability is worked out without being asked for.
fn quick(m: ClusterMethod) -> bool {
    matches!(m, ClusterMethod::FlowSom | ClusterMethod::KMeans | ClusterMethod::EMeans | ClusterMethod::FlowGrid | ClusterMethod::FlowPeaks)
}

fn swatch(ui: &mut egui::Ui, c: usize) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(Vec2::splat(12.0), Sense::click());
    ui.painter().rect_filled(r, 3.0, PALETTE[c % PALETTE.len()]);
    resp
}

fn warn(ui: &mut egui::Ui, text: &str) {
    egui::Frame::none().fill(theme::warn_bg()).rounding(4.0).inner_margin(egui::Margin::symmetric(8.0, 5.0)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(text).size(11.5).color(theme::warn()));
    });
}

/// A filled curve; `h` is 0 to 1 across the width.
fn hill(p: &egui::Painter, r: Rect, h: &[f32], fill: Color32, line: Color32) {
    if h.len() < 2 {
        return;
    }
    let at = |i: usize| Pos2::new(r.left() + r.width() * i as f32 / (h.len() - 1) as f32, r.bottom() - h[i] * (r.height() - 1.0));
    let mut m = egui::Mesh::default();
    for i in 0..h.len() {
        let q = at(i);
        m.colored_vertex(q, fill);
        m.colored_vertex(Pos2::new(q.x, r.bottom()), fill);
        if i > 0 {
            let b = 2 * i as u32;
            m.add_triangle(b - 2, b - 1, b);
            m.add_triangle(b - 1, b, b + 1);
        }
    }
    p.add(egui::Shape::mesh(m));
    p.add(egui::Shape::line((0..h.len()).map(at).collect(), Stroke::new(1.0_f32, line)));
}

impl App {
    fn on_cluster_screen(&self) -> bool {
        matches!(self.module, Module::DimReduction | Module::Clustering)
    }

    /// "Lymphocytes", the population the map was made of, or "all events".
    fn pooled_of(&self) -> String {
        self.disc.input.as_ref().and_then(|i| i.request.restrict.last().cloned()).unwrap_or_else(|| "all events".into())
    }

    // ---- looking -----------------------------------------------------------------------------------------

    /// Look at one cluster (`add`: at one more, or no longer); `None` lets go. The colours of the map, the ticks and
    /// the gating tree stay as they are.
    pub(crate) fn disc_look_at(&mut self, c: Option<usize>, add: bool) {
        let Some(clus) = self.disc.clus.as_ref() else { return };
        let k = clus.n_clusters;
        let (n, total) = (clus.counts.clone(), clus.counts.iter().sum::<usize>());
        let sel = &mut self.disc.look.sel;
        sel.resize(k, false);
        match c.filter(|&c| c < k) {
            Some(c) if add => sel[c] = !sel[c],
            Some(c) => *sel = (0..k).map(|j| j == c).collect(),
            None if add => return,
            None => *sel = vec![false; k],
        }
        let on = self.disc.look.on();
        self.status = match on[..] {
            [] => String::new(),
            [c] => format!("{}: {} of {} clustered events.", self.cluster_name(c), thousands(n[c]), thousands(total)),
            _ => format!("{} clusters: {} of {} clustered events.", on.len(), thousands(on.iter().map(|&c| n[c]).sum()), thousands(total)),
        };
    }

    /// Whether cluster `c` is a population in the gating trees now (an Undo takes it out, a Redo puts it back).
    pub(crate) fn disc_placed(&self, c: usize) -> Option<&Placed> {
        let p = self.disc.look.placed.get(c)?.as_ref()?;
        self.placed_nodes(p).next().map(|_| p)
    }

    fn placed_nodes<'a>(&'a self, p: &'a Placed) -> impl Iterator<Item = (usize, NodeId)> + 'a {
        p.nodes.iter().copied().filter(|&(s, n)| s < self.session.samples().len() && self.session.tree(s).is_alive(n) && self.session.node_made(s, n).is_some_and(|m| m.starts_with("cluster")))
    }

    /// Clusters ticked and not in the tree yet.
    pub(crate) fn disc_ready(&self) -> Vec<usize> {
        self.disc.picked.iter().enumerate().filter(|(c, on)| **on && self.disc_placed(*c).is_none()).map(|x| x.0).collect()
    }

    /// Every cluster of the populations the clusters `ks` are in: a population is renamed or removed as a whole.
    fn whole_population(&self, ks: &[usize]) -> Vec<usize> {
        let mine: Vec<&Placed> = ks.iter().filter_map(|&c| self.disc_placed(c)).collect();
        let k = self.disc.clus.as_ref().map_or(0, |c| c.n_clusters);
        (0..k).filter(|c| ks.contains(c) || self.disc_placed(*c).is_some_and(|p| mine.contains(&p))).collect()
    }

    /// Clusters by the name they have, in the list's order.
    fn by_name(&self, ks: &[usize]) -> Vec<(String, Vec<usize>)> {
        let mut out: Vec<(String, Vec<usize>)> = Vec::new();
        for &c in ks {
            let n = self.cluster_name(c);
            match out.iter_mut().find(|g| g.0 == n) {
                Some(g) => g.1.push(c),
                None => out.push((n, vec![c])),
            }
        }
        out
    }

    /// The other clusters that are, or will be, one population with `ks`.
    fn partners(&self, ks: &[usize]) -> Vec<usize> {
        let Some(&first) = ks.first() else { return vec![] };
        let name = self.cluster_name(first);
        if ks.iter().any(|&c| self.cluster_name(c) != name) {
            return vec![];
        }
        let k = self.disc.clus.as_ref().map_or(0, |c| c.n_clusters);
        (0..k).filter(|c| !ks.contains(c) && self.cluster_name(*c) == name && (self.disc.picked.get(*c) == Some(&true) || self.disc_placed(*c).is_some())).collect()
    }

    // ---- deciding ----------------------------------------------------------------------------------------

    fn said(&self) -> Decided {
        Decided { given: self.disc.look.given.clone(), picked: self.disc.picked.clone() }
    }

    fn keep_said(&mut self) {
        let was = self.said();
        self.disc.look.past.push(Past::Said(was));
        self.disc.look.future.clear();
    }

    pub(super) fn keep_trees(&mut self, sample: usize) {
        let step = self.session.next_step(sample, false);
        self.disc.look.past.push(Past::Trees(sample, step));
        self.disc.look.future.clear();
    }

    /// Ctrl+Z and Ctrl+Y on the two cluster screens: the last name, tick or approval made here.
    pub(super) fn disc_can_undo(&self, redo: bool) -> bool {
        !(if redo { &self.disc.look.future } else { &self.disc.look.past }).is_empty()
    }

    pub(crate) fn disc_undo(&mut self, redo: bool) {
        let look = &mut self.disc.look;
        let Some(p) = (if redo { look.future.pop() } else { look.past.pop() }) else {
            self.status = format!("Nothing to {} here. Gates are undone in the Workstation.", if redo { "redo" } else { "undo" });
            return;
        };
        let back = match p {
            Past::Said(d) => {
                let now = self.said();
                self.disc.look.given = d.given;
                self.disc.picked = d.picked;
                self.disc_rename();
                self.status = if redo { "Done again." } else { "Undone." }.into();
                Past::Said(now)
            }
            Past::Trees(s, step) => {
                if s >= self.session.samples().len() || self.session.next_step(s, redo) != step {
                    self.status = "The gating tree changed since. Undo that change in the Workstation first.".into();
                    let l = &mut self.disc.look;
                    if redo { l.future.push(Past::Trees(s, step)) } else { l.past.push(Past::Trees(s, step)) }
                    return;
                }
                if redo { self.do_redo(s) } else { self.do_undo(s) }
                Past::Trees(s, self.session.next_step(s, !redo))
            }
        };
        let l = &mut self.disc.look;
        if redo { l.past.push(back) } else { l.future.push(back) }
    }

    /// Tick or untick clusters: ready to approve, or left out.
    pub(crate) fn disc_tick(&mut self, ks: &[usize], on: bool) {
        let ks: Vec<usize> = ks.iter().copied().filter(|&c| self.disc_placed(c).is_none() && self.disc.picked.get(c) == Some(&!on)).collect();
        if ks.is_empty() {
            return;
        }
        self.keep_said();
        ks.iter().for_each(|&c| self.disc.picked[c] = on);
        let names: Vec<String> = self.by_name(&ks).into_iter().map(|g| g.0).collect();
        self.status = format!("{} {}.", if names.len() > 3 { format!("{} clusters", ks.len()) } else { names.join(", ") }, if on { "ready to approve" } else { "left out" });
    }

    /// Give clusters one name and tick them; an empty name goes back to the name from the markers. A cluster that is in
    /// the gating tree is renamed there, in every sample.
    pub(crate) fn disc_name(&mut self, ks: &[usize], name: &str) {
        let name = name.trim();
        let (inside, outside): (Vec<usize>, Vec<usize>) = self.whole_population(ks).into_iter().partition(|&c| self.disc_placed(c).is_some());
        if !inside.is_empty() && !name.is_empty() {
            // a name another population has: the two become one, so it is approved again as a whole
            let k = self.disc.clus.as_ref().map_or(0, |c| c.n_clusters);
            let into: Vec<usize> = (0..k).filter(|c| !inside.contains(c) && self.disc_placed(*c).is_some() && self.cluster_name(*c) == name).collect();
            let nodes: Vec<(usize, NodeId)> = inside.iter().filter_map(|&c| self.disc_placed(c)).flat_map(|p| self.placed_nodes(p).collect::<Vec<_>>()).collect::<std::collections::BTreeSet<_>>().into_iter().collect();
            if !into.is_empty() {
                let scope = self.disc_placed(into[0]).map_or(Scope::FullFile, |p| p.scope);
                let all: Vec<usize> = inside.iter().chain(&into).chain(&outside).copied().collect();
                self.session.begin_step();
                nodes.iter().for_each(|&(s, n)| if self.session.tree(s).is_alive(n) { let _ = self.session.delete(s, n); });
                self.put_names(&all, name);
                self.approve_now(&all, scope);
                self.session.close_step();
                if let Some(&(s, _)) = nodes.first() {
                    self.keep_trees(s);
                }
                return;
            }
            if self.cluster_name(inside[0]) != name || inside.iter().any(|&c| self.cluster_name(c) != self.cluster_name(inside[0])) {
                let done = self.session.as_one_step(|s| -> Result<(), String> {
                    let mut did = Vec::new();
                    for &(si, n) in &nodes {
                        if let Err(e) = s.rename(si, n, name) {
                            s.roll_back(&did);
                            return Err(e);
                        }
                        did.push(si);
                    }
                    Ok(())
                });
                if let Err(e) = done {
                    self.fail(format!("Not renamed: {e}"));
                    return;
                }
                self.put_names(&inside, name);
                self.keep_trees(nodes[0].0);
                self.status = format!("Renamed to {name} in the gating tree.");
            }
        }
        if outside.is_empty() {
            return;
        }
        let auto = self.names_by_markers();
        let same = |c: &usize| if name.is_empty() { !self.disc.look.given.contains_key(c) } else { self.cluster_name(*c) == name && self.disc.picked.get(*c) == Some(&true) };
        if outside.iter().all(same) {
            return;
        }
        self.keep_said();
        for &c in &outside {
            if name.is_empty() || auto.get(c).is_some_and(|a| a == name) {
                self.disc.look.given.remove(&c);
            } else {
                self.disc.look.given.insert(c, name.into());
            }
            if let Some(p) = self.disc.picked.get_mut(c) {
                *p = true;
            }
        }
        self.disc_rename();
        let first = outside[0];
        let n = self.cluster_name(first);
        let m = 1 + self.partners(&[first]).len();
        self.status = if m > 1 { format!("{n} is one population of {m} clusters, ready to approve.") } else { format!("{n} is ready to approve.") };
    }

    pub(crate) fn put_names(&mut self, ks: &[usize], name: &str) {
        ks.iter().for_each(|&c| {
            self.disc.look.given.insert(c, name.into());
        });
        self.disc_rename();
    }

    /// The Approve button: at once when every file's events have their cluster, otherwise as soon as they do. The
    /// window stays free meanwhile.
    pub(super) fn approve_soon(&mut self, which: Vec<usize>) {
        if self.disc_scope() == Scope::Embedded || self.whole_ready() {
            self.approve_and_keep(&which);
        } else if let Some(c) = &self.disc.clus {
            self.disc.look.waiting = Some((clus_key(c), which));
        }
    }

    fn approve_and_keep(&mut self, which: &[usize]) {
        if self.approve_now(which, self.disc_scope()) {
            which.iter().for_each(|&c| if let Some(p) = self.disc.picked.get_mut(c) { *p = true });
            if let Some(s) = which.first().and_then(|&c| self.disc_placed(c)).and_then(|p| p.nodes.first().map(|n| n.0)) {
                self.keep_trees(s);
            }
        }
    }

    /// Every event of every file on the map has its cluster (or it is known that this cannot be done).
    pub(super) fn whole_ready(&self) -> bool {
        let Some(c) = &self.disc.clus else { return false };
        !self.disc.remodel && (c.model.is_none() || self.disc.look.whole.as_ref().is_some_and(|w| w.key == clus_key(c) && w.job.is_none() && (w.failed.is_some() || w.got.iter().all(Option::is_some))))
    }

    /// An approval is waiting for the whole files.
    pub(super) fn approval_waits(&self) -> bool {
        self.disc.look.waiting.is_some()
    }

    /// What a waiting approval waits for.
    fn waits_for(&self) -> String {
        if self.disc.remodel {
            return "Working out the saved clusters again".into();
        }
        let (n, m) = self.disc.look.whole.as_ref().map_or((0, 0), |w| (w.got.iter().filter(|g| g.is_some()).count(), w.got.len()));
        if m == 0 { "Placing every cell".into() } else { format!("Placing every cell: file {} of {m}", (n + 1).min(m)) }
    }

    fn approve_waiting(&mut self) {
        let Some((key, _)) = &self.disc.look.waiting else { return };
        if self.disc.clus.as_ref().map(clus_key) != Some(*key) || self.disc.is_busy() || self.disc.look.map_only {
            // other clusters by now: that approval means nothing any more
            self.disc.look.waiting = None;
        } else if self.whole_ready() {
            let (_, which) = self.disc.look.waiting.take().unwrap();
            if self.disc.clus.as_ref().is_some_and(|c| c.model.is_none()) && !self.disc.look.map_only {
                self.status = "Not approved: these clusters cannot place other events. Press Approve again to use the map's events only.".into();
            } else {
                self.approve_and_keep(&which);
            }
        }
    }

    /// Approve `which` (clusters already in the tree under one of their names stay in that population).
    pub(super) fn approve_now(&mut self, which: &[usize], scope: Scope) -> bool {
        if scope == Scope::FullFile {
            self.remodel_now();
        }
        let (Some(input), Some(res)) = (self.disc.input.clone(), self.disc.clus.clone()) else { return false };
        let names: Vec<String> = which.iter().map(|&c| self.cluster_name(c)).collect();
        let on: Vec<bool> = (0..res.n_clusters).map(|c| which.contains(&c) || (self.disc_placed(c).is_some() && names.contains(&self.cluster_name(c)))).collect();
        let placed: Vec<(usize, Arc<embed::PlacedEvents>)> = match &self.disc.look.whole {
            Some(w) if w.key == clus_key(&res) => input.request.samples.iter().zip(&w.placed).filter_map(|(&s, p)| Some((s, p.clone()?))).collect(),
            _ => vec![],
        };
        match embed::approve_placed(&mut self.session, &input, &res, &self.disc.names, &on, scope, &placed) {
            Err(e) => {
                self.status = format!("Not approved: {e}");
                false
            }
            Ok(a) => {
                self.disc.look.placed.resize(res.n_clusters, None);
                for c in (0..res.n_clusters).filter(|&c| on[c]) {
                    let mine = self.cluster_name(c);
                    self.disc.look.placed[c] = a.made.iter().find(|m| m.0 == mine).map(|m| Placed { nodes: m.2.clone(), scope });
                    // the tree's name, where a drawn gate already had this one
                    if let Some(m) = a.made.iter().find(|m| m.0 == mine && m.1 != mine) {
                        self.disc.look.given.insert(c, m.1.clone());
                    }
                }
                self.disc_rename();
                let of = self.pooled_of();
                self.status = format!("Added {} to the gating tree under {} in {} ({}). One Undo takes {} back.", a.names.join(", "), if of == "all events" { "All Events".into() } else { of }, super::glance::count_of(a.samples, "sample", "samples"), if scope == Scope::FullFile { "whole files" } else { "map events only" }, if a.names.len() == 1 { "it" } else { "them" });
                true
            }
        }
    }

    /// Take the populations of `ks` out of the gating tree; the clusters keep their names.
    fn disc_remove(&mut self, ks: &[usize]) {
        let nodes: std::collections::BTreeSet<(usize, NodeId)> = ks.iter().filter_map(|&c| self.disc_placed(c)).flat_map(|p| self.placed_nodes(p).collect::<Vec<_>>()).collect();
        let Some(&(first, _)) = nodes.first() else { return };
        let r = self.session.as_one_step(|s| nodes.iter().filter(|(si, n)| s.tree(*si).is_alive(*n)).copied().collect::<Vec<_>>().into_iter().try_for_each(|(si, n)| s.delete(si, n).map(|_| ())));
        self.keep_trees(first);
        match r {
            Ok(()) => self.status = "Taken out of the gating tree. The name stays.".into(),
            Err(e) => self.fail(e),
        }
    }

    // ---- worked out in the background ---------------------------------------------------------------------

    /// Stability and whole-file counts, started and collected while one of the two screens is drawn.
    pub(super) fn disc_background(&mut self, ctx: &egui::Context) {
        let (Some(input), Some(clus)) = (self.disc.input.as_ref(), self.disc.clus.as_ref()) else { return };
        if clus.labels.len() != input.n() {
            return;
        }
        let key = clus_key(clus);
        let done = self.disc.look.stab.as_mut().and_then(|(k, j)| j.poll().map(|r| (*k, r)));
        if let Some((k, r)) = done {
            self.disc.look.stab = None;
            match r {
                Ok(stab) if k == key => self.disc.stability = Some(StabilityReport { key, stab }),
                Err(_) => self.disc.look.stab_failed = Some(k),
                _ => {}
            }
        }
        let known = self.disc.stability.as_ref().is_some_and(|r| r.key == key);
        if !known && self.disc.look.stab.is_none() && self.disc.look.stab_failed != Some(key) && quick(clus.actual) && !self.disc.is_busy() {
            let (i, c) = (input.clone(), clus.clone());
            self.disc.look.stab = Some((key, jobs::spawn("Stability", move || embed::cluster_stability(&i, &c, 10, 0.9, 20_000))));
        }
        self.whole_counts(key);
        self.approve_waiting();
        if self.approval_waits() || self.disc.look.stab.is_some() || self.disc.look.whole.as_ref().is_some_and(|w| w.job.is_some()) {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }
    }

    fn whole_counts(&mut self, key: u64) {
        if self.disc.look.map_only || self.disc.is_busy() {
            return;
        }
        let Some(input) = self.disc.input.as_ref() else { return };
        let Some(model) = self.disc.clus.as_ref().and_then(|c| c.model.as_ref()) else { return };
        let samples = &input.request.samples;
        let m = samples.len();
        if samples.iter().any(|&s| s >= self.session.samples().len()) {
            return;
        }
        let l = &mut self.disc.look;
        if l.whole.as_ref().map_or(true, |w| w.key != key || w.got.len() != m) {
            l.whole = Some(Whole { key, got: vec![None; m], placed: vec![None; m], of: vec![usize::MAX; m], seen: vec![u64::MAX; m], job: None, failed: None });
        }
        let w = l.whole.as_mut().unwrap();
        if let Some((i, r)) = w.job.as_mut().and_then(|(i, j)| j.poll().map(|r| (*i, r))) {
            w.job = None;
            match r {
                Ok((counts, p)) => {
                    w.got[i] = Some((p.rows.len(), counts));
                    w.placed[i] = Some(Arc::new(p));
                }
                Err(e) => w.failed = Some(e),
            }
        }
        // a gate above the clusters moved: that sample is counted again
        for (i, &s) in samples.iter().enumerate() {
            let v = self.session.version(s);
            if w.seen[i] != v {
                w.seen[i] = v;
                let now = match embed::restrict_node(&self.session, s, &input.request.restrict) {
                    Some(n) if n != GateTree::ROOT => self.session.count(s, n),
                    Some(_) => self.session.sample(s).n_events,
                    None => 0,
                };
                if w.of[i] != now {
                    w.of[i] = now;
                    (w.got[i], w.placed[i]) = (None, None);
                }
            }
        }
        if w.job.is_some() || w.failed.is_some() {
            return;
        }
        let Some(i) = w.got.iter().position(Option::is_none) else { return };
        let (s, k) = (samples[i], self.disc.clus.as_ref().map_or(0, |c| c.n_clusters));
        if w.of[i] == 0 {
            w.got[i] = Some((0, vec![0; k]));
            return;
        }
        let events = match embed::to_place(&mut self.session, s, &input.request) {
            Ok(e) => e,
            Err(e) => {
                w.failed = Some(e);
                return;
            }
        };
        let model = model.clone();
        w.job = Some((i, jobs::spawn("Counting whole files", move || {
            let mut c = vec![0usize; k];
            let p = events.place(&model)?;
            p.labels.iter().flatten().filter(|l| **l < k).for_each(|l| c[*l] += 1);
            Ok((c, p))
        })));
    }

    /// For each pooled sample: (events of `ks`, events of the population the map was made of). `None` while it is
    /// being counted.
    pub(crate) fn cluster_share(&self, ks: &[usize], scope: Scope) -> Vec<(usize, Option<(usize, usize)>)> {
        let (Some(input), Some(clus)) = (self.disc.input.as_ref(), self.disc.clus.as_ref()) else { return vec![] };
        let mut on_map: BTreeMap<usize, (usize, usize)> = BTreeMap::new();
        if scope == Scope::Embedded {
            for (r, l) in input.rows.iter().zip(clus.labels.iter()) {
                let e = on_map.entry(r.0).or_default();
                e.0 += usize::from(l.is_some_and(|l| ks.contains(&l)));
                e.1 += 1;
            }
        }
        let whole = self.disc.look.whole.as_ref().filter(|w| w.key == clus_key(clus));
        input.request.samples.iter().enumerate().map(|(i, &s)| {
            let v = match scope {
                Scope::Embedded => Some(on_map.get(&s).copied().unwrap_or_default()),
                Scope::FullFile => whole.and_then(|w| w.got.get(i)?.as_ref()).map(|(n, c)| (ks.iter().map(|&k| c[k]).sum(), *n)),
            };
            (s, v)
        }).collect()
    }

    // ---- keys, setup line -----------------------------------------------------------------------------------

    /// The keys of the two cluster screens, when nothing is being typed.
    pub(super) fn disc_keys(&mut self, ctx: &egui::Context) {
        if !self.on_cluster_screen() || ctx.memory(|m| m.focused().is_some()) {
            return;
        }
        let (undo, redo) = ctx.input_mut(|i| {
            let z = i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z);
            let y = i.consume_key(Modifiers::COMMAND, Key::Y);
            (i.consume_key(Modifiers::COMMAND, Key::Z), y || z)
        });
        if undo || redo {
            self.disc_undo(!undo);
        }
        let Some(k) = self.disc.clus.as_ref().map(|c| c.n_clusters).filter(|&k| k > 0) else { return };
        let on = self.disc.look.on();
        let step = ctx.input_mut(|i| {
            let back = i.consume_key(Modifiers::NONE, Key::ArrowLeft) || i.consume_key(Modifiers::NONE, Key::ArrowUp);
            let next = i.consume_key(Modifiers::NONE, Key::ArrowRight) || i.consume_key(Modifiers::NONE, Key::ArrowDown);
            next as i32 - back as i32
        });
        if step != 0 {
            let order = self.cluster_order(k);
            let to = match (on.first(), step > 0) {
                (None, true) => 0,
                (None, false) => k - 1,
                (Some(c), true) => (order.iter().position(|o| o == c).unwrap_or(0) + 1) % k,
                (Some(c), false) => (order.iter().position(|o| o == c).unwrap_or(0) + k - 1) % k,
            };
            self.disc_look_at(order.get(to).copied(), false);
        }
        if on.is_empty() {
            return;
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
            self.disc.look.to_name = true;
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            self.disc_look_at(None, false);
        }
    }

    /// The first result folds the setup of the two screens away (its line above the map opens it again); a panel the
    /// user opened or folded stays as it is.
    pub(super) fn fold_setup_once(&mut self) {
        for m in [Module::DimReduction, Module::Clustering] {
            self.docks.entry(m).or_insert(super::docks::DockState { left: false, right: m == Module::DimReduction, bottom: false });
        }
    }

    /// "3 samples · 9,000 events of Live · 9 markers · UMAP": what the result was made from, each part a way to change it.
    pub(super) fn setup_line(&mut self, ui: &mut egui::Ui) {
        let Some(input) = self.disc.input.as_ref() else { return };
        let r = &input.request;
        let mut parts = vec![
            (super::glance::count_of(r.samples.len(), "sample", "samples"), "Samples"),
            (format!("{} events of {}", thousands(input.n()), self.pooled_of()), "Events"),
            (super::glance::count_of(r.features.len(), "marker", "markers"), "Markers"),
        ];
        if self.disc.emb.is_some() {
            parts.push((r.method.label().to_string(), "Method"));
        }
        if self.module == Module::Clustering {
            if let Some(c) = &self.disc.clus {
                parts.push((format!("{}, {} clusters", c.actual.label(), c.n_clusters), "Clusters"));
            }
        }
        let mut go = None;
        for (i, (text, part)) in parts.iter().enumerate() {
            if i > 0 {
                ui.label(RichText::new("·").size(12.0).color(theme::faint()));
            }
            if ui.add(egui::Link::new(RichText::new(text).size(12.0))).on_hover_text("What this was made from. Click to change it.").clicked() {
                go = Some(*part);
            }
        }
        match go {
            Some("Clusters") => self.set_dock(Side::Right, true),
            // the map's own method is set on the Dim. Reduction screen
            Some("Method") if self.module == Module::Clustering => self.set_module(Module::DimReduction),
            Some(part) => self.disc.look.goto = Some(part),
            None => return,
        }
        if self.disc.look.goto.is_some() {
            self.set_dock(Side::Left, true);
        }
    }

    /// A heading of the setup, scrolled to when it was asked for.
    pub(super) fn setup_section(&mut self, ui: &mut egui::Ui, title: &str) {
        theme::section(ui, title);
        if self.disc.look.goto.is_some_and(|g| title.starts_with(g)) {
            ui.scroll_to_cursor(Some(Align::TOP));
            self.disc.look.goto = None;
        }
    }

    // ---- the outline on the map ------------------------------------------------------------------------------

    fn outline_of(&mut self, ks: Vec<usize>) -> Rc<Vec<Line>> {
        let (Some(emb), Some(clus)) = (self.disc.emb.as_ref(), self.disc.clus.as_ref()) else { return Rc::default() };
        if clus.labels.len() * 2 != emb.xy.len() {
            return Rc::default();
        }
        let of = (clus_key(clus), emb.xy.first().map_or(0, |x| x.to_bits() as usize) ^ emb.xy.len());
        let l = &mut self.disc.look;
        if l.outlines_of != of {
            l.outlines.clear();
            l.outlines_of = of;
        }
        if let Some(o) = l.outlines.get(&ks) {
            return o.clone();
        }
        let o = Rc::new(outline(&emb.xy, &|i| clus.labels[i].is_some_and(|c| ks.contains(&c))));
        l.outlines.insert(ks, o.clone());
        o
    }

    /// The line round the clusters looked at, and a thin one round the cluster under the pointer.
    pub(super) fn draw_outlines(&mut self, p: &egui::Painter, plot: Rect, range: Range, hover: Option<usize>) {
        self.disc.look.hover = hover;
        let on = self.disc.look.on();
        let map = super::graph::Mapper { rect: plot, range };
        let p = p.with_clip_rect(plot.intersect(p.clip_rect()));
        let ring = |app: &mut App, ks: Vec<usize>, w: f32| {
            let o = app.outline_of(ks);
            for (colour, width) in [(Color32::from_white_alpha(230), w + 2.4), (Color32::from_rgb(0x1c, 0x1f, 0x23), w)] {
                for [a, b] in o.iter() {
                    p.line_segment([map.to_screen(*a), map.to_screen(*b)], Stroke::new(width, colour));
                }
            }
        };
        if let Some(h) = hover.filter(|h| !on.contains(h)) {
            ring(self, vec![h], 0.8);
        }
        if !on.is_empty() {
            ring(self, on, 1.7);
        }
    }

    /// The map with its legend and the lines round the clusters looked at, as on the screen.
    pub(super) fn map_figure_as_seen(&mut self) -> Option<crate::figure::Figure> {
        use crate::figure::Item;
        let mut fig = self.single_map_figure(640)?;
        let (range, on) = (self.disc.range?, self.disc.look.on());
        if !on.is_empty() {
            // where the first panel of a split figure lies
            let (x, y, side) = fig.items.iter().find_map(|i| if let Item::Image { x, y, w, .. } = i { Some((*x, *y, *w)) } else { None })?;
            let at = |p: (f64, f64)| (x + ((p.0 - range.x0) / (range.x1 - range.x0)) as f32 * side, y + (1.0 - (p.1 - range.y0) / (range.y1 - range.y0)) as f32 * side);
            let lines = self.outline_of(on);
            let items = [([255, 255, 255, 230], 2.0), ([0x1c, 0x1f, 0x23, 255], 0.9)]
                .into_iter()
                .flat_map(|(c, w)| lines.iter().map(move |[a, b]| Item::Line { a: at(*a), b: at(*b), stroke: crate::figure::Stroke::new(c, w) }))
                .collect();
            fig.push(Item::Clip { x, y, w: side, h: side, items });
        }
        Some(fig)
    }

    // ---- beside the map ----------------------------------------------------------------------------------------

    /// A name field: Enter or leaving it takes the name, Esc leaves it as it was.
    fn name_field(&mut self, ui: &mut egui::Ui, place: &str, ks: &[usize], width: f32) -> egui::Response {
        let id = egui::Id::new(("cluster name", place, ks));
        let groups = self.by_name(ks);
        let cur = if groups.len() == 1 { groups[0].0.clone() } else { String::new() };
        let mut text = match &self.disc.look.typing {
            Some((i, t)) if *i == id => t.clone(),
            _ => cur.clone(),
        };
        let hint = if ks.len() > 1 { format!("One name for {} clusters", ks.len()) } else { "Name".into() };
        let r = ui.add(egui::TextEdit::singleline(&mut text).id(id).desired_width(width).hint_text(hint));
        if r.gained_focus() || r.changed() {
            self.disc.look.typing = Some((id, text.clone()));
        }
        if r.lost_focus() {
            self.disc.look.typing = None;
            let (esc, enter) = ui.input(|i| (i.key_pressed(Key::Escape), i.key_pressed(Key::Enter)));
            if !esc && (enter || text.trim() != cur) && !(ks.len() > 1 && text.trim().is_empty()) {
                self.disc_name(ks, &text);
            }
        }
        r
    }

    /// Ready to approve, or already in the tree.
    fn tick(&mut self, ui: &mut egui::Ui, ks: &[usize]) {
        if ks.iter().all(|&c| self.disc_placed(c).is_some()) {
            // as wide as the tick box it replaces, so the rows stay in line
            let sp = ui.spacing();
            let (all, resp) = ui.allocate_exact_size(Vec2::new(sp.icon_width + sp.icon_spacing, 16.0), Sense::hover());
            let r = Rect::from_min_size(all.min, Vec2::splat(16.0));
            let s = Stroke::new(1.8_f32, theme::good());
            ui.painter().line_segment([r.lerp_inside(Vec2::new(0.15, 0.55)), r.lerp_inside(Vec2::new(0.4, 0.8))], s);
            ui.painter().line_segment([r.lerp_inside(Vec2::new(0.4, 0.8)), r.lerp_inside(Vec2::new(0.88, 0.2))], s);
            resp.on_hover_text("In the gating tree");
            return;
        }
        let was = ks.iter().all(|&c| self.disc.picked.get(c) == Some(&true) || self.disc_placed(c).is_some());
        let mut on = was;
        if ui.checkbox(&mut on, "").on_hover_text("Ready to approve").changed() {
            self.disc_tick(ks, on);
        }
    }

    fn curve(&mut self, j: usize, ks: Vec<usize>) -> Rc<Vec<f32>> {
        const B: usize = 60;
        let (Some(input), Some(clus)) = (self.disc.input.as_ref(), self.disc.clus.as_ref()) else { return Rc::default() };
        let key = clus_key(clus);
        let l = &mut self.disc.look;
        if l.curves_of != key {
            l.curves.clear();
            l.curves_of = key;
        }
        if let Some(c) = l.curves.get(&(j, ks.clone())) {
            return c.clone();
        }
        let col = input.column(j);
        let (a, b) = (stats::percentile(&col, 0.5), stats::percentile(&col, 99.5));
        let (lo, hi) = if b > a { (a - 0.12 * (b - a), b + 0.12 * (b - a)) } else { (a - 0.5, a + 0.5) };
        let mut h = vec![0.0f32; B];
        for (v, lab) in col.iter().zip(clus.labels.iter()).filter(|(v, _)| v.is_finite()) {
            if ks.is_empty() || lab.is_some_and(|c| ks.contains(&c)) {
                h[(((v - lo) / (hi - lo) * B as f64).max(0.0) as usize).min(B - 1)] += 1.0;
            }
        }
        for _ in 0..2 {
            let w = h.clone();
            for i in 0..B {
                h[i] = 0.25 * w[i.saturating_sub(1)] + 0.5 * w[i] + 0.25 * w[(i + 1).min(B - 1)];
            }
        }
        let top = h.iter().copied().fold(f32::MIN_POSITIVE, f32::max);
        h.iter_mut().for_each(|x| *x /= top);
        let c = Rc::new(h);
        l.curves.insert((j, ks), c.clone());
        c
    }

    /// The column beside the map: the cluster looked at above, what is ready to approve below.
    pub(super) fn look_column(&mut self, ui: &mut egui::Ui) {
        if self.disc.clus.is_none() {
            return;
        }
        egui::TopBottomPanel::bottom("look_foot").resizable(false).show_separator_line(false).frame(egui::Frame::none().inner_margin(egui::Margin::symmetric(10.0, 8.0))).show_inside(ui, |ui| self.look_foot(ui));
        egui::CentralPanel::default().frame(egui::Frame::none().inner_margin(egui::Margin { left: 10.0, right: 10.0, top: 8.0, bottom: 0.0 })).show_inside(ui, |ui| {
            theme::panel_scroll(ui, |ui| self.look_body(ui));
        });
    }

    fn look_body(&mut self, ui: &mut egui::Ui) {
        let ks = self.disc.look.on();
        let (Some(input), Some(clus)) = (self.disc.input.as_ref(), self.disc.clus.as_ref()) else { return };
        if ks.is_empty() {
            theme::caption(ui, "Click a cluster on the map or in the list. Its name, its share of each sample and its markers show here. Give two clusters the same name to make them one population.");
            return;
        }
        let feats = input.request.features.clone();
        let (n, all) = (ks.iter().map(|&c| clus.counts[c]).sum::<usize>(), input.n().max(1));
        let key = clus_key(clus);
        ui.horizontal(|ui| {
            self.tick(ui, &ks);
            ks.iter().take(4).for_each(|&c| {
                swatch(ui, c);
            });
            let w = ui.available_width() - 4.0;
            let r = self.name_field(ui, "look", &ks, w).on_hover_text("Enter takes the name and ticks the cluster. An empty name goes back to the one from its markers.");
            if std::mem::take(&mut self.disc.look.to_name) {
                r.request_focus();
            }
        });
        let pt = self.partners(&ks);
        if !pt.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("One population with").size(11.5).color(theme::muted()));
                for c in pt {
                    if swatch(ui, c).on_hover_text(format!("Cluster {}. Click to look at it.", c + 1)).clicked() {
                        self.disc_look_at(Some(c), false);
                    }
                }
            });
        }
        let stab = self.disc.stability.as_ref().filter(|r| r.key == key && ks.len() == 1).map(|r| (r.stab.jaccard[ks[0]], r.stab.dissolved[ks[0]], r.stab.runs));
        let judged = stab.filter(|s| s.0 > 0.5).map(|s| format!(" Re-run {} times: {} (Jaccard {:.2}).", s.2, stability_verdict(s.0), s.0)).unwrap_or_default();
        ui.label(RichText::new(format!("{} events on the map, {:.1} %.{judged}", thousands(n), 100.0 * n as f64 / all as f64)).size(11.5).color(theme::muted())).on_hover_text("The line on the map holds 9 of 10 of these events.");
        if let Some((j, d, runs)) = stab.filter(|s| s.0 <= 0.5) {
            warn(ui, &format!("Dissolved in {d} of {runs} re-runs (Jaccard {j:.2}). Give it a neighbour's name to merge them."));
        }
        // ---- the share of every sample
        ui.add_space(6.0);
        let scope = self.disc_placed(ks[0]).map_or(self.disc_scope(), |p| p.scope);
        let shares = self.cluster_share(&ks, scope);
        let pct = |v: &(usize, usize)| 100.0 * v.0 as f64 / v.1.max(1) as f64;
        let end = super::glance::axis_end(shares.iter().filter_map(|s| s.1.as_ref().map(pct)).fold(0.0, f64::max));
        let of = self.pooled_of();
        let failed = self.disc.look.whole.as_ref().and_then(|w| w.failed.clone());
        let from = super::picture::start(ui);
        let shown = ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            let w = ui.available_width();
            let font = egui::FontId::proportional(11.0);
            for (s, v) in &shares {
                let (r, resp) = ui.allocate_exact_size(Vec2::new(w, 17.0), Sense::hover());
                let name = theme::elide_middle(ui, &self.short_sample(*s), &font, w * 0.34);
                let p = ui.painter();
                p.text(r.left_center(), egui::Align2::LEFT_CENTER, name, font.clone(), theme::text());
                let bar = Rect::from_min_max(Pos2::new(r.left() + w * 0.37, r.top() + 5.0), Pos2::new(r.right() - 48.0, r.bottom() - 5.0));
                p.rect_filled(bar, 2.0, theme::line());
                if let Some(v) = v {
                    let mut b = bar;
                    b.set_width(bar.width() * (pct(v) / end).clamp(0.0, 1.0) as f32);
                    p.rect_filled(b, 2.0, PALETTE[ks[0] % PALETTE.len()]);
                    p.text(r.right_center(), egui::Align2::RIGHT_CENTER, format!("{:.1} %", pct(v)), egui::FontId::monospace(11.0), theme::text());
                } else {
                    p.text(r.right_center(), egui::Align2::RIGHT_CENTER, if failed.is_some() { "–" } else { "…" }, font.clone(), theme::faint());
                }
                resp.on_hover_text(match v {
                    Some(v) => format!("{}: {} of {} events of {of}{}", self.short_sample(*s), thousands(v.0), thousands(v.1), if scope == Scope::Embedded { " on the map" } else { "" }),
                    None => failed.clone().unwrap_or_else(|| "Counting the whole file".into()),
                });
            }
        });
        super::picture::shown(ui, "cluster share", format!("{} in every sample", self.cluster_name(ks[0])), shown.response.rect, from);
        theme::caption(ui, format!("% of {of}, {}", if scope == Scope::FullFile { "every event of the file" } else { "map events only" }));
        // ---- its markers against everything
        ui.add_space(6.0);
        let ink = PALETTE[ks[0] % PALETTE.len()];
        let from = super::picture::start(ui);
        let shown = ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            for (j, f) in feats.iter().enumerate() {
                let (every, mine) = (self.curve(j, vec![]), self.curve(j, ks.clone()));
                let w = ui.available_width();
                let (r, resp) = ui.allocate_exact_size(Vec2::new(w, 22.0), Sense::hover());
                let font = egui::FontId::proportional(11.0);
                let name = theme::elide_middle(ui, &self.session.marker(f).unwrap_or_else(|| short_name(f)), &font, w * 0.34);
                let p = ui.painter();
                p.text(r.left_center(), egui::Align2::LEFT_CENTER, name, font, theme::text());
                let plot = Rect::from_min_max(Pos2::new(r.left() + w * 0.37, r.top() + 1.0), r.right_bottom());
                hill(p, plot, &every, theme::faint().gamma_multiply(0.25), theme::faint().gamma_multiply(0.6));
                hill(p, plot, &mine, ink.gamma_multiply(0.4), ink);
                p.line_segment([plot.left_bottom(), plot.right_bottom()], Stroke::new(1.0_f32, theme::line()));
                resp.on_hover_text(format!("{f}. Coloured: this cluster. Grey: every event on the map. Each to its own peak."));
            }
        });
        super::picture::shown(ui, "cluster markers", format!("Markers of {}", self.cluster_name(ks[0])), shown.response.rect, from);
    }

    /// Whole files unless the user chose otherwise, or the clusters cannot place other events.
    pub(crate) fn disc_scope(&self) -> Scope {
        if self.disc.look.map_only || (!self.disc.remodel && self.disc.clus.as_ref().map_or(true, |c| c.model.is_none())) { Scope::Embedded } else { Scope::FullFile }
    }

    fn look_foot(&mut self, ui: &mut egui::Ui) {
        let ks = self.disc.look.on();
        let ready = self.disc_ready();
        if !ks.is_empty() && ks.iter().all(|&c| self.disc_placed(c).is_some()) {
            let p = self.disc_placed(ks[0]).unwrap().clone();
            let m = self.placed_nodes(&p).count();
            let of = self.pooled_of();
            theme::caption(ui, format!("In the gating tree under {}, in {}{}.", if of == "all events" { "All Events".into() } else { of }, super::glance::count_of(m, "sample", "samples"), if p.scope == Scope::Embedded { ", map events only" } else { "" }));
            ui.horizontal(|ui| {
                if ui.button("Show in the tree").clicked() {
                    let at = self.placed_nodes(&p).next();
                    if let Some(at) = at {
                        self.session.selected = Some(at);
                        self.set_module(Module::Workstation);
                        self.ws.pops_open = true;
                    }
                }
                if ui.button("Remove").on_hover_text("Take it out of the gating tree in every sample, with the gates inside it. Its name stays, and Ctrl+Z puts it back.").clicked() {
                    self.disc_remove(&ks);
                }
            });
            ui.add_space(4.0);
        }
        let todo = if ready.is_empty() { ks.iter().copied().filter(|&c| self.disc_placed(c).is_none()).collect() } else { ready.clone() };
        if todo.is_empty() {
            return;
        }
        let groups = self.by_name(&todo);
        let places: Vec<(usize, NodeId)> = self.disc.input.as_ref().map(|i| i.request.samples.iter().filter(|&&s| s < self.session.samples().len()).filter_map(|&s| Some((s, embed::restrict_node(&self.session, s, &i.request.restrict)?))).collect()).unwrap_or_default();
        egui::ScrollArea::vertical().id_salt("look_ready").max_height(110.0).show(ui, |ui| {
            for (name, cs) in &groups {
                let as_ = embed::free_name(&self.session, &places, name);
                if ready.is_empty() && as_ == *name {
                    continue;
                }
                ui.horizontal(|ui| {
                    for &c in cs {
                        if swatch(ui, c).clicked() {
                            self.disc_look_at(Some(c), false);
                        }
                    }
                    ui.add(egui::Label::new(RichText::new(name).size(12.0)).truncate()).on_hover_text(name);
                    if as_ != *name {
                        ui.label(RichText::new(format!("becomes {as_}")).size(11.0).color(theme::warn())).on_hover_text("A gate you drew has this name and stays as it is.");
                    }
                });
            }
        });
        let (can, how) = self.disc.clus.as_ref().map(|c| (c.model.is_some() || self.disc.remodel, c.model.as_ref().map(|m| m.how()).unwrap_or_default())).unwrap_or_default();
        if can {
            ui.horizontal(|ui| {
                ui.radio_value(&mut self.disc.look.map_only, false, "Whole files").on_hover_text(format!("Every event of each file is placed: {how}"));
                ui.radio_value(&mut self.disc.look.map_only, true, "Map events only").on_hover_text("Only the events drawn on the map. Their % of the parent population is far too small.");
            });
        } else {
            theme::caption(ui, "These clusters cannot place other events, so only the map's events are used.");
        }
        if self.approval_waits() {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(14.0));
                ui.label(RichText::new(self.waits_for()).size(12.0));
                if ui.small_button("Stop").on_hover_text("Nothing is added to the gating tree").clicked() {
                    self.disc.look.stop_waiting();
                }
            });
            theme::caption(ui, "The populations are added when this is done. You can go on working.");
            return;
        }
        let label = if groups.len() == 1 { format!("Approve {}", groups[0].0) } else { format!("Approve {} populations", groups.len()) };
        let font = egui::TextStyle::Button.resolve(ui.style());
        let label = theme::elide_middle(ui, &label, &font, ui.available_width() - 20.0);
        if ui.add_enabled(!self.disc.is_busy(), egui::Button::new(RichText::new(label).strong()).fill(theme::accent_dim()).min_size(Vec2::new(ui.available_width(), 28.0))).on_hover_text("Adds them to the gating tree of every sample on the map. One Undo takes them back.").clicked() {
            self.approve_soon(todo);
        }
    }

    // ---- one row per cluster --------------------------------------------------------------------------------------

    /// The list in the right dock of Dim. Reduction: tick, name, events.
    pub(super) fn cluster_rows(&mut self, ui: &mut egui::Ui) {
        let Some((k, counts)) = self.disc.clus.as_ref().map(|c| (c.n_clusters, c.counts.clone())) else { return };
        let total = counts.iter().sum::<usize>().max(1);
        for c in 0..k {
            ui.horizontal(|ui| {
                self.tick(ui, &[c]);
                swatch(ui, c);
                let on = self.disc.look.sel.get(c) == Some(&true);
                let name = self.cluster_name(c);
                let right = format!("{}  {:.1}%", counts[c], 100.0 * counts[c] as f64 / total as f64);
                let w = (ui.available_width() - 100.0).max(60.0);
                let font = egui::FontId::proportional(12.0);
                let shown = theme::elide_middle(ui, &name, &font, w);
                if ui.selectable_label(on, RichText::new(shown).size(12.0)).on_hover_text(name).clicked() {
                    self.disc_look_at(Some(c), ui.input(|i| i.modifiers.command || i.modifiers.shift));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| ui.label(RichText::new(right).monospace().size(11.0).color(theme::muted())));
            });
        }
    }

    /// Clustering's list: a row per cluster with its tick, name, median of every marker, size, stability and MEM label.
    pub(super) fn cluster_list(&mut self, ui: &mut egui::Ui) {
        self.ensure_mem();
        let (Some(input), Some(res)) = (self.disc.input.clone(), self.disc.clus.clone()) else { return };
        let (k, d, key) = (res.n_clusters, input.d(), clus_key(&res));
        let total = res.counts.iter().sum::<usize>().max(1);
        let jac: Option<Vec<(f64, usize, usize)>> = self.disc.stability.as_ref().filter(|r| r.key == key).map(|r| r.stab.jaccard.iter().zip(&r.stab.dissolved).map(|(j, x)| (*j, *x, r.stab.runs)).collect());
        let mem: Option<Vec<String>> = self.disc.mem.as_ref().filter(|m| m.0 == key).and_then(|m| m.1.clone());
        let markers: Vec<String> = input.request.features.iter().map(|f| self.session.marker(f).unwrap_or_else(|| short_name(f))).collect();
        let stat: Vec<(f64, f64)> = (0..d).map(|j| {
            let col: Vec<f64> = (0..k).map(|c| res.medians[c * d + j]).collect();
            (stats::mean(&col), stats::sd(&col))
        }).collect();
        ui.horizontal(|ui| {
            ui.label(RichText::new("Clusters").strong());
            let sep = res.separation;
            ui.label(RichText::new(format!("Separation {sep:.2}, {}", embed::separation_verdict(sep))).size(11.5).color(if sep < 0.15 { theme::warn() } else { theme::muted() })).on_hover_text("Mean silhouette of a subsample. k-means and FlowSOM always return the number of clusters asked for; this says how separate they are.");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.small_button("Copy table").on_hover_text("Every column as tab-separated text").clicked() {
                    let mut t = format!("cluster\tevents\tpercent\t{}{}\tMEM\n", markers.join("\t"), if jac.is_some() { "\tjaccard" } else { "" });
                    for c in 0..k {
                        t += &format!("{}\t{}\t{:.1}\t{}{}\t{}\n", self.cluster_name(c), res.counts[c], 100.0 * res.counts[c] as f64 / total as f64, (0..d).map(|j| format!("{:.4}", res.medians[c * d + j])).collect::<Vec<_>>().join("\t"), jac.as_ref().map_or(String::new(), |s| format!("\t{:.2}", s[c].0)), mem.as_ref().map_or("", |m| m[c].as_str()));
                    }
                    ui.ctx().copy_text(t);
                    self.status = "Cluster table copied.".into();
                }
                if ui.small_button("Export…").on_hover_text("The list as a picture: PNG, TIFF, WebP, SVG or PDF at any size and resolution").clicked() {
                    super::picture::ask(ui.ctx(), super::picture::Ask::Export("cluster list".into()));
                }
                super::picture::format_menu(ui);
                if ui.small_button("Copy image").clicked() {
                    super::picture::ask(ui.ctx(), super::picture::Ask::Copy("cluster list".into()));
                }
                if ui.small_button("None").on_hover_text("Untick every cluster").clicked() {
                    self.disc_tick(&(0..k).collect::<Vec<_>>(), false);
                }
                if ui.small_button("All").on_hover_text("Tick every cluster").clicked() {
                    self.disc_tick(&(0..k).collect::<Vec<_>>(), true);
                }
            });
        });
        let mut look = None;
        let from = super::picture::start(ui);
        let grid = egui::ScrollArea::both().id_salt("cluster_list").auto_shrink([false, false]).show(ui, |ui| {
            egui::Grid::new("cluster_grid").spacing([8.0, 3.0]).show(ui, |ui| {
                let head = |ui: &mut egui::Ui, t: &str, tip: &str| ui.label(RichText::new(t).size(11.0).color(theme::muted())).on_hover_text(tip);
                ui.label("");
                head(ui, "Cluster", "Type a name to make it a population; two clusters with one name become one");
                for (m, f) in markers.iter().zip(&input.request.features) {
                    head(ui, m, &format!("{f}: the cluster's median in transformed units. Blue: above the other clusters. Red: below them (z-score)."));
                }
                head(ui, "Events", "Events on the map");
                head(ui, "%", "Of the clustered events on the map");
                head(ui, "Stability", "Mean Jaccard over 10 re-runs on 90% subsets (Hennig 2007): 0.75 or more is stable, 0.5 or less dissolves");
                head(ui, "MEM", "The markers that set the cluster apart from the rest (MEM, Diggins et al. 2017), from -10 to +10");
                ui.end_row();
                for c in 0..k {
                    let on = self.disc.look.sel.get(c) == Some(&true);
                    self.tick(ui, &[c]);
                    ui.horizontal(|ui| {
                        ui.set_min_width(212.0);
                        if swatch(ui, c).on_hover_text("Look at it").clicked() {
                            look = Some(c);
                        }
                        let r = self.name_field(ui, "list", &[c], 190.0);
                        if r.gained_focus() {
                            look = Some(c);
                        }
                        if on {
                            ui.painter().rect_stroke(r.rect, 3.0, Stroke::new(1.5_f32, theme::accent()));
                        }
                    });
                    for j in 0..d {
                        let v = res.medians[c * d + j];
                        let z = if stat[j].1 > 0.0 { ((v - stat[j].0) / stat[j].1).clamp(-2.0, 2.0) } else { 0.0 };
                        let col = if z >= 0.0 { Color32::from_rgba_unmultiplied(0, 180, 216, (z / 2.0 * 200.0) as u8 + 20) } else { Color32::from_rgba_unmultiplied(214, 39, 40, (-z / 2.0 * 160.0) as u8 + 20) };
                        let r = egui::Frame::none().fill(col).rounding(3.0).inner_margin(egui::Margin::symmetric(8.0, 3.0)).show(ui, |ui| ui.label(RichText::new(format!("{v:.2}")).monospace().size(11.0))).response;
                        if r.interact(Sense::click()).clicked() {
                            look = Some(c);
                        }
                    }
                    let mono = |t: String| RichText::new(t).monospace().size(11.0);
                    ui.label(mono(thousands(res.counts[c])));
                    ui.label(mono(format!("{:.1}", 100.0 * res.counts[c] as f64 / total as f64)));
                    match &jac {
                        Some(s) => {
                            let (j, x, runs) = s[c];
                            let t = if j.is_nan() { "–".to_string() } else { format!("{j:.2}") };
                            ui.label(mono(t).color(if j <= 0.5 { theme::warn() } else { theme::text() })).on_hover_text(format!("{}: dissolved in {x} of {runs} re-runs", stability_verdict(j)));
                        }
                        None if self.disc.look.stab.is_some() => {
                            ui.label(mono("…".into()).color(theme::faint())).on_hover_text("Being checked");
                        }
                        None => {
                            if ui.link(RichText::new("check").size(11.0)).on_hover_text("Re-runs this clustering 10 times. With this method that can take a while.").clicked() {
                                self.check_stability_now();
                            }
                        }
                    }
                    let label = mem.as_ref().map_or("", |m| m[c].as_str());
                    ui.label(mono(if label.is_empty() && mem.is_some() { "–".into() } else { label.to_string() }));
                    ui.end_row();
                }
            })
            .response
            .rect
        });
        if let Some(c) = look {
            self.disc_look_at(Some(c), ui.input(|i| i.modifiers.command || i.modifiers.shift));
        }
        // the part of the list that is on screen
        super::picture::mark(ui, "cluster list", "Clusters", grid.inner.intersect(grid.inner_rect), from, super::picture::What::Shown, true);
    }
}
