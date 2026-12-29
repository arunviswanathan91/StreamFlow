//! Gate review: the Workstation's right-dock tab that asks whether a gate drawn on one sample holds on the others.
//! Every number comes from the functions behind the agents' tools: `review_gate` (share of parent, its interval,
//! the edge, the robust z across samples), `adapt_gate` (the plain copy against the gate carried by landmark
//! registration), `check_robustness` (the multiverse verdict between two sample groups) and `gate_from_cluster`.

use super::assistant_adapt::AdaptReport;
use super::assistant_multiverse::Robustness;
use super::assistant_tools::GateReview;
use super::{theme, App};
use crate::density::{PlotKind, PlotStyle};
use crate::layout::{collect, BatchRequest, View};
use crate::plot_figure::{plot_figure, PlotGate, PlotSpec};
use eframe::egui::{self, Align, Layout, RichText, TextureHandle, TextureOptions};
use sf_core::json::Json;
use sf_gating::{Gate, NodeKind};
use std::collections::BTreeMap;

type R<T> = Result<T, String>;

/// What the Gate review tab holds between frames.
#[derive(Default)]
pub struct Review {
    /// The gate reviewed: the sample it was drawn on and its population path.
    pub target: Option<(usize, Vec<String>)>,
    pub review: Option<GateReview>,
    /// `adapt_gate` for the other samples (None once the plain copies are kept).
    pub adapt: Option<AdaptReport>,
    /// Accept tick per row of `adapt.rows`.
    pub accept: Vec<bool>,
    /// The sample whose detail is shown.
    pub picked: Option<usize>,
    /// `review_gate` for the picked sample (its own interval and edge).
    pub detail: Option<(usize, R<GateReview>)>,
    /// The picture shows the adapted gate (else the plain copy).
    pub show_adapted: bool,
    pic: Option<((usize, bool, u64), R<TextureHandle>)>,
    /// Bumped whenever the review is recomputed, so cached pictures are redrawn.
    generation: u64,
    pub error: Option<String>,
    /// The result of the last action (Accept, Add as gate, template).
    pub note: Option<String>,
    pub groups: (Option<String>, Option<String>),
    pub robust: Option<R<(String, Robustness)>>,
    pub cluster: usize,
}

impl Review {
    /// The rows whose adapted gate `adapt_gate` with apply would put in place by default (confidence at least 0.5).
    fn default_ticks(rep: &AdaptReport) -> Vec<bool> {
        rep.rows.iter().map(|r| !r.skipped && r.conf.is_some_and(|c| c >= 0.5)).collect()
    }
}

impl App {
    /// The Workstation right dock's header: Inspector and Gate review tabs, and the fold button. True when folded.
    pub(super) fn right_tabs(&mut self, ui: &mut egui::Ui) -> bool {
        let mut fold = false;
        egui::Frame::none().inner_margin(egui::Margin { left: 6.0, right: 4.0, top: 3.0, bottom: 3.0 }).show(ui, |ui| {
            ui.horizontal(|ui| {
                for (review, label) in [(false, "Inspector"), (true, "Gate review")] {
                    let on = self.ws.review_tab == review;
                    if ui.add(egui::SelectableLabel::new(on, RichText::new(label).size(12.5).strong())).clicked() && !on {
                        self.ws.review_tab = review;
                    }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    fold = super::icons::button(ui, super::icons::Icon::ChevronRight, 22.0, false, "Fold this panel (Ctrl+Alt+B)").clicked();
                });
            });
        });
        theme::rule(ui);
        fold
    }

    /// The gate the review would look at now: the active graph's population, when it is a drawn gate.
    fn review_candidate(&self) -> Option<(usize, Vec<String>)> {
        let w = self.session.window(self.active_graph()?)?;
        let tree = self.session.tree(w.sample);
        match tree.kind(w.node).ok()? {
            NodeKind::Gate(_) => Some((w.sample, tree.path(w.node).ok()?)),
            _ => None,
        }
    }

    /// Review the gate of `path` drawn on sample `si`: `review_gate` there and `adapt_gate` to every other sample.
    pub(crate) fn run_gate_review(&mut self, si: usize, path: Vec<String>) {
        let r = &mut self.ws.review;
        r.generation += 1;
        r.error = None;
        r.note = None;
        r.detail = None;
        r.pic = None;
        r.robust = None;
        r.target = Some((si, path.clone()));
        match self.review_report(si, &path) {
            Ok(v) => self.ws.review.review = Some(v),
            Err(e) => {
                self.ws.review.review = None;
                self.ws.review.adapt = None;
                self.ws.review.error = Some(e);
                return;
            }
        }
        let adapt = if self.session.samples().len() > 1 { self.adapt_report(si, &path, None, None) } else { Err("there is no other sample to carry the gate to".into()) };
        let r = &mut self.ws.review;
        match adapt {
            Ok(a) => {
                r.accept = Review::default_ticks(&a);
                r.picked = a.rows.iter().find(|x| x.conf.is_some()).map(|x| x.sample).or(Some(si));
                r.adapt = Some(a);
            }
            Err(e) => {
                r.adapt = None;
                r.accept.clear();
                r.picked = Some(si);
                r.note = Some(e);
            }
        }
    }

    /// Put the ticked adapted gates in place (one undo step per sample, as `adapt_gate` with apply), then review again.
    pub(crate) fn accept_adapted(&mut self) -> R<usize> {
        let Some(rep) = self.ws.review.adapt.clone() else { return Err("nothing to accept".into()) };
        let mut done = 0;
        let mut errs = Vec::new();
        for (row, &tick) in rep.rows.iter().zip(&self.ws.review.accept.clone()) {
            if !tick || row.skipped || row.moved.is_none() {
                continue;
            }
            match self.adapt_apply_row(&rep, row) {
                Ok(()) => done += 1,
                Err(e) => errs.push(format!("sample {}: {e}", row.sample)),
            }
        }
        let (si, path) = (rep.src, rep.path.clone());
        self.run_gate_review(si, path);
        let msg = format!("Put the adapted gate on {done} sample(s), one undo step each.{}", if errs.is_empty() { String::new() } else { format!(" Not applied: {}.", errs.join("; ")) });
        self.status = msg.clone();
        self.ws.review.note = Some(msg);
        Ok(done)
    }

    /// The Gate review tab.
    pub(super) fn gate_review(&mut self, ui: &mut egui::Ui) {
        egui::Frame::none().inner_margin(egui::Margin::same(10.0)).show(ui, |ui| {
            let cand = self.review_candidate();
            let names: Vec<String> = theme::distinct_names(&self.session.samples().iter().map(|s| s.name.clone()).collect::<Vec<_>>());
            let short = |i: usize| names.get(i).cloned().unwrap_or_else(|| format!("sample {i}"));
            // what is reviewed, and the button to review the active graph's gate
            match (&cand, &self.ws.review.target) {
                (Some(c), t) if t.as_ref() != Some(c) => {
                    ui.label(RichText::new(format!("{} · drawn on {}", c.1.join(" ▸ "), short(c.0))).color(theme::muted()));
                    if ui.button(RichText::new("Review this gate").strong()).on_hover_text("Looks at the gate on this sample and works out where it belongs on every other. Nothing changes until you accept.").clicked() {
                        self.run_gate_review(c.0, c.1.clone());
                    }
                    ui.add_space(6.0);
                }
                (None, None) => {
                    theme::caption(ui, "Click a graph whose population is a drawn gate, then review it here: its share with the counting error, how much its edge matters, and whether it holds on the other samples.");
                }
                _ => {}
            }
            if let Some(e) = self.ws.review.error.clone() {
                ui.colored_label(theme::warn(), e);
            }
            let Some((src, path)) = self.ws.review.target.clone() else { return self.review_extras(ui, None) };
            let Some(rev) = self.ws.review.review.clone() else { return self.review_extras(ui, Some(&path)) };
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(format!("{} · drawn on {}", path.join(" ▸ "), short(src))).strong());
            });
            ui.with_layout(Layout::right_to_left(Align::Min), |ui| theme::caption(ui, "review_gate"));
            ui.add_space(4.0);
            // the sample table: % of parent, robust z, adapted %
            let adapt = self.ws.review.adapt.clone();
            let mut samples: Vec<usize> = rev.freqs.iter().map(|f| f.0).collect();
            if let Some(a) = &adapt {
                samples.extend(a.rows.iter().map(|r| r.sample));
            }
            samples.sort_unstable();
            samples.dedup();
            let mut pick = None;
            egui::Grid::new("review_table").num_columns(5).striped(true).spacing([10.0, 3.0]).show(ui, |ui| {
                for h in ["Sample", "%", "z", "Adapted", ""] {
                    ui.label(RichText::new(h).color(theme::muted()).size(11.5));
                }
                ui.end_row();
                for &s in &samples {
                    let f = rev.freqs.iter().find(|f| f.0 == s);
                    let row = adapt.as_ref().and_then(|a| a.rows.iter().position(|r| r.sample == s));
                    let on = self.ws.review.picked == Some(s);
                    if ui.add(egui::SelectableLabel::new(on, short(s))).on_hover_text(&self.session.samples()[s].name).clicked() {
                        pick = Some(s);
                    }
                    match f {
                        Some(f) => ui.label(format!("{:.2}", f.1)),
                        None => ui.label(RichText::new("—").color(theme::muted())).on_hover_text("This sample has no copy of the gate yet."),
                    };
                    match (f, rev.spread) {
                        (Some(f), Some(_)) => {
                            let t = RichText::new(format!("{:+.1}", f.2));
                            ui.label(if f.2.abs() > 3.0 { t.color(theme::warn()).strong() } else { t }).on_hover_text("Robust z of this sample's % against every sample's (median and MAD); beyond ±3 the gate may not fit it.")
                        }
                        _ => ui.label(RichText::new("—").color(theme::muted())).on_hover_text("A robust z needs the population in at least 3 samples."),
                    };
                    match row.map(|i| (i, &adapt.as_ref().unwrap().rows[i])) {
                        None if s == src => {
                            ui.label(RichText::new("—").color(theme::muted())).on_hover_text("The gate was drawn on this sample.");
                            ui.label("");
                        }
                        None => {
                            ui.label("");
                            ui.label("");
                        }
                        Some((_, r)) if r.skipped => {
                            ui.label(RichText::new("skipped").color(theme::muted())).on_hover_text(r.line.trim());
                            ui.label("");
                        }
                        Some((_, r)) if r.conf.is_none() => {
                            ui.label(RichText::new("same").color(theme::muted())).on_hover_text(if r.is_adapted { "The adapted gate selects the same events as the plain copy: nothing to move." } else { "No axis could be matched, so the gate stays as drawn." });
                            ui.label("");
                        }
                        Some((i, r)) => {
                            let c = r.conf.unwrap_or(0.0);
                            if c < 0.8 {
                                theme::pill(ui, theme::Pill::Warn, "Review").on_hover_text(format!("Adapted {:.2}%, confidence {c:.2}: look at this sample before trusting the gate.", r.adapted));
                            } else {
                                ui.label(format!("{:.2}", r.adapted)).on_hover_text(format!("Confidence {c:.2}"));
                            }
                            let mut t = self.ws.review.accept.get(i).copied().unwrap_or(false);
                            if ui.checkbox(&mut t, "").on_hover_text("Accept the adapted gate for this sample").changed() {
                                if let Some(a) = self.ws.review.accept.get_mut(i) {
                                    *a = t;
                                }
                            }
                        }
                    }
                    ui.end_row();
                }
            });
            if let Some(s) = pick {
                self.ws.review.picked = Some(s);
            }
            if let Some(a) = &adapt {
                let n = a.rows.iter().zip(&self.ws.review.accept).filter(|&(ref r, &t)| t && !r.skipped && r.moved.is_some()).count();
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    if ui.add_enabled(n > 0, egui::Button::new(RichText::new(format!("Accept {n} sample{}", if n == 1 { "" } else { "s" })).strong()).fill(theme::accent_dim())).on_hover_text("Put the adapted gate on the ticked samples: one undo step each.").clicked() {
                        let _ = self.accept_adapted();
                    }
                    if ui.button("Keep the plain copies").on_hover_text("Leave every sample's gate as it is.").clicked() {
                        self.ws.review.adapt = None;
                        self.ws.review.accept.clear();
                        self.ws.review.note = Some("Kept the plain copies: nothing changed.".into());
                    }
                });
            }
            if let Some(n) = &self.ws.review.note {
                theme::caption(ui, n.clone());
            }
            ui.add_space(8.0);
            theme::rule(ui);
            ui.add_space(6.0);
            self.review_detail(ui, src, &path, &short);
            self.review_extras(ui, Some(&path));
        });
    }

    /// The picked sample: its share with the exact interval, the edge, the adapted gate, and the picture.
    fn review_detail(&mut self, ui: &mut egui::Ui, src: usize, path: &[String], short: &dyn Fn(usize) -> String) {
        let Some(t) = self.ws.review.picked else { return };
        if self.ws.review.detail.as_ref().map(|d| d.0) != Some(t) {
            let has = self.session.tree(t).find(&path.iter().map(String::as_str).collect::<Vec<_>>()).is_some();
            let d = if has { self.review_report(t, path) } else { Err("no copy of the gate on this sample yet".into()) };
            self.ws.review.detail = Some((t, d));
        }
        let row = self.ws.review.adapt.as_ref().and_then(|a| a.rows.iter().find(|r| r.sample == t).cloned());
        let (_, d) = self.ws.review.detail.clone().unwrap();
        match &d {
            Ok(r) => {
                ui.label(RichText::new(format!("{}: {:.2}% (95% CI {:.2}-{:.2})", short(t), r.pct, r.ci.0, r.ci.1)).strong()).on_hover_text("Exact binomial interval (Clopper-Pearson): the counting error alone.");
                egui::Grid::new("review_detail").num_columns(2).spacing([10.0, 3.0]).show(ui, |ui| {
                    let at = |m: f64| r.moved.iter().find(|x| (x.0 - m).abs() < 1e-9).map(|x| x.1);
                    if let (Some(i), Some(o)) = (at(-0.01), at(0.01)) {
                        ui.label(RichText::new("1% edge move").color(theme::muted()));
                        ui.label(format!("{i:.2}% in · {o:.2}% out")).on_hover_text(format!("% of parent with the edge moved 1% of the axis span inward and outward. {}", r.verdict));
                        ui.end_row();
                    }
                    if let Some(row) = row.as_ref().filter(|x| !x.skipped) {
                        ui.label(RichText::new("Adapted").color(theme::muted()));
                        let c = row.conf.map_or(String::new(), |c| format!(" · confidence {c:.2}"));
                        ui.add(egui::Label::new(format!("{:.2}% · {}{c}", row.adapted, row.axes)).wrap());
                        ui.end_row();
                    }
                });
            }
            Err(e) => {
                ui.label(RichText::new(short(t)).strong());
                theme::caption(ui, e.clone());
            }
        }
        // the picture: the plain copy or the adapted gate on this sample's parent population
        let Some(rep) = self.ws.review.adapt.clone() else { return };
        let moved = row.as_ref().and_then(|r| r.moved.clone());
        let plain_pct = row.as_ref().map(|r| r.plain).or(if t == src { Some(rep.src_pct) } else { None });
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if let Some(p) = plain_pct {
                if ui.add(egui::SelectableLabel::new(!self.ws.review.show_adapted, format!("Plain copy {p:.2}%"))).clicked() {
                    self.ws.review.show_adapted = false;
                }
            }
            if let (Some(r), Some(_)) = (&row, &moved) {
                if ui.add(egui::SelectableLabel::new(self.ws.review.show_adapted, format!("Adapted {:.2}%", r.adapted))).clicked() {
                    self.ws.review.show_adapted = true;
                }
            }
        });
        let adapted = self.ws.review.show_adapted && moved.is_some();
        let key = (t, adapted, self.ws.review.generation);
        if self.ws.review.pic.as_ref().map(|p| p.0) != Some(key) {
            let gate = if adapted { moved.clone().unwrap() } else { rep.gate.clone() };
            let label = if adapted { "adapted" } else { "plain copy" };
            let tex = self.gate_picture(t, path, &gate, label).map(|r| super::picture::texture(ui.ctx(), format!("review-{t}-{adapted}"), egui::ColorImage::from_rgba_unmultiplied([r.width as usize, r.height as usize], &r.rgba), TextureOptions::LINEAR));
            self.ws.review.pic = Some((key, tex));
        }
        match &self.ws.review.pic.as_ref().unwrap().1 {
            Ok(tex) => {
                let w = ui.available_width().min(420.0);
                let s = tex.size_vec2();
                let from = super::picture::start(ui);
                let r = ui.add(egui::Image::new(tex).fit_to_exact_size(egui::vec2(w, w * s.y / s.x.max(1.0))));
                super::picture::shown(ui, "gate review", "Gate review", r.rect, from);
            }
            Err(e) => theme::caption(ui, e.clone()),
        }
    }

    /// One sample's parent population with `gate` drawn on it: the same figure as `view_plot`.
    fn gate_picture(&mut self, t: usize, path: &[String], gate: &Gate, label: &str) -> R<crate::raster::Raster> {
        let parent = path[..path.len() - 1].to_vec();
        let hist = gate.y_chan.is_none();
        let y = gate.y_chan.clone().unwrap_or_else(|| gate.x_chan.clone());
        let req = BatchRequest {
            population: parent.clone(),
            x_chan: gate.x_chan.clone(),
            y_chan: y,
            x_scale: gate.x_scale.clone(),
            y_scale: if hist { gate.x_scale.clone() } else { gate.y_scale.clone() },
            kind: if hist { PlotKind::Histogram } else { PlotKind::Pseudocolor },
            style: PlotStyle::default(),
            samples: vec![t],
            view: View::FitAll,
            show_gates: false,
            show_fmo: true,
        };
        let (common, cells) = collect(&mut self.session, &req)?;
        let cell = &cells[0];
        let pts = cell.points.as_ref().ok_or_else(|| cell.note.clone().unwrap_or_else(|| "nothing to plot".into()))?;
        let fig = plot_figure(&PlotSpec {
            width: 360.0,
            height: 330.0,
            captions: vec![cell.sample.trim_end_matches(".fcs").to_string(), if parent.is_empty() { "All Events".into() } else { parent.join(" > ") }],
            points: pts,
            layers: vec![],
            legend: false,
            style: common.style.clone(),
            range: common.range,
            kind: common.kind,
            x_chan: common.x_title.clone(),
            y_chan: common.y_title.clone(),
            x_scale: common.x_scale.clone(),
            y_scale: common.y_scale.clone(),
            gates: vec![PlotGate { gate: gate.clone(), label: Some(label.to_string()), label_offset: (0.0, 0.0) }],
            fmo: common.fmo.clone(),
            footer: Some(format!("{} events", super::assistant_tools::fmt_count(cell.events))),
            text_scale: 1.0,
        });
        crate::raster::rasterize(&fig, 110.0, false)
    }

    /// Robustness between two sample groups, a gate from a cluster, and a gating template.
    fn review_extras(&mut self, ui: &mut egui::Ui, path: Option<&[String]>) {
        ui.add_space(8.0);
        // robustness: check_robustness on the reviewed population's % of parent
        if let Some(path) = path {
            let groups: Vec<String> = self.session.groups.iter().map(|g| g.name.clone()).filter(|g| self.session.member_indices(g).len() >= 2).collect();
            theme::section(ui, "Robustness");
            if groups.len() < 2 {
                theme::caption(ui, "Needs two sample groups of at least 2 samples each (Samples ▸ groups).");
            } else {
                let (a, b) = &mut self.ws.review.groups;
                if a.as_ref().is_none_or(|x| !groups.contains(x)) {
                    *a = Some(groups[0].clone());
                }
                if b.as_ref().is_none_or(|x| !groups.contains(x) || Some(x) == a.as_ref()) {
                    *b = groups.iter().find(|g| Some(*g) != a.as_ref()).cloned();
                }
                ui.horizontal_wrapped(|ui| {
                    for (k, slot) in [("rb_b", &mut self.ws.review.groups.1), ("rb_a", &mut self.ws.review.groups.0)] {
                        theme::combo(k).width(90.0).selected_text(slot.clone().unwrap_or_default()).show_ui(ui, |ui| {
                            for g in &groups {
                                ui.selectable_value(slot, Some(g.clone()), g);
                            }
                        });
                        if k == "rb_b" {
                            ui.label("vs");
                        }
                    }
                    if ui.button("Check").on_hover_text("check_robustness: does the group difference in this population's % of parent survive small changes to the gates and the test?").clicked() {
                        let (ga, gb) = self.ws.review.groups.clone();
                        if let (Some(ga), Some(gb)) = (ga, gb) {
                            let r = self.review_robustness(path, &ga, &gb);
                            self.ws.review.robust = Some(r);
                        }
                    }
                });
                match &self.ws.review.robust {
                    Some(Ok((text, r))) => {
                        let (kind, word) = match r.verdict {
                            "ROBUST" => (theme::Pill::Ok, "Robust"),
                            "MOSTLY ROBUST" => (theme::Pill::Neutral, "Mostly robust"),
                            _ => (theme::Pill::Warn, "Fragile"),
                        };
                        theme::pill(ui, kind, &format!("{word} · {} of {}", r.agree, r.total)).on_hover_text(text.clone());
                    }
                    Some(Err(e)) => theme::caption(ui, e.clone()),
                    None => {}
                }
            }
            ui.add_space(6.0);
        }
        // a gate proposed from a cluster of the map
        if let (Some(clus), false) = (self.disc.clus.clone().filter(|c| c.n_clusters > 0), self.disc.is_busy()) {
            theme::section(ui, "Gate from a cluster");
            let k = self.ws.review.cluster.min(clus.n_clusters.saturating_sub(1));
            let names: Vec<String> = (0..clus.n_clusters).map(|i| self.disc.names.get(i).cloned().unwrap_or_else(|| format!("Cluster {}", i + 1))).collect();
            let name = |i: usize| names[i].clone();
            ui.horizontal_wrapped(|ui| {
                let mut pick = k;
                theme::combo("rv_cluster").width(130.0).selected_text(name(k)).show_ui(ui, |ui| {
                    for i in 0..clus.n_clusters {
                        ui.selectable_value(&mut pick, i, name(i));
                    }
                });
                self.ws.review.cluster = pick;
                if ui.button("Add as gate").on_hover_text("The cluster as 2-D gates on marker pairs, added under the map's population in every sample of the map (one undo step per sample).").clicked() {
                    let mut o = BTreeMap::new();
                    o.insert("cluster".to_string(), Json::Num((pick + 1) as f64));
                    o.insert("apply".to_string(), Json::Bool(true));
                    let r = self.gp_run(&Json::Obj(o));
                    let msg = match r {
                        Ok(t) => t.lines().last().unwrap_or("").to_string(),
                        Err(e) => e,
                    };
                    self.status = msg.clone();
                    self.ws.review.note = Some(msg);
                }
            });
            ui.add_space(6.0);
        }
        if let Some(path) = path {
            theme::section(ui, "Make the gate follow the data");
            let si = self.ws.tree_sample;
            for w in [super::sheet::Work::Refine, super::sheet::Work::MoveEdges, super::sheet::Work::Candidates, super::sheet::Work::Sorter] {
                self.sheet_button(ui, w, si, path);
            }
            ui.add_space(6.0);
        }
        theme::section(ui, "Gating template");
        let has = !self.session.samples().is_empty();
        if ui.add_enabled(has, egui::Button::new("Apply a gating template…")).on_hover_text("Apply a saved .sfg template to every sample (with the compensation it was gated on).").clicked() {
            if let Some(p) = rfd::FileDialog::new().add_filter("StreamFLOW gating template", &["sfg"]).pick_file() {
                let all: Vec<usize> = (0..self.session.samples().len()).collect();
                let msg = self.apply_gating_template(&p, &all, true).unwrap_or_else(|e| e);
                self.status = msg.clone();
                self.ws.review.note = Some(msg);
            }
        }
    }

    /// `check_robustness` for the reviewed population's % of parent, group `b` against group `a`.
    pub(crate) fn review_robustness(&mut self, path: &[String], a: &str, b: &str) -> R<(String, Robustness)> {
        let list = |app: &Self, g: &str| Json::Arr(app.session.member_indices(g).into_iter().map(|i| Json::Num(i as f64)).collect());
        let mut groups = BTreeMap::new();
        groups.insert(a.to_string(), list(self, a));
        groups.insert(b.to_string(), list(self, b));
        let mut o = BTreeMap::new();
        o.insert("population".to_string(), Json::Arr(path.iter().map(|p| Json::Str(p.clone())).collect()));
        o.insert("metric".to_string(), Json::Str("pct_parent".into()));
        o.insert("groups".to_string(), Json::Obj(groups));
        self.robustness(&Json::Obj(o))
    }
}
