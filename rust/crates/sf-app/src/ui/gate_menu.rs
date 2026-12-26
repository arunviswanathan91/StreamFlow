//! Right-click menus and their dialogs: the gate menu on a plot, the plot's own menu, the population tree menu.
//! (The previous app's menus: open in a new window, rename, convert to polygon, add node, add statistic, colour,
//! gate history, copy / paste gate, apply to all samples, exclusion gate, delete, sub sample, FCS keywords and
//! export FCS.) Every action is an `App` method that returns nothing but sets the status line, so tests can drive
//! them without a menu.

use super::{theme, App, Module};
use crate::session::{DrawTarget, GroupDelete, ALL_SAMPLES};
use crate::session::GraphWindow;
use crate::stats_table::{node_stat, Metric};
use eframe::egui::{self, Color32, RichText};
use sf_gating::{Gate, GateKind, GateTree, NodeId, NodeKind};

/// Where a right-click happened in a plot: the data-space point, and the gate under it, if any.
pub type MenuTarget = ((f64, f64), Option<NodeId>);

pub use crate::stats_table::GateStat;

/// Open dialogs of the right-click menus.
#[derive(Default)]
pub struct Dialogs {
    pub color: Option<(usize, NodeId, [u8; 3])>,
    /// (sample, node, metric index into `STAT_CHOICES`, channel)
    pub stat: Option<(usize, NodeId, usize, String)>,
    /// Samples > Panel spectral check: the report shown.
    pub panel: Option<String>,
    /// FCS diagnostics: (sample, tab 0 summary / 1 parameters / 2 keywords, keyword filter).
    pub diag: Option<(usize, u8, String)>,
    /// The percentile chosen in that dialog (0 means not set yet: 95 is used).
    pub stat_pct: f64,
    pub subsample: Option<(usize, NodeId, usize)>,
    pub keywords: Option<usize>,
    pub history: Option<(usize, NodeId)>,
    /// "What is this population?": (sample, node, the comparison, the suggested name).
    pub describe: Option<(usize, NodeId, crate::describe::Description, String)>,
    /// "Carry to all events": the population, what was learned from, the suggested gating path, the last result.
    pub carry: Option<CarryDlg>,
    /// A group-owned gate whose deletion is being decided.
    pub group_delete: Option<(usize, NodeId)>,
    /// The sample to take out of the workspace, waiting for the user's yes.
    pub take_out: Option<usize>,
    pub mgr: GroupMgr,
    /// How many times a plot menu has been laid out (so tests can tell a menu opened).
    pub plot_menus_shown: u32,
}

#[derive(Clone)]
pub struct CarryDlg {
    pub sample: usize,
    pub training: crate::carry::Training,
    pub path: Vec<crate::carry::PathStep>,
    pub result: Option<String>,
}

/// A statistic as the graphs and the tables write it.
pub(super) fn stat_text(m: Metric, v: Option<f64>) -> String {
    match (m, v) {
        (_, None) => "–".to_string(),
        (Metric::Count, Some(v)) => format!("{v:.0}"),
        (_, Some(v)) => format!("{v:.1}"),
    }
}

pub const STAT_CHOICES: [Metric; 14] = [
    Metric::Count,
    Metric::PctParent,
    Metric::PctTotal,
    Metric::Median,
    Metric::Mean,
    Metric::GeoMean,
    Metric::Mode,
    Metric::Sd,
    Metric::Cv,
    Metric::RobustCv,
    Metric::Mad,
    Metric::Min,
    Metric::Max,
    Metric::Percentile(95.0),
];

fn gate_type_name(g: &Gate) -> &'static str {
    match g.kind {
        GateKind::Rectangle => "Rectangle",
        GateKind::Interval => "Interval",
        GateKind::Ellipse => "Ellipse",
        GateKind::Polygon => "Polygon",
        GateKind::Quadrant(_) => "Quadrant",
        GateKind::CurlyQuad(_) => "Curly quad",
        GateKind::Percentile { .. } => "Percentile range",
        GateKind::Tethered { .. } => "Tethered range",
        GateKind::Indexed(_) => "Event list",
    }
}

impl App {
    // ---- actions ------------------------------------------------------------------------------------

    pub fn gate_copy(&mut self, si: usize, node: NodeId) {
        match self.session.gate_of(si, node) {
            Some(g) if !matches!(g.kind, GateKind::Indexed(_)) => {
                let tree = self.session.tree(si).clone();
                let name = tree.name(node).unwrap_or("gate").to_string();
                // the geometric gates below it go with it (event-list populations hold one file's events and stay)
                let base = tree.path(node).unwrap_or_default();
                let below: Vec<(Vec<String>, Gate)> = tree
                    .self_and_descendants(node)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|&k| k != node)
                    .filter_map(|k| {
                        let p = tree.path(k).ok()?;
                        let g = self.session.gate_of(si, k).filter(|g| !matches!(g.kind, GateKind::Indexed(_)))?;
                        Some((p[base.len()..].to_vec(), g))
                    })
                    .collect();
                self.status = format!("Copied gate '{name}'{}. Right-click a population or a plot and choose Paste gate.", if below.is_empty() { String::new() } else { format!(" with the {} gate(s) below it", below.len()) });
                self.ws.gate_clip = Some((g, name));
                self.ws.gate_clip_below = below;
            }
            Some(_) => self.status = "Subsample and plugin populations hold event numbers of one file and cannot be copied as a gate.".into(),
            None => self.status = "Only a gate can be copied.".into(),
        }
    }

    pub fn gate_paste(&mut self, si: usize, parent: NodeId) {
        let Some((g, name)) = self.ws.gate_clip.clone() else {
            self.status = "Nothing to paste: copy a gate first.".into();
            return;
        };
        // a pasted gate never replaces a sibling of the same name: it gets "name (2)", "name (3)", ...
        let taken: Vec<String> = self.session.tree(si).children(parent).map(|c| c.iter().filter_map(|&k| self.session.tree(si).name(k).ok().map(str::to_string)).collect()).unwrap_or_default();
        let name = if taken.contains(&name) { (2..).map(|i| format!("{name} ({i})")).find(|n| !taken.contains(n)).unwrap() } else { name };
        self.status = match self.session.paste_gate(si, parent, g, &name) {
            Ok(n) => {
                // then the gates that were below it, parents first (the copy was taken in that order)
                let top = self.session.tree(si).path(n).unwrap_or_default();
                let (mut pasted, mut missed) = (0, 0);
                for (rel, gate) in self.ws.gate_clip_below.clone() {
                    let mut parent_path = top.clone();
                    parent_path.extend(rel[..rel.len() - 1].iter().cloned());
                    let refs: Vec<&str> = parent_path.iter().map(String::as_str).collect();
                    match self.session.tree(si).find(&refs) {
                        Some(p) if self.session.paste_gate(si, p, gate, rel.last().unwrap()).is_ok() => pasted += 1,
                        _ => missed += 1,
                    }
                }
                self.session.squash_undo(si, 1 + pasted); // one Ctrl+Z takes the whole paste back
                let c = self.session.count(si, n);
                format!("Pasted '{name}' ({c} events){}{}. Ctrl+Z to undo.", if pasted > 0 { format!(" with {pasted} gate(s) below it") } else { String::new() }, if missed > 0 { format!("; {missed} could not be placed") } else { String::new() })
            }
            Err(e) => e,
        };
    }

    pub fn gate_to_polygon(&mut self, si: usize, node: NodeId) {
        self.status = match self.session.convert_to_polygon(si, node) {
            Ok(c) => format!("Converted to a polygon ({c} events). Drag its corners; right-click an edge and choose Add node. Ctrl+Z to undo."),
            Err(e) => e,
        };
    }

    pub fn gate_add_node(&mut self, si: usize, node: NodeId, at: (f64, f64)) {
        self.status = match self.session.add_polygon_node(si, node, at) {
            Ok(c) => format!("Added a corner ({c} events). Ctrl+Z to undo."),
            Err(e) => e,
        };
    }

    pub fn gate_exclusion(&mut self, si: usize, node: NodeId) {
        let name = self.session.tree(si).name(node).unwrap_or("population").to_string();
        self.status = match self.session.toggle_exclusion(si, node) {
            Ok(true) => format!("'{name}' is now an exclusion gate: it holds what is outside the gate. Ctrl+Z to undo."),
            Ok(false) => format!("'{name}' is a normal gate again."),
            Err(e) => e,
        };
    }

    pub fn gate_apply_all(&mut self, si: usize, node: NodeId) {
        let name = self.session.tree(si).name(node).unwrap_or("population").to_string();
        self.status = match self.session.apply_to_all(si, node) {
            Ok(n) => format!("Applied '{name}' to {n} other sample(s)."),
            Err(e) => e,
        };
    }

    pub fn gate_delete(&mut self, si: usize, node: NodeId) {
        if self.session.gate_owner(si, node).is_some() {
            self.dlg.group_delete = Some((si, node));
            return;
        }
        self.status = match self.session.delete(si, node) {
            Ok(n) => format!("Deleted {n} population(s). Ctrl+Z to undo."),
            Err(e) => e,
        };
    }

    pub fn gate_set_color(&mut self, si: usize, node: NodeId, c: Option<[u8; 3]>) {
        match c {
            Some(c) => {
                self.ws.gate_colors.insert((si, node), c);
            }
            None => {
                self.ws.gate_colors.remove(&(si, node));
            }
        }
    }

    pub fn gate_add_stat(&mut self, si: usize, node: NodeId, metric: Metric, channel: &str) {
        let s = GateStat { metric, channel: channel.to_string() };
        let Ok(path) = self.session.tree(si).path(node) else { return };
        let list = self.session.gate_stats.entry(path).or_default();
        if !list.contains(&s) {
            list.push(s);
        }
    }

    pub fn gate_remove_stat(&mut self, si: usize, node: NodeId, i: usize) {
        let Ok(path) = self.session.tree(si).path(node) else { return };
        if let Some(l) = self.session.gate_stats.get_mut(&path) {
            if i < l.len() {
                l.remove(i);
            }
            if l.is_empty() {
                self.session.gate_stats.remove(&path);
            }
        }
    }

    /// A chosen statistic when it is worked out already for the sample as it is now.
    pub(super) fn known_stat(&self, si: usize, node: NodeId, st: &GateStat) -> Option<Option<f64>> {
        self.ws.stat_cache.get(&(si, node, format!("{:?}|{}", st.metric, st.channel))).filter(|c| c.0 == self.session.version(si)).map(|c| c.1)
    }

    /// The text lines of the statistics chosen for a gate, computed once per edit of the sample.
    pub fn gate_stat_lines(&mut self, si: usize, node: NodeId) -> Vec<String> {
        let Some(list) = self.session.tree(si).path(node).ok().and_then(|p| self.session.gate_stats.get(&p).cloned()) else { return Vec::new() };
        let version = self.session.version(si);
        list.iter()
            .map(|st| {
                let v = self.known_stat(si, node, st).unwrap_or_else(|| {
                    let v = node_stat(&mut self.session, si, node, st.metric, &st.channel);
                    self.ws.stat_cache.insert((si, node, format!("{:?}|{}", st.metric, st.channel)), (version, v));
                    v
                });
                let text = stat_text(st.metric, v);
                format!("{}: {text}", st.label())
            })
            .collect()
    }

    /// The population as an FCS file (the events it holds, all channels, the file's own keywords).
    pub fn population_fcs_bytes(&mut self, si: usize, node: NodeId) -> Result<Vec<u8>, String> {
        let rows: Vec<usize> = {
            let ev = self.session.evaluation(si)?;
            ev.masks.get(node).and_then(|m| m.as_ref()).ok_or("That population no longer exists")?.indices()
        };
        let s = self.session.sample(si);
        let d = s.channels.len();
        let params: Vec<sf_fcs::Param> = (0..d).map(|i| sf_fcs::Param { name: s.channels[i].clone(), stain: s.labels.get(i).cloned().unwrap_or_default(), range: s.ranges[i], bits: 32, exponent: "0,0".into() }).collect();
        let mut events = Vec::with_capacity(rows.len() * d);
        for r in &rows {
            events.extend_from_slice(&s.events[r * d..(r + 1) * d]);
        }
        let mut extra: Vec<(String, String)> = s.keywords.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        extra.sort();
        sf_fcs::write_fcs(&params, &events, &extra)
    }

    fn export_population_fcs(&mut self, si: usize, node: NodeId) {
        let stem = format!("{}_{}", self.session.sample(si).name.trim_end_matches(".fcs"), self.session.tree(si).name(node).unwrap_or("population")).replace(['/', '\\', ':', ' ', '>'], "_");
        let Some(p) = rfd::FileDialog::new().add_filter("FCS", &["fcs"]).set_file_name(format!("{stem}.fcs")).save_file() else { return };
        self.status = match self.population_fcs_bytes(si, node).and_then(|b| std::fs::write(&p, b).map_err(|e| e.to_string())) {
            Ok(()) => format!("Saved {}.", p.display()),
            Err(e) => format!("Could not export the population: {e}"),
        };
    }

    fn goto_module(&mut self, m: Module, si: usize, node: NodeId) {
        self.session.selected = Some((si, node));
        self.module = m;
    }

    /// The topmost child gate of the window's population that contains a display-space point.
    pub fn gate_under(&self, w: &GraphWindow, at: (f64, f64)) -> Option<NodeId> {
        let kids = self.session.tree(w.sample).children(w.node).ok()?;
        kids.iter().rev().copied().find(|&k| matches!(self.session.tree(w.sample).kind(k), Ok(NodeKind::Gate(g)) if super::graph::gate_on_axes(g, w) && !matches!(g.kind, GateKind::Indexed(_)) && g.contains(at.0, at.1) != g.invert))
    }

    // ---- the plot's menu ----------------------------------------------------------------------------

    /// The menu opened by a right-click on a plot.
    pub(super) fn plot_menu(&mut self, ui: &mut egui::Ui, id: u64) {
        let Some(w) = self.session.window(id).cloned() else { return };
        self.dlg.plot_menus_shown += 1;
        let target: Option<MenuTarget> = self.ws.graphs.get(&id).and_then(|g| g.menu);
        let si = w.sample;
        if let Some((at, Some(node))) = target {
            let (name, gate) = (self.session.tree(si).name(node).unwrap_or("gate").to_string(), self.session.gate_of(si, node));
            ui.label(RichText::new(&name).strong().color(theme::muted()));
            ui.separator();
            if ui.button("Open in new window").clicked() {
                ui.close_menu();
                if let Err(e) = self.open_tab(si, node) {
                    self.fail(e);
                }
            }
            if ui.button("Rename…").clicked() {
                ui.close_menu();
                self.start_rename(si, node);
            }
            let kind = gate.as_ref().map(|g| g.kind.clone());
            let convertible = matches!(kind, Some(GateKind::Rectangle | GateKind::Ellipse));
            if ui.add_enabled(convertible, egui::Button::new("Convert to polygon")).on_hover_text("Rectangles and ellipses only: lets you shape the gate corner by corner").clicked() {
                ui.close_menu();
                self.gate_to_polygon(si, node);
            }
            if ui.add_enabled(matches!(kind, Some(GateKind::Polygon)), egui::Button::new("Add node")).on_hover_text("Add a corner to a polygon, on the edge nearest the click").clicked() {
                ui.close_menu();
                self.gate_add_node(si, node, at);
            }
            if ui.button("Add Statistic…").clicked() {
                ui.close_menu();
                self.dlg.stat = Some((si, node, 3, w.x_chan.clone()));
            }
            if ui.button("Color…").clicked() {
                ui.close_menu();
                let c = self.ws.gate_colors.get(&(si, node)).copied().unwrap_or([0xC0, 0x39, 0x2B]);
                self.dlg.color = Some((si, node, c));
            }
            if ui.button("Gate history…").clicked() {
                ui.close_menu();
                self.dlg.history = Some((si, node));
            }
            let path = self.session.tree(si).path(node).unwrap_or_default();
            if self.session.label_offsets.contains_key(&path) && ui.button("Put the label back").clicked() {
                ui.close_menu();
                self.session.label_offsets.remove(&path);
            }
            ui.separator();
            if ui.button("Copy gate").clicked() {
                ui.close_menu();
                self.gate_copy(si, node);
            }
            if ui
                .add_enabled(gate.is_some(), egui::Button::new("Clone to same-named gates"))
                .on_hover_text("Give every other gate of this name, type and channels in this sample (e.g. the same gate under CD4+ and under CD8+) this gate's shape")
                .clicked()
            {
                ui.close_menu();
                self.gate_clone_same_named(si, node);
            }
            ui.menu_button("Apply gate → group", |ui| self.apply_group_menu(ui, si, node));
            ui.menu_button(format!("Ask about {name}"), |ui| self.ask_items(ui, si, node));
            if let Some(o) = self.session.gate_owner(si, node) {
                ui.separator();
                ui.label(RichText::new(format!("Owned by {}{}", o.group, if o.edited { " — edited here" } else { "" })).size(12.0).color(if o.edited { theme::warn() } else { theme::muted() }));
                if ui.add_enabled(o.edited, egui::Button::new("Update group from this gate")).on_hover_text("Make this version the group's and give it to every member").clicked() {
                    ui.close_menu();
                    self.status = match self.session.update_group_from(si, node) {
                        Ok(n) => format!("The group's gate is now this version ({n} other sample(s) updated)."),
                        Err(e) => e,
                    };
                }
                if ui.add_enabled(o.edited, egui::Button::new("Revert to group version")).clicked() {
                    ui.close_menu();
                    self.status = match self.session.revert_to_group(si, node) {
                        Ok(c) => format!("Back to the group's version ({c} events)."),
                        Err(e) => e,
                    };
                }
                if ui.button("Release from group").on_hover_text("Every sample keeps its own copy; the group stops owning it").clicked() {
                    ui.close_menu();
                    self.status = match self.session.release_gate(si, node) {
                        Ok(()) => "Released: each sample now owns its copy.".into(),
                        Err(e) => e,
                    };
                }
                if ui.button("Delete from group…").clicked() {
                    ui.close_menu();
                    self.dlg.group_delete = Some((si, node));
                }
            }
            let inverted = gate.as_ref().map_or(false, |g| g.invert);
            if ui.add_enabled(gate.is_some(), egui::Button::new(if inverted { "Clear exclusion gate" } else { "Set as exclusion gate" })).clicked() {
                ui.close_menu();
                self.gate_exclusion(si, node);
            }
            ui.separator();
            if ui.button(RichText::new("Delete").color(theme::GATE_RED)).clicked() {
                ui.close_menu();
                self.gate_delete(si, node);
            }
            return;
        }
        // not on a gate: the plot itself
        if ui.add_enabled(self.ws.gate_clip.is_some(), egui::Button::new("Paste gate here")).on_hover_text("Adds the copied gate under this population").clicked() {
            ui.close_menu();
            self.gate_paste(si, w.node);
        }
        if w.node != GateTree::ROOT && self.session.gate_of(si, w.node).is_some() {
            let pop = self.session.tree(si).name(w.node).unwrap_or("population").to_string();
            ui.menu_button(format!("Apply gate '{pop}' → group"), |ui| self.apply_group_menu(ui, si, w.node));
            if ui.button(format!("Copy gate '{pop}'")).clicked() {
                ui.close_menu();
                self.gate_copy(si, w.node);
            }
        }
        ui.separator();
        if ui.button("Export editor…").clicked() {
            ui.close_menu();
            self.open_plot_export(id);
        }
        if ui.button("Copy image").on_hover_text("Copies the plot with your export settings (Export editor, Use as my default)").clicked() {
            ui.close_menu();
            self.quick_copy_plot(id);
        }
        ui.separator();
        if ui.button("Fit view to population").clicked() {
            ui.close_menu();
            self.refit_window(id);
        }
        let hist = w.kind == crate::density::PlotKind::Histogram;
        ui.menu_button("Plot type", |ui| {
            for k in crate::density::PlotKind::ALL {
                if ui.selectable_label(w.kind == k, k.label()).clicked() {
                    ui.close_menu();
                    if let Some(win) = self.session.window_mut(id) {
                        win.kind = k;
                    }
                    self.refit_window(id);
                }
            }
        });
        ui.menu_button("Axes", |ui| {
            let mut act: Option<(bool, i32)> = None;
            if ui.add_enabled(!hist, egui::Button::new("Transpose axes")).clicked() {
                act = Some((true, 0));
            }
            for (label, x, d) in [("Next X", true, 1), ("Previous X", true, -1), ("Next Y", false, 1), ("Previous Y", false, -1)] {
                if ui.add_enabled(x || !hist, egui::Button::new(label)).clicked() {
                    act = Some((x, d));
                }
            }
            if let Some((x, d)) = act {
                ui.close_menu();
                self.axis_action(id, x, d);
            }
            ui.separator();
            if ui.button("Suggest scales from the data").on_hover_text("Logicle width from the negative tail (Parks 2006), log for all-positive data, linear for scatter and time; display only").clicked() {
                ui.close_menu();
                self.status = self.suggest_axes(id);
            }
        });
        ui.menu_button("Gate tools", |ui| self.gate_tools_menu(ui, id));
        let fmo_set = self.session.fmo(&w.x_chan).is_some() || (!hist && self.session.fmo(&w.y_chan).is_some());
        if ui.button(if fmo_set { "Clear FMO" } else { "Set FMO from this population" }).clicked() {
            ui.close_menu();
            self.toggle_fmo_public(id);
        }
        let open = self.ws.graphs.get(&id).map_or(false, |g| g.strip_open);
        if ui.button(if open { "Hide compare strip" } else { "Compare across samples" }).clicked() {
            ui.close_menu();
            self.set_strip_open(id, !open);
        }
    }

    // ---- the population tree's menu -----------------------------------------------------------------

    /// Set Dim. Reduction up to map the inside of a population: restricted to it, on the samples that have it.
    pub fn embed_inside(&mut self, si: usize, node: NodeId) {
        let Ok(path) = self.session.tree(si).path(node) else { return };
        if path.is_empty() {
            return;
        }
        let refs: Vec<&str> = path.iter().map(String::as_str).collect();
        let n = self.session.samples().len();
        self.disc.sel = (0..n).map(|i| self.session.tree(i).find(&refs).is_some()).collect();
        let have = self.disc.sel.iter().filter(|&&s| s).count();
        let smallest = (0..n).filter(|&i| self.disc.sel[i]).filter_map(|i| self.session.tree(i).find(&refs).map(|k| self.session.count(i, k))).min().unwrap_or(0);
        self.disc.restrict = path.clone();
        self.module = Module::DimReduction;
        self.status = format!("Dim. Reduction is set to map the inside of '{}' in the {have} sample(s) that have it (the smallest has {smallest} events there). Choose the markers and press Run embedding.", path.join(" ▸ "));
    }

    /// Learn what a map population looks like on the map's markers and open the two ways of carrying it over.
    pub fn carry_open(&mut self, si: usize, node: NodeId) {
        let features = if self.session.map_features.len() >= 2 { self.session.map_features.clone() } else { super::discover_view::default_features(self.session.sample(si)) };
        let cofactor = self.session.map_cofactor;
        match crate::carry::training(&mut self.session, si, node, &features, cofactor, 30_000) {
            Ok(training) => {
                let path = crate::carry::suggest_path(&training, 4);
                self.status = format!("Learned '{}' from {} pooled events inside and {} outside, in {} sample(s).", training.name(), training.n_in, training.n_out, training.samples);
                self.dlg.carry = Some(CarryDlg { sample: si, training, path, result: None });
            }
            Err(e) => self.status = format!("Cannot carry this population over: {e}"),
        }
    }

    /// Put every event of every sample inside or outside the population with a classifier.
    pub fn carry_with_classifier(&mut self) {
        let Some(dlg) = self.dlg.carry.clone() else { return };
        let msg = match crate::carry::carry_classifier(&mut self.session, &dlg.training, 42) {
            Ok(c) => {
                let total: usize = c.per_sample.iter().map(|p| p.1).sum();
                let weak = c.quality.recall < 0.8 || c.quality.precision < 0.8;
                format!("'{}' added to {} sample(s), {total} events in all. On pooled events held back from training the classifier {}{}.", c.name, c.per_sample.len(), c.quality.words(), if weak { " — that is weak: the population is not well defined by these markers, so treat the result with care" } else { "" })
            }
            Err(e) => format!("Could not carry the population over: {e}"),
        };
        self.status = msg.clone();
        if let Some(d) = self.dlg.carry.as_mut() {
            d.result = Some(msg);
        }
    }

    /// Draw the suggested gating path as ordinary nested gates on every sample.
    pub fn carry_with_gates(&mut self) {
        let Some(dlg) = self.dlg.carry.clone() else { return };
        let labels: std::collections::HashMap<String, String> = dlg.path.iter().map(|s| (s.channel.clone(), self.marker_word(&s.channel))).collect();
        let msg = match crate::carry::make_path_gates(&mut self.session, dlg.sample, &dlg.training, &dlg.path, &|c| labels.get(c).cloned().unwrap_or_else(|| c.to_string())) {
            Ok(last) => {
                let q = dlg.path.last().map(|s| s.quality.words()).unwrap_or_default();
                let n = self.session.count(dlg.sample, last);
                format!("Drew {} nested gate(s) on every sample, ending in '{} (gated)' ({n} events in this sample). On the pooled events the path {q}. They are ordinary gates: adjust them on the plot.", dlg.path.len(), dlg.training.name())
            }
            Err(e) => format!("Could not draw the gating path: {e}"),
        };
        self.status = msg.clone();
        if let Some(d) = self.dlg.carry.as_mut() {
            d.result = Some(msg);
        }
    }

    fn carry_window(&mut self, ctx: &egui::Context) {
        let Some(dlg) = self.dlg.carry.clone() else { return };
        let (mut open, mut classify, mut gates) = (true, false, false);
        let tr = &dlg.training;
        egui::Window::new(format!("Carry '{}' to all events", tr.name())).id(egui::Id::new("carry_pop")).open(&mut open).collapsible(false).resizable(true).default_width(560.0).show(ctx, |ui| {
            theme::caption(ui, format!("A population gated on the map holds only the pooled events. It was learned here from {} pooled events inside it and {} outside, in {} sample(s), on: {}.", tr.n_in, tr.n_out, tr.samples, tr.features.iter().map(|f| self.marker_word(f)).collect::<Vec<_>>().join(", ")));
            ui.add_space(6.0);
            theme::section(ui, "1 · Classifier");
            theme::caption(ui, "A random forest on those markers puts every event of every sample inside or outside. Closest to the map, but a black box: the result is a list of events, not a gate you can redraw. It is tested on a fifth of the pooled events held back from training.");
            if ui.button(format!("Add '{} (all events)' to every sample", tr.name())).clicked() {
                classify = true;
            }
            ui.add_space(8.0);
            theme::section(ui, "2 · Gating path");
            theme::caption(ui, "A few one-marker cuts in sequence that best reproduce the population. Coarser than the classifier, but ordinary gates: readable, adjustable on the plot, and something a methods section can state.");
            if dlg.path.is_empty() {
                ui.label(RichText::new("No single-marker cut reproduces this population any better than taking everything. Use the classifier, or check with “What is this population?” whether it is a distinct population at all.").color(theme::warn()));
            } else {
                egui::Grid::new("carry_path").striped(true).spacing([14.0, 3.0]).show(ui, |ui| {
                    for h in ["Step", "Cut", "At (raw units)", "Finds", "Purity"] {
                        ui.label(RichText::new(h).size(11.0).color(theme::muted()));
                    }
                    ui.end_row();
                    for (k, s) in dlg.path.iter().enumerate() {
                        ui.label(format!("{}", k + 1));
                        ui.label(RichText::new(format!("{}{}", self.marker_word(&s.channel), if s.above { "+" } else { "-" })).strong());
                        ui.label(RichText::new(format!("{} {:.0}", if s.above { "≥" } else { "<" }, s.threshold)).monospace());
                        ui.label(RichText::new(format!("{:.0} %", 100.0 * s.quality.recall)).monospace());
                        ui.label(RichText::new(format!("{:.0} %", 100.0 * s.quality.precision)).monospace());
                        ui.end_row();
                    }
                });
                theme::caption(ui, "Finds = share of the population still inside after this step. Purity = share of the selected events that are the population. Both on the pooled events.");
                if ui.button("Draw these gates on every sample").clicked() {
                    gates = true;
                }
            }
            if let Some(r) = &dlg.result {
                ui.add_space(8.0);
                ui.separator();
                ui.label(RichText::new(r).color(if r.contains("weak") || r.starts_with("Could not") { theme::warn() } else { theme::good() }));
            }
        });
        if classify {
            self.run_busy("Classifying every event…", |app| app.carry_with_classifier());
        }
        if gates {
            self.carry_with_gates();
        }
        if !open {
            self.dlg.carry = None;
        }
    }

    /// A marker as it is written in a population name: its marker name if it has one, else the short channel name.
    pub(super) fn marker_word(&self, channel: &str) -> String {
        self.session.marker(channel).unwrap_or_else(|| crate::session::short_name(channel))
    }

    /// Compare a population with the rest of its parent on the fluorescence markers and open the result.
    pub fn describe_population(&mut self, si: usize, node: NodeId) {
        let channels = super::discover_view::default_features(self.session.sample(si));
        match crate::describe::describe(&mut self.session, si, node, &channels, 150.0) {
            Ok(d) => {
                let name = crate::describe::suggest_name(&d, &|c| self.marker_word(c));
                let clear = d.markers.iter().filter(|m| !m.call().is_empty()).count();
                self.status = format!("'{}': {clear} marker(s) clearly set it apart from the rest of its parent{}.", self.session.tree(si).name(node).unwrap_or("population"), if name.is_empty() { String::new() } else { format!(" ({name})") });
                self.dlg.describe = Some((si, node, d, name));
            }
            Err(e) => self.status = format!("Cannot describe this population: {e}"),
        }
    }

    fn describe_window(&mut self, ctx: &egui::Context) {
        let Some((si, node, d, suggested)) = self.dlg.describe.clone() else { return };
        let Ok(name) = self.session.tree(si).name(node).map(|n| n.to_string()) else {
            self.dlg.describe = None;
            return;
        };
        let parent = self.session.tree(si).parent(node).ok().flatten().and_then(|p| self.session.tree(si).name(p).ok().map(|n| n.to_string())).unwrap_or_default();
        let (mut open, mut rename) = (true, false);
        egui::Window::new(format!("What is '{name}'?")).id(egui::Id::new("describe_pop")).open(&mut open).collapsible(false).resizable(true).default_width(520.0).show(ctx, |ui| {
            theme::caption(ui, format!("{} events compared with the other {} events of '{parent}', in {}. \"Higher in\" is the chance that an event of this population is higher on the marker than one outside it: 50 % means no difference.", d.n_in, d.n_out, self.session.samples()[si].name));
            ui.add_space(4.0);
            egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                egui::Grid::new("describe_grid").striped(true).spacing([14.0, 3.0]).show(ui, |ui| {
                    for h in ["Marker", "", "Median inside", "Median outside", "Higher in"] {
                        ui.label(RichText::new(h).size(11.0).color(theme::muted()));
                    }
                    ui.end_row();
                    for m in &d.markers {
                        let call = m.call();
                        ui.label(self.session.channel_label(&m.channel));
                        ui.label(RichText::new(call).strong().color(if call == "+" { theme::good() } else { theme::warn() }));
                        ui.label(RichText::new(format!("{:.0}", m.inside)).monospace());
                        ui.label(RichText::new(format!("{:.0}", m.outside)).monospace());
                        let (r, _) = ui.allocate_exact_size(egui::vec2(120.0, 12.0), egui::Sense::hover());
                        ui.painter().rect_filled(r, 2.0, theme::panel_2());
                        let mid = r.center().x;
                        let x = r.left() + m.auc as f32 * r.width();
                        ui.painter().rect_filled(egui::Rect::from_min_max(egui::pos2(mid.min(x), r.top()), egui::pos2(mid.max(x), r.bottom())), 2.0, if call.is_empty() { theme::muted() } else if call == "+" { theme::good() } else { theme::warn() });
                        ui.painter().text(egui::pos2(r.right() + 6.0, r.center().y), egui::Align2::LEFT_CENTER, format!("{:.0} %", 100.0 * m.auc), egui::FontId::proportional(11.0), theme::text());
                        ui.end_row();
                    }
                });
            });
            ui.add_space(6.0);
            if suggested.is_empty() {
                ui.label(RichText::new("No marker clearly sets this population apart from the rest of its parent. It may be a region of a continuous cloud and not a distinct population.").color(theme::warn()));
            } else {
                ui.horizontal(|ui| {
                    ui.label("Suggested name:");
                    ui.label(RichText::new(&suggested).strong());
                    if ui.add_enabled(suggested != name, egui::Button::new("Rename to this")).clicked() {
                        rename = true;
                    }
                });
                theme::caption(ui, "A + or − is given only where at least 85 % of comparisons agree. It describes this sample; check it in the others before relying on it.");
            }
        });
        if rename {
            self.status = match self.session.rename(si, node, &suggested) {
                Ok(()) => format!("Renamed '{name}' to '{suggested}'."),
                Err(e) => e,
            };
        }
        if !open {
            self.dlg.describe = None;
        }
    }

    /// Extra entries of a population's tree menu, after its open / rename entries.
    pub(super) fn tree_menu_items(&mut self, ui: &mut egui::Ui, si: usize, node: NodeId) {
        ui.separator();
        if ui.button("Compute statistics…").clicked() {
            ui.close_menu();
            let n = self.session.samples().len();
            self.stats.selected = (0..n).map(|i| i == si).collect();
            self.goto_module(Module::Statistics, si, node);
        }
        if ui.add_enabled(node != GateTree::ROOT, egui::Button::new("What is this population?")).on_hover_text("The markers that set it apart from the rest of its parent, and a name suggested from them").clicked() {
            ui.close_menu();
            self.describe_population(si, node);
        }
        let on_map = self.session.tree(si).path(node).map_or(false, |p| p.iter().position(|x| x == crate::embed::MAP_POPULATION).map_or(false, |i| i + 1 < p.len()));
        if ui.add_enabled(on_map, egui::Button::new("Carry to all events…")).on_hover_text("A population gated on the map holds only the pooled events. This reaches every event of every sample: with a classifier, or with a short gating path you can read and redraw.").clicked() {
            ui.close_menu();
            self.carry_open(si, node);
        }
        if ui.add_enabled(node != GateTree::ROOT, egui::Button::new("Embed again inside this population…")).on_hover_text("Open Dim. Reduction restricted to this population, to look for structure inside it. Gates on the current map are kept as fixed sets of events when the new map replaces it.").clicked() {
            ui.close_menu();
            self.embed_inside(si, node);
        }
        self.sheet_item(ui, super::sheet::Work::Sorter, node != GateTree::ROOT, si, node);
        self.sheet_item(ui, super::sheet::Work::NameCells, true, si, node);
        self.sheet_item(ui, super::sheet::Work::Trajectory, true, si, node);
        if ui.button("Cell cycle analysis…").clicked() {
            ui.close_menu();
            self.goto_module(Module::CellCycle, si, node);
        }
        ui.separator();
        let is_gate = self.session.gate_of(si, node).map_or(false, |g| !matches!(g.kind, GateKind::Indexed(_)));
        if node != GateTree::ROOT {
            if ui.add_enabled(is_gate, egui::Button::new("Copy gate")).clicked() {
                ui.close_menu();
                self.gate_copy(si, node);
            }
        }
        let paste = format!("Paste gate{}", if node == GateTree::ROOT { " (under All Events)" } else { " here" });
        if ui.add_enabled(self.ws.gate_clip.is_some(), egui::Button::new(paste)).clicked() {
            ui.close_menu();
            self.gate_paste(si, node);
        }
        if node == GateTree::ROOT {
            let has_gates = self.session.tree(si).children(GateTree::ROOT).map_or(false, |c| !c.is_empty());
            ui.add_enabled_ui(has_gates, |ui| {
                ui.menu_button("Apply the whole gating tree → group", |ui| {
                    let mut pick = None;
                    if ui.button(ALL_SAMPLES).clicked() {
                        pick = Some(ALL_SAMPLES.to_string());
                    }
                    for g in self.session.groups_of(si) {
                        if ui.button(&g).clicked() {
                            pick = Some(g);
                        }
                    }
                    if let Some(g) = pick {
                        ui.close_menu();
                        self.tree_apply_group(si, &g);
                    }
                });
            });
        }
        if node != GateTree::ROOT {
            let inverted = self.session.gate_of(si, node).map_or(false, |g| g.invert);
            if ui.add_enabled(self.session.gate_of(si, node).is_some(), egui::Button::new(if inverted { "Clear exclusion gate" } else { "Set as exclusion gate" })).clicked() {
                ui.close_menu();
                self.gate_exclusion(si, node);
            }
        }
        ui.separator();
        if ui.button("Sub sample…").clicked() {
            ui.close_menu();
            let have = self.session.count(si, node);
            // the smallest sample's size by default, so the same N can be drawn everywhere (as the old app did)
            let smallest = self.session.population_size_range(si, node, ALL_SAMPLES).map_or(have, |r| r.0);
            self.dlg.subsample = Some((si, node, smallest.min(have).max(1)));
        }
        if node == GateTree::ROOT && ui.button("FCS keywords…").clicked() {
            ui.close_menu();
            self.dlg.keywords = Some(si);
        }
        if ui.button("Export FCS…").on_hover_text("Save this population's events as a new FCS file").clicked() {
            ui.close_menu();
            self.export_population_fcs(si, node);
        }
    }

    // ---- dialogs ------------------------------------------------------------------------------------

    /// Open one of the right-click dialogs by name (command line, screenshots).
    pub fn set_dialog(&mut self, name: &str, si: usize, node: NodeId, channel: &str) {
        match name {
            "stat" => self.dlg.stat = Some((si, node, 3, channel.to_string())),
            "history" => self.dlg.history = Some((si, node)),
            "keywords" => self.dlg.keywords = Some(si),
            "color" => self.dlg.color = Some((si, node, [0xC0, 0x39, 0x2B])),
            "subsample" => self.dlg.subsample = Some((si, node, 1000)),
            _ => {}
        }
    }

    /// The panel spectral check of a sample: its channels' dyes (by name or marker) and its spillover matrix.
    pub fn panel_report(&self, si: usize) -> String {
        let s = self.session.sample(si);
        let chans: Vec<(String, Option<String>)> = s.base_channels().iter().map(|c| (c.clone(), self.session.marker(c))).collect();
        let m = s.comp.clone().or_else(|| s.embedded_spillover().and_then(Result::ok));
        format!("Sample {si} ({}).\n{}", s.name, crate::panel_check::report(&chans, m.as_ref(), crate::dye_library::loaded().as_deref()))
    }

    /// The QC verdict of a sample against the median event count of everything loaded.
    pub fn qc_verdict(&mut self, si: usize) -> crate::fcs_diag::Verdict {
        // a pass over every event of every channel: kept until the set of samples changes
        let key = (self.session.samples().len(), self.session.sample(si).name.clone(), self.session.sample(si).n_events);
        if let Some((k, v)) = self.ws.qc_cache.get(&si) {
            if *k == key {
                return v.clone();
            }
        }
        let v = crate::fcs_diag::verdict(self.session.sample(si), crate::fcs_diag::median_events(self.session.samples()));
        self.ws.qc_cache.insert(si, (key, v.clone()));
        v
    }

    fn diag_window(&mut self, ctx: &egui::Context) {
        let Some((si, mut tab, mut filter)) = self.dlg.diag.clone() else { return };
        if si >= self.session.samples().len() {
            self.dlg.diag = None;
            return;
        }
        let v = self.qc_verdict(si);
        let s = self.session.sample(si);
        let mut open = true;
        egui::Window::new(format!("FCS diagnostics · {}", s.name)).open(&mut open).resizable(true).default_size([560.0, 460.0]).show(ctx, |ui| {
            let c = v.status.colour();
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
                ui.painter().circle_filled(r.center(), 5.5, Color32::from_rgb(c[0], c[1], c[2]));
                ui.label(RichText::new(v.line()).strong());
            });
            ui.horizontal(|ui| {
                for (i, t) in ["Summary", "Parameters", "Keywords"].iter().enumerate() {
                    ui.selectable_value(&mut tab, i as u8, *t);
                }
            });
            ui.separator();
            egui::ScrollArea::vertical().auto_shrink([false, false]).max_height(360.0).show(ui, |ui| match tab {
                0 => {
                    // the event rate over the run: a bar per time slice, the unusually slow or fast ones in red
                    if let Some(fr) = crate::fcs_diag::flow_rate(s, crate::fcs_diag::RATE_SLICES) {
                        ui.label(RichText::new(format!("Events over time ({:.0} % of the run outside half to twice the median rate)", 100.0 * fr.unstable)).size(11.5).color(theme::muted()));
                        let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width().min(480.0), 46.0), egui::Sense::hover());
                        let max = fr.counts.iter().copied().max().unwrap_or(1).max(1) as f32;
                        let w = r.width() / fr.counts.len() as f32;
                        for (i, (&c, &bad)) in fr.counts.iter().zip(&fr.flagged).enumerate() {
                            let h = r.height() * c as f32 / max;
                            let bar = egui::Rect::from_min_max(egui::pos2(r.left() + i as f32 * w + 0.5, r.bottom() - h), egui::pos2(r.left() + (i + 1) as f32 * w - 0.5, r.bottom()));
                            ui.painter().rect_filled(bar, 0.0, if bad { Color32::from_rgb(0xF4, 0x43, 0x36) } else { Color32::from_rgb(0x4C, 0x8B, 0xC9) });
                        }
                        ui.add_space(6.0);
                    }
                    egui::Grid::new("diag_sum").striped(true).num_columns(2).show(ui, |ui| {
                        for (k, val) in crate::fcs_diag::summary(s) {
                            ui.label(RichText::new(k).color(theme::muted()));
                            ui.label(val);
                            ui.end_row();
                        }
                    });
                }
                1 => {
                    egui::Grid::new("diag_par").striped(true).num_columns(6).show(ui, |ui| {
                        for h in ["#", "Name ($PnN)", "Marker ($PnS)", "Range ($PnR)", "Bits ($PnB)", "Amp ($PnE)"] {
                            ui.label(RichText::new(h).strong());
                        }
                        ui.end_row();
                        for p in crate::fcs_diag::parameters(s) {
                            for cell in p {
                                ui.label(cell);
                            }
                            ui.end_row();
                        }
                    });
                }
                _ => {
                    ui.add(egui::TextEdit::singleline(&mut filter).hint_text("Filter keywords").desired_width(240.0));
                    let q = filter.to_ascii_lowercase();
                    egui::Grid::new("diag_kw").striped(true).num_columns(2).show(ui, |ui| {
                        for (k, val) in crate::fcs_diag::keywords(s).into_iter().filter(|(k, val)| q.is_empty() || k.to_ascii_lowercase().contains(&q) || val.to_ascii_lowercase().contains(&q)) {
                            ui.label(RichText::new(k).monospace().size(11.5));
                            ui.add(egui::Label::new(RichText::new(val).size(11.5)).truncate());
                            ui.end_row();
                        }
                    });
                }
            });
        });
        self.dlg.diag = if open { Some((si, tab, filter)) } else { None };
    }

    pub(crate) fn context_dialogs(&mut self, ctx: &egui::Context) {
        self.diag_window(ctx);
        if let Some(text) = self.dlg.panel.clone() {
            let mut open = true;
            egui::Window::new("Panel spectral check").open(&mut open).resizable(true).default_width(520.0).show(ctx, |ui| {
                egui::ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
                    ui.add(egui::Label::new(RichText::new(&text).size(12.5)).wrap());
                });
                if ui.button("Copy").clicked() {
                    ui.ctx().copy_text(text.clone());
                }
            });
            if !open {
                self.dlg.panel = None;
            }
        }
        self.group_dialogs(ctx);
        // colour
        if let Some((si, node, mut c)) = self.dlg.color {
            let mut open = true;
            let mut done: Option<&str> = None;
            egui::Window::new("Gate colour").open(&mut open).collapsible(false).resizable(false).show(ctx, |ui| {
                let mut col = Color32::from_rgb(c[0], c[1], c[2]);
                egui::color_picker::color_picker_color32(ui, &mut col, egui::color_picker::Alpha::Opaque);
                c = [col.r(), col.g(), col.b()];
                ui.horizontal(|ui| {
                    if ui.button("Apply").clicked() {
                        done = Some("apply");
                    }
                    if ui.button("Default colour").clicked() {
                        done = Some("reset");
                    }
                    if ui.button("Cancel").clicked() {
                        done = Some("cancel");
                    }
                });
            });
            match done {
                Some("apply") => {
                    self.gate_set_color(si, node, Some(c));
                    self.dlg.color = None;
                }
                Some("reset") => {
                    self.gate_set_color(si, node, None);
                    self.dlg.color = None;
                }
                Some(_) => self.dlg.color = None,
                None => self.dlg.color = if open { Some((si, node, c)) } else { None },
            }
        }
        // statistic on the plot
        if let Some((si, node, mut mi, mut ch)) = self.dlg.stat.clone() {
            let mut open = true;
            let mut add = false;
            let channels = self.session.sample(si).channels.clone();
            let name = self.session.tree(si).name(node).unwrap_or("gate").to_string();
            egui::Window::new(format!("Statistics on '{name}'")).open(&mut open).collapsible(false).resizable(false).show(ctx, |ui| {
                theme::caption(ui, "Shown under the gate's name on every plot of it, in every sample; saved with the workspace.");
                if self.dlg.stat_pct == 0.0 {
                    self.dlg.stat_pct = 95.0;
                }
                let is_pct = matches!(STAT_CHOICES[mi], Metric::Percentile(_));
                super::theme::combo("gs_metric").width(200.0).selected_text(if is_pct { "Percentile".to_string() } else { STAT_CHOICES[mi].label() }).show_ui(ui, |ui| {
                    for (i, m) in STAT_CHOICES.iter().enumerate() {
                        ui.selectable_value(&mut mi, i, if matches!(m, Metric::Percentile(_)) { "Percentile".to_string() } else { m.label() });
                    }
                });
                if matches!(STAT_CHOICES[mi], Metric::Percentile(_)) {
                    ui.horizontal(|ui| {
                        ui.label("Percentile");
                        ui.add(egui::DragValue::new(&mut self.dlg.stat_pct).range(0.0..=100.0).speed(0.5).suffix(" %"));
                    });
                }
                ui.add_enabled_ui(STAT_CHOICES[mi].needs_channel(), |ui| {
                    super::theme::combo("gs_chan").width(200.0).selected_text(ch.clone()).show_ui(ui, |ui| {
                        let q = super::theme::param_search(ui, "gs_chan", channels.len(), true);
                        for c in channels.iter().filter(|c| super::theme::param_matches(&q, &[c.as_str()])) {
                            ui.selectable_value(&mut ch, c.clone(), c);
                        }
                    });
                });
                if ui.button("Add").clicked() {
                    add = true;
                }
                ui.separator();
                let list = self.session.tree(si).path(node).ok().and_then(|p| self.session.gate_stats.get(&p).cloned()).unwrap_or_default();
                if list.is_empty() {
                    theme::caption(ui, "No statistics yet.");
                }
                let mut remove = None;
                for (i, s) in list.iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.label(s.label());
                        if ui.small_button("✕").clicked() {
                            remove = Some(i);
                        }
                    });
                }
                if let Some(i) = remove {
                    self.gate_remove_stat(si, node, i);
                }
            });
            if add {
                let m = match STAT_CHOICES[mi] {
                    Metric::Percentile(_) => Metric::Percentile(self.dlg.stat_pct),
                    m => m,
                };
                self.gate_add_stat(si, node, m, &ch);
            }
            self.dlg.stat = if open { Some((si, node, mi, ch)) } else { None };
        }
        // sub sample
        if let Some((si, node, mut n)) = self.dlg.subsample {
            let mut open = true;
            let (mut go, mut go_all) = (false, false);
            let have = self.session.count(si, node);
            let range = self.session.population_size_range(si, node, ALL_SAMPLES);
            egui::Window::new("Sub sample").open(&mut open).collapsible(false).resizable(false).show(ctx, |ui| {
                theme::caption(ui, &format!("A random subset of this population's {have} events, as a new population. Seeded: the same number gives the same events."));
                if let Some((lo, hi)) = range {
                    theme::caption(ui, &format!("Across the samples this population has {lo} (smallest) to {hi} (largest) events."));
                }
                ui.horizontal(|ui| {
                    ui.add(egui::DragValue::new(&mut n).range(1..=have.max(1)).speed(50.0).suffix(" events"));
                    if let Some((lo, _)) = range {
                        if ui.small_button("smallest").clicked() {
                            n = lo.min(have).max(1);
                        }
                    }
                });
                ui.horizontal(|ui| {
                    if ui.button("Create in this sample").clicked() {
                        go = true;
                    }
                    if ui.button("Create in every sample").on_hover_text("The same number of events in each sample, for comparisons at equal N. A sample with fewer events is named and left out.").clicked() {
                        go_all = true;
                    }
                });
            });
            if go {
                self.status = match self.session.subsample(si, node, n, 1, &format!("{n} events")) {
                    Ok(_) => format!("Created a subsample of {n} events."),
                    Err(e) => e,
                };
                open = false;
            }
            if go_all {
                self.status = match self.session.subsample_group(si, node, ALL_SAMPLES, n, 1, &format!("{n} events")) {
                    Ok((k, notes)) if notes.is_empty() => format!("Created a subsample of {n} events in {k} sample(s)."),
                    Ok((k, notes)) => format!("Created a subsample of {n} events in {k} sample(s); not in: {}", notes.join(" | ")),
                    Err(e) => e,
                };
                open = false;
            }
            self.dlg.subsample = if open { Some((si, node, n)) } else { None };
        }
        // FCS keywords
        if let Some(si) = self.dlg.keywords {
            let mut open = true;
            let mut kws: Vec<(String, String)> = self.session.sample(si).keywords.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
            kws.sort();
            egui::Window::new(format!("FCS keywords — {}", self.session.sample(si).name)).open(&mut open).default_size([520.0, 420.0]).show(ctx, |ui| {
                super::theme::panel_scroll(ui, |ui| {
                    egui::Grid::new("kw_grid").striped(true).num_columns(2).show(ui, |ui| {
                        for (k, v) in &kws {
                            ui.label(RichText::new(k).monospace().color(theme::muted()));
                            ui.label(v);
                            ui.end_row();
                        }
                    });
                });
            });
            if !open {
                self.dlg.keywords = None;
            }
        }
        // gate history
        if let Some((si, node)) = self.dlg.history {
            let mut open = true;
            let mut undo = false;
            let name = self.session.tree(si).name(node).unwrap_or("gate").to_string();
            let gate = self.session.gate_of(si, node);
            let (count, pct) = (self.session.count(si, node), {
                let parent = self.session.tree(si).parent(node).ok().flatten();
                let denom = parent.map(|p| self.session.count(si, p)).unwrap_or(self.session.sample(si).n_events);
                if denom > 0 { 100.0 * self.session.count(si, node) as f64 / denom as f64 } else { f64::NAN }
            });
            let can_undo = self.session.can_undo(si);
            egui::Window::new(format!("Gate history — {name}")).open(&mut open).collapsible(false).resizable(false).show(ctx, |ui| {
                match &gate {
                    Some(g) => {
                        egui::Grid::new("gh_grid").num_columns(2).show(ui, |ui| {
                            let mut row = |a: &str, b: String| {
                                ui.label(RichText::new(a).color(theme::muted()));
                                ui.label(b);
                                ui.end_row();
                            };
                            row("Type", format!("{}{}", gate_type_name(g), if g.invert { " (exclusion)" } else { "" }));
                            row("X", format!("{}  [{}]", g.x_chan, g.x_scale.to_text()));
                            if let Some(y) = &g.y_chan {
                                row("Y", format!("{y}  [{}]", g.y_scale.to_text()));
                            }
                            row("X values", g.xs.iter().map(|v| format!("{v:.1}")).collect::<Vec<_>>().join(", "));
                            if !g.ys.is_empty() {
                                row("Y values", g.ys.iter().map(|v| format!("{v:.1}")).collect::<Vec<_>>().join(", "));
                            }
                            row("Events", format!("{count}  ({pct:.2}% of parent)"));
                        });
                    }
                    None => {
                        ui.label("This population is not defined by a single gate.");
                    }
                }
                ui.separator();
                theme::caption(ui, "Every change to the gates of this sample (drawing, moving, resizing, converting, deleting) is one undo step.");
                if ui.add_enabled(can_undo, egui::Button::new("Undo the last change to this sample")).clicked() {
                    undo = true;
                }
            });
            if undo {
                self.do_undo(si);
            }
            if !open {
                self.dlg.history = None;
            }
        }
    }
}

/// The group manager window's state.
#[derive(Default)]
pub struct GroupMgr {
    pub open: bool,
    /// The group being viewed or edited (`None` while making a new one).
    pub sel: Option<String>,
    pub creating: bool,
    pub name: String,
    pub members: Vec<bool>,
    pub color: [u8; 3],
    pub synced: bool,
    pub keyword: String,
    pub msg: String,
    pub del_mode: usize,
    /// A table waiting for the choice of its columns: (the file, its columns but the file names, chosen or not).
    pub table: Option<(std::path::PathBuf, Vec<(String, bool)>)>,
}

impl GroupMgr {
    pub(super) fn load(&mut self, s: &crate::session::Session, name: &str) {
        self.sel = Some(name.to_string());
        self.creating = false;
        self.name = name.to_string();
        let idx = s.member_indices(name);
        self.members = (0..s.samples().len()).map(|i| idx.contains(&i)).collect();
        match s.group(name) {
            Some(g) => {
                self.color = g.color;
                self.synced = g.synced;
            }
            None => {
                self.color = [0x80, 0x80, 0x80];
                self.synced = s.all_synced;
            }
        }
    }
}

impl App {
    // ---- group actions ----------------------------------------------------------------------------

    /// Close every right-click dialog and the group manager (screenshots).
    pub fn close_dialogs(&mut self) {
        self.dlg = Dialogs::default();
    }

    /// Open the group manager showing one group.
    pub fn open_group_manager(&mut self, group: &str) {
        self.dlg.mgr.open = true;
        let name = if group == ALL_SAMPLES || self.session.group(group).is_some() { group } else { ALL_SAMPLES };
        let sess = &self.session;
        self.dlg.mgr.load(sess, name);
    }

    pub fn gate_apply_group(&mut self, si: usize, node: NodeId, group: &str) {
        let name = self.session.tree(si).name(node).unwrap_or("population").to_string();
        let below = self.session.tree(si).children(node).map_or(0, |c| c.len());
        self.status = if self.ws.apply_children && below > 0 {
            match self.session.apply_subtree_to_group(si, node, group) {
                Ok((n, notes)) => format!("'{name}' and the gates below it now belong to {group} ({n} gates).{}", if notes.is_empty() { String::new() } else { format!(" Not copied: {}", notes.join(" | ")) }),
                Err(e) => e,
            }
        } else {
            match self.session.apply_to_group(si, node, group) {
                Ok(n) => format!("'{name}' now belongs to {group}: applied to {n} other sample(s). Editing it in one sample marks that sample's copy as edited."),
                Err(e) => e,
            }
        };
    }

    /// Give this sample's whole gating tree to a group (Workstation ▸ Populations menu).
    pub fn tree_apply_group(&mut self, si: usize, group: &str) {
        self.status = match self.session.apply_tree_to_group(si, group) {
            Ok((n, notes)) => format!("The gating tree of {} now belongs to {group} ({n} gates).{}", self.session.samples()[si].name, if notes.is_empty() { String::new() } else { format!(" Not copied: {}", notes.join(" | ")) }),
            Err(e) => e,
        };
    }

    /// The next sample (`dir` = +1 / -1) that is in the current group, if there is one.
    pub fn step_sample(&self, sample: usize, dir: i32) -> Option<usize> {
        let members = self.ws.cur_group.as_deref().map(|g| self.session.member_indices(g));
        let n = self.session.samples().len() as i64;
        let mut i = sample as i64 + dir as i64;
        while i >= 0 && i < n {
            if members.as_ref().map_or(true, |m| m.contains(&(i as usize))) {
                return Some(i as usize);
            }
            i += dir as i64;
        }
        None
    }

    /// The "Apply gate → group" submenu: All Samples and every group the sample is in.
    pub(super) fn apply_group_menu(&mut self, ui: &mut egui::Ui, si: usize, node: NodeId) {
        let mut pick: Option<String> = None;
        ui.checkbox(&mut self.ws.apply_children, "with every gate below it");
        ui.separator();
        if ui.button(ALL_SAMPLES).clicked() {
            pick = Some(ALL_SAMPLES.to_string());
        }
        for g in self.session.groups_of(si) {
            if ui.button(&g).clicked() {
                pick = Some(g);
            }
        }
        if let Some(g) = pick {
            ui.close_menu();
            self.gate_apply_group(si, node, &g);
        }
    }

    /// Where a newly drawn gate goes: this sample only, All Samples, or a group.
    /// Where a gate drawn next goes; true when a choice was made.
    pub(super) fn draw_target_items(&mut self, ui: &mut egui::Ui) -> bool {
        let cur = self.session.draw_target.clone();
        let mut picked = false;
        if ui.selectable_label(cur == DrawTarget::ThisSample, "This sample only").clicked() {
            self.session.draw_target = DrawTarget::ThisSample;
            picked = true;
        }
        let all = DrawTarget::Group(ALL_SAMPLES.to_string());
        if ui.selectable_label(cur == all, ALL_SAMPLES).on_hover_text("A gate drawn in one sample appears in every sample").clicked() {
            self.session.draw_target = all;
            picked = true;
        }
        for g in self.session.groups.clone() {
            let t = DrawTarget::Group(g.name.clone());
            if ui.selectable_label(cur == t, &g.name).clicked() {
                self.session.draw_target = t;
                picked = true;
            }
        }
        picked
    }

    pub(crate) fn group_dialogs(&mut self, ctx: &egui::Context) {
        // delete a group-owned gate
        if let Some((si, node)) = self.dlg.group_delete {
            let mut open = true;
            let mut choice: Option<GroupDelete> = None;
            let owner = self.session.gate_owner(si, node);
            let name = self.session.tree(si).name(node).unwrap_or("gate").to_string();
            egui::Window::new("Delete group gate?").open(&mut open).collapsible(false).resizable(false).show(ctx, |ui| {
                let g = owner.as_ref().map_or("a group".to_string(), |o| o.group.clone());
                ui.label(format!("'{name}' is shared by the samples of '{g}'."));
                theme::caption(ui, "Choose what happens to the copies:");
                if ui.button("Delete from every sample").on_hover_text("Removes all copies, except in samples where it was edited").clicked() {
                    choice = Some(GroupDelete::Entirely);
                }
                if ui.button("Keep only in the first sample").on_hover_text("Removes it from the other samples and leaves one copy").clicked() {
                    choice = Some(GroupDelete::KeepInFirstSample);
                }
                if ui.button("Give a copy to each sample").on_hover_text("The group stops owning it; every sample keeps its own gate").clicked() {
                    choice = Some(GroupDelete::ToSamples);
                }
            });
            match choice {
                Some(mode) => {
                    self.status = match self.session.delete_from_group(si, node, mode) {
                        Ok(n) => match mode {
                            GroupDelete::ToSamples => format!("'{name}' is no longer shared; every sample keeps its own copy."),
                            _ => format!("Removed {n} copy(ies) of '{name}'. Ctrl+Z undoes it in the current sample."),
                        },
                        Err(e) => e,
                    };
                    self.dlg.group_delete = None;
                }
                None if !open => self.dlg.group_delete = None,
                None => {}
            }
        }
        self.group_manager(ctx);
        self.take_out_window(ctx);
        self.markers_window(ctx);
        self.describe_window(ctx);
        self.carry_window(ctx);
    }

    /// A table with one column besides the file names makes its groups at once; one with more asks which columns.
    pub(super) fn groups_from_table(&mut self, p: &std::path::Path) {
        let header = std::fs::read_to_string(p).ok().and_then(|t| super::assistant_analysis::parse_table(&t).ok()).and_then(|t| t.into_iter().next()).unwrap_or_default();
        let files = super::assistant_analysis::file_column(&header);
        let columns: Vec<(String, bool)> = header.into_iter().enumerate().filter(|(i, h)| *i != files && !h.trim().is_empty()).map(|(_, h)| (h.trim().to_string(), true)).collect();
        if columns.len() > 1 {
            self.dlg.mgr.table = Some((p.to_path_buf(), columns));
        } else {
            self.groups_from_columns(p, None);
        }
    }

    pub(super) fn groups_from_columns(&mut self, p: &std::path::Path, columns: Option<Vec<String>>) {
        use sf_core::json::Json;
        let mut input = Json::obj().with("path", Json::Str(p.display().to_string()));
        if let Some(c) = columns {
            input = input.with("columns", Json::Arr(c.into_iter().map(Json::Str).collect()));
        }
        let out = self.run_as_user("create_sample_group", &input);
        if out.is_error {
            self.fail(out.text);
        } else {
            self.status = out.text.lines().next().unwrap_or_default().to_string();
        }
    }

    fn group_manager(&mut self, ctx: &egui::Context) {
        if !self.dlg.mgr.open {
            return;
        }
        let mut open = true;
        let n = self.session.samples().len();
        if self.dlg.mgr.members.len() != n {
            self.dlg.mgr.members.resize(n, false);
        }
        let mut keywords: Vec<String> = self.session.samples().iter().flat_map(|s| s.keywords.keys().cloned()).filter(|k| !k.starts_with("$P") && !k.starts_with("$BEGIN") && !k.starts_with("$END")).collect();
        keywords.sort();
        keywords.dedup();
        let names: Vec<String> = self.session.samples().iter().map(|s| s.name.clone()).collect();
        let mut mgr = std::mem::take(&mut self.dlg.mgr);
        let (mut pick, mut chosen, mut drop_table): (Option<std::path::PathBuf>, Option<(std::path::PathBuf, Vec<String>)>, bool) = (None, None, false);
        egui::Window::new("Groups").open(&mut open).default_size([700.0, 480.0]).show(ctx, |ui| {
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| {
                    ui.set_width(210.0);
                    ui.label(RichText::new("Groups").strong());
                    let mut load: Option<String> = None;
                    let all_label = format!("{ALL_SAMPLES}  ({n})");
                    if ui.selectable_label(mgr.sel.as_deref() == Some(ALL_SAMPLES) && !mgr.creating, all_label).clicked() {
                        load = Some(ALL_SAMPLES.to_string());
                    }
                    for g in &self.session.groups {
                        ui.horizontal(|ui| {
                            let (r, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                            ui.painter().rect_filled(r, 2.0, Color32::from_rgb(g.color[0], g.color[1], g.color[2]));
                            let cur = self.ws.cur_group.as_deref() == Some(g.name.as_str());
                            let text = format!("{}  ({}){}", g.name, g.members.len(), if cur { "  ◀ current" } else { "" });
                            if ui.selectable_label(mgr.sel.as_deref() == Some(g.name.as_str()) && !mgr.creating, text).clicked() {
                                load = Some(g.name.clone());
                            }
                        });
                    }
                    if let Some(g) = load {
                        mgr.load(&self.session, &g);
                    }
                    ui.separator();
                    if ui.button("+ New group…").clicked() {
                        mgr.creating = true;
                        mgr.sel = None;
                        mgr.name = format!("Group {}", self.session.groups.len() + 1);
                        mgr.members = vec![false; n];
                        mgr.color = [0x1F, 0x6F, 0xEB];
                        mgr.synced = self.session.all_synced;
                    }
                    if ui.button("Export group…").clicked() {
                        self.gx.group = mgr.sel.clone().filter(|g| g != "" && !mgr.creating).unwrap_or_else(|| ALL_SAMPLES.to_string());
                        self.gx.open = true;
                    }
                    if ui.button("Groups from a table…").on_hover_text("A CSV with one row per file, the file name first. Each value of each further column becomes a group.").clicked() {
                        if let Some(p) = rfd::FileDialog::new().add_filter("Table", &["csv", "tsv", "txt"]).pick_file() {
                            pick = Some(p);
                        }
                    }
                    if let Some((p, cols)) = &mut mgr.table {
                        theme::caption(ui, "Make a group of each value of:");
                        for (c, on) in cols.iter_mut() {
                            ui.checkbox(on, c.as_str());
                        }
                        ui.horizontal(|ui| {
                            if ui.add_enabled(cols.iter().any(|c| c.1), egui::Button::new("Make the groups")).clicked() {
                                chosen = Some((p.clone(), cols.iter().filter(|c| c.1).map(|c| c.0.clone()).collect()));
                            }
                            drop_table = ui.button("Cancel").clicked();
                        });
                    }
                    if chosen.is_some() || drop_table {
                        mgr.table = None;
                    }
                    ui.add_space(6.0);
                    ui.label(RichText::new("From a keyword").size(12.0).color(theme::muted()));
                    super::theme::combo("grp_kw").width(190.0).selected_text(if mgr.keyword.is_empty() { "Choose keyword…".to_string() } else { mgr.keyword.clone() }).show_ui(ui, |ui| {
                        for k in &keywords {
                            ui.selectable_value(&mut mgr.keyword, k.clone(), k);
                        }
                    });
                    if ui.add_enabled(!mgr.keyword.is_empty(), egui::Button::new("One group per value")).on_hover_text("Makes a group for each distinct value of the keyword").clicked() {
                        mgr.msg = match self.session.groups_from_keyword(&mgr.keyword) {
                            Ok(made) => format!("Made {} group(s): {}", made.len(), made.join(", ")),
                            Err(e) => e,
                        };
                    }
                });
                ui.separator();
                ui.vertical(|ui| {
                    let is_all = mgr.sel.as_deref() == Some(ALL_SAMPLES) && !mgr.creating;
                    if mgr.sel.is_none() && !mgr.creating {
                        theme::caption(ui, "Choose a group, or make a new one.");
                    } else if is_all {
                        theme::caption(ui, "All Samples holds every loaded sample. It cannot be edited or deleted.");
                        if ui.checkbox(&mut mgr.synced, "Synchronized").on_hover_text("Gates owned by All Samples move together in every sample").changed() {
                            self.session.all_synced = mgr.synced;
                        }
                    } else {
                        ui.horizontal(|ui| {
                            ui.label("Name");
                            ui.text_edit_singleline(&mut mgr.name);
                            ui.color_edit_button_srgb(&mut mgr.color).on_hover_text("Tint of the gates this group owns");
                        });
                        ui.checkbox(&mut mgr.synced, "Synchronized").on_hover_text("When a gate this group owns is moved in one sample, every other sample's copy moves too");
                    }
                    if mgr.sel.is_some() || mgr.creating {
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Samples").strong());
                            if !is_all {
                                if ui.small_button("All").clicked() {
                                    mgr.members.iter_mut().for_each(|m| *m = true);
                                }
                                if ui.small_button("None").clicked() {
                                    mgr.members.iter_mut().for_each(|m| *m = false);
                                }
                                if let Some(c) = Some(self.ws.tree_sample).filter(|c| *c < n) {
                                    if ui.small_button("This sample").clicked() {
                                        mgr.members[c] = true;
                                    }
                                }
                            }
                        });
                        egui::ScrollArea::vertical().id_salt("grp_members").max_height(230.0).show(ui, |ui| {
                            for (i, nm) in names.iter().enumerate() {
                                ui.add_enabled(!is_all, egui::Checkbox::new(&mut mgr.members[i], nm));
                            }
                        });
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            if mgr.creating {
                                if ui.button(RichText::new("Create group").strong()).clicked() {
                                    let idx: Vec<usize> = (0..n).filter(|&i| mgr.members[i]).collect();
                                    match self.session.create_group(&mgr.name, &idx) {
                                        Ok(()) => {
                                            let nm = mgr.name.trim().to_string();
                                            let (c, sy) = (mgr.color, mgr.synced);
                                            let _ = self.session.modify_group(&nm, &nm, &idx, c, sy);
                                            mgr.load(&self.session, &nm);
                                            mgr.msg = format!("Created '{nm}' with {} sample(s).", idx.len());
                                        }
                                        Err(e) => mgr.msg = e,
                                    }
                                }
                            } else if !is_all {
                                let old = mgr.sel.clone().unwrap_or_default();
                                if ui.button(RichText::new("Apply changes").strong()).clicked() {
                                    let idx: Vec<usize> = (0..n).filter(|&i| mgr.members[i]).collect();
                                    match self.session.modify_group(&old, &mgr.name, &idx, mgr.color, mgr.synced) {
                                        Ok(()) => {
                                            let nm = mgr.name.trim().to_string();
                                            if self.ws.cur_group.as_deref() == Some(old.as_str()) {
                                                self.ws.cur_group = Some(nm.clone());
                                            }
                                            mgr.load(&self.session, &nm);
                                            mgr.msg = format!("Saved '{nm}'.");
                                        }
                                        Err(e) => mgr.msg = e,
                                    }
                                }
                                let cur = self.ws.cur_group.as_deref() == Some(old.as_str());
                                if ui.button(if cur { "Stop using as current group" } else { "Use as current group" }).on_hover_text("Arrow keys and the sample arrows step through this group's samples; layouts and group export start from it").clicked() {
                                    self.ws.cur_group = if cur { None } else { Some(old.clone()) };
                                }
                                let owns = self.session.applied.iter().filter(|a| a.group == old).count();
                                super::theme::combo("grp_del_mode").width(190.0).selected_text(["Delete its gates from the samples", "Keep its gates in the first sample", "Give its gates to the samples"][mgr.del_mode.min(2)]).show_ui(ui, |ui| {
                                    for (i, t) in ["Delete its gates from the samples", "Keep its gates in the first sample", "Give its gates to the samples"].iter().enumerate() {
                                        ui.selectable_value(&mut mgr.del_mode, i, *t);
                                    }
                                });
                                if ui.button(RichText::new(format!("Delete group ({owns} gate(s))")).color(theme::GATE_RED)).clicked() {
                                    let mode = [GroupDelete::Entirely, GroupDelete::KeepInFirstSample, GroupDelete::ToSamples][mgr.del_mode.min(2)];
                                    mgr.msg = match self.session.delete_group(&old, mode) {
                                        Ok(k) => format!("Deleted '{old}' ({k} gate copies removed)."),
                                        Err(e) => e,
                                    };
                                    if self.ws.cur_group.as_deref() == Some(old.as_str()) {
                                        self.ws.cur_group = None;
                                    }
                                    mgr.sel = None;
                                }
                            }
                        });
                    }
                    if !mgr.msg.is_empty() {
                        ui.add_space(4.0);
                        theme::caption(ui, mgr.msg.clone());
                    }
                });
            });
        });
        mgr.open = open;
        self.dlg.mgr = mgr;
        if let Some(p) = pick {
            self.groups_from_table(&p);
        }
        if let Some((p, columns)) = chosen {
            self.groups_from_columns(&p, Some(columns));
        }
    }
}
