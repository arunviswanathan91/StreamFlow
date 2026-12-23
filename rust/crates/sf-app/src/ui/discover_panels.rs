//! Dim. Reduction and Clustering panels (plan fuse step 6): the map's Quality tab (run_dim_reduction's quality
//! figures, the unreliable-region shade, add_to_map), the Stability tab (the PAC curve run_clustering chose k from,
//! check_cluster_stability per cluster) and the Cluster table dock (sizes, medians, Jaccard, describe_clusters' MEM
//! labels). Every number is read from what the tool computed; nothing is computed here a second time.

use super::assistant_discover::fmt_n;
use super::discover_view::{ColorBy, PALETTE};
use super::{theme, App, Module};
use crate::embed::{self, ClusterResult, Method};
use crate::session::short_name;
use eframe::egui::{self, Align, Align2, FontId, Layout, Pos2, RichText, Sense, Stroke};
use sf_core::json::Json;

/// check_cluster_stability's result and the clustering it was judged on.
#[derive(Debug, Clone)]
pub struct StabilityReport {
    pub key: u64,
    pub stab: embed::Stability,
}

/// Identifies one clustering result (its request, size and cluster sizes), so a report made on an earlier
/// clustering is never shown beside a newer one.
pub(crate) fn clus_key(c: &ClusterResult) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (c.n_clusters, &c.counts, c.labels.len(), format!("{:?}", c.request), c.separation.to_bits()).hash(&mut h);
    h.finish()
}

/// Hennig's reading of a cluster's mean Jaccard (check_cluster_stability prints the same words).
pub(crate) fn stability_verdict(j: f64) -> &'static str {
    if j.is_nan() {
        "not judged"
    } else if j >= 0.75 {
        "stable"
    } else if j > 0.5 {
        "pattern, not a clear cluster"
    } else {
        "dissolves"
    }
}

impl App {
    pub(super) fn cluster_name(&self, k: usize) -> String {
        self.disc.names.get(k).cloned().unwrap_or_else(|| format!("Cluster {}", k + 1))
    }

    /// The second tab of the right dock is showing (Quality on Dim. Reduction, Stability on Clustering).
    pub(super) fn disc_second_tab(&self) -> bool {
        if self.module == Module::Clustering {
            self.disc.stability_tab
        } else {
            self.disc.quality_tab
        }
    }

    /// The right dock's tab row: Clusters and the screen's second tab. Returns true when the fold button was clicked.
    pub(super) fn disc_right_tabs(&mut self, ui: &mut egui::Ui) -> bool {
        let second = if self.module == Module::Clustering { "Stability" } else { "Quality" };
        let mut fold = false;
        let mut pick = None;
        egui::Frame::none().inner_margin(egui::Margin { left: 6.0, right: 4.0, top: 3.0, bottom: 3.0 }).show(ui, |ui| {
            ui.horizontal(|ui| {
                let cur = self.disc_second_tab();
                for (on_second, label) in [(false, "Clusters"), (true, second)] {
                    let on = cur == on_second;
                    if ui.add(egui::SelectableLabel::new(on, RichText::new(label).size(12.5).strong())).clicked() && !on {
                        pick = Some(on_second);
                    }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    fold = super::icons::button(ui, super::icons::Icon::ChevronRight, 22.0, false, "Fold this panel (Ctrl+Alt+B)").clicked();
                });
            });
        });
        theme::rule(ui);
        if let Some(v) = pick {
            if self.module == Module::Clustering {
                self.disc.stability_tab = v;
            } else {
                self.disc.quality_tab = v;
            }
        }
        fold
    }

    pub(super) fn disc_second_panel(&mut self, ui: &mut egui::Ui) {
        egui::Frame::none().inner_margin(egui::Margin::same(12.0)).show(ui, |ui| {
            if self.module == Module::Clustering {
                self.stability_panel(ui);
            } else {
                self.quality_panel(ui);
            }
        });
    }

    // ---- Quality (Dim. Reduction) ---------------------------------------------------------------------------

    fn quality_panel(&mut self, ui: &mut egui::Ui) {
        let Some(emb) = self.disc.emb.as_ref() else {
            theme::caption(ui, "Make a map first (Run embedding): its quality is measured as it is made, from the same events.");
            return;
        };
        let req = emb.input.request.clone();
        let n = emb.input.n();
        let quality = emb.quality.clone();
        ui.label(RichText::new(format!("{}, {} events, {} sample(s)", req.method.label(), fmt_n(n), req.samples.len())).size(12.0).color(theme::muted()));
        ui.add_space(6.0);
        match &quality {
            None => theme::caption(ui, "This map has no quality figures (too few events to judge its neighbourhoods)."),
            Some(q) => App::qc_panel(ui, "Map quality", "run_dim_reduction", |ui| {
                if q.notes.is_empty() {
                    theme::pill(ui, theme::Pill::Ok, "No warnings");
                } else {
                    theme::pill(ui, theme::Pill::Warn, &format!("{} warning(s)", q.notes.len()));
                }
                ui.add_space(4.0);
                egui::Grid::new("map_quality").num_columns(2).spacing([12.0, 4.0]).show(ui, |ui| {
                    let row = |ui: &mut egui::Ui, k: &str, v: String, tip: &str| {
                        ui.label(RichText::new(k).color(theme::muted())).on_hover_text(tip);
                        ui.label(RichText::new(v).monospace());
                        ui.end_row();
                    };
                    row(ui, "Trustworthiness", format!("{:.3}", q.trustworthiness), "Are an event's neighbours on the map also its neighbours in the marker data (1 = always)");
                    row(ui, "Continuity", format!("{:.3}", q.continuity), "Are an event's neighbours in the marker data kept together on the map (1 = always)");
                    row(ui, "Neighbours kept", format!("{:.0}% (chance {:.1}%)", 100.0 * q.preservation, 100.0 * q.chance), "Share of each event's nearest neighbours in the data that are also its nearest neighbours on the map");
                    row(ui, "Unreliable", format!("{:.0}% of events", 100.0 * q.unreliable_share), "Events that keep fewer than 40% of their data neighbours on the map");
                    if let Some((map, data)) = q.mixing {
                        row(ui, "Sample mixing", format!("{map:.2} on the map · {data:.2} in the data"), "LISI, 0 = samples apart, 1 = fully mixed");
                    }
                });
                theme::caption(ui, format!("{} nearest neighbours of {} events checked.", q.k, fmt_n(q.queries)));
                for note in &q.notes {
                    ui.label(RichText::new(note).size(11.0).color(theme::warn()));
                }
            }),
        }
        if quality.is_some() {
            let mut shade = self.disc.color == ColorBy::Reliability;
            if ui.checkbox(&mut shade, "Shade unreliable regions").changed() {
                if shade {
                    self.disc.shade_prev = Some(self.disc.color);
                    self.disc.color = ColorBy::Reliability;
                } else {
                    self.disc.color = self.disc.shade_prev.take().unwrap_or(ColorBy::Density);
                }
                self.disc.tex = None;
            }
            theme::caption(ui, format!("Red: events whose map neighbours are not their neighbours in the marker data (under {:.0}% kept).", 100.0 * sf_core::embedmetrics::UNRELIABLE));
            ui.add_space(10.0);
        }
        theme::section(ui, "Add samples");
        let missing: Vec<(usize, String)> = (0..self.session.samples().len()).filter(|s| !req.samples.contains(s)).map(|s| (s, self.session.sample(s).name.clone())).collect();
        let why: Option<String> = if !matches!(req.method, Method::Umap { .. } | Method::Densmap { .. }) {
            Some(format!("Only a UMAP or densMAP map takes new samples without being redrawn ({} has no transform for new events).", req.method.label()))
        } else if missing.is_empty() {
            Some("Every sample is already on the map.".into())
        } else if self.is_busy() {
            Some("Wait for the running job to finish.".into())
        } else {
            None
        };
        let mut pick = None;
        ui.add_enabled_ui(why.is_none(), |ui| {
            ui.menu_button("Add samples to this map…", |ui| {
                for (s, name) in &missing {
                    if ui.button(name).clicked() {
                        pick = Some((*s, name.clone()));
                        ui.close_menu();
                    }
                }
            });
        });
        match &why {
            Some(w) => theme::caption(ui, w.as_str()),
            None => theme::caption(ui, "Places a sample's events on the finished map without moving it (add_to_map); its clusters come from the clustering's model."),
        }
        if let Some(text) = &self.disc.added {
            ui.add_space(4.0);
            for line in text.lines().skip(1) {
                ui.label(RichText::new(line).size(11.0).color(theme::muted()));
            }
        }
        if let Some((s, name)) = pick {
            self.map_add_sample(s, name);
        }
    }

    /// "Add samples to this map…": add_to_map with one sample, its answer kept for the Quality tab.
    pub(super) fn map_add_sample(&mut self, s: usize, name: String) {
        self.run_busy(format!("Adding {name} to the map…"), move |app| {
            let out = app.run_tool("add_to_map", &Json::obj().with("samples", Json::Arr(vec![Json::Num(s as f64)])));
            if out.is_error {
                app.status = format!("Cannot add {name}: {}", out.text);
            } else {
                app.status = out.text.lines().next().unwrap_or_default().to_string();
                app.disc.added = Some(out.text);
            }
        });
    }

    // ---- Stability (Clustering) -----------------------------------------------------------------------------

    fn stability_panel(&mut self, ui: &mut egui::Ui) {
        let Some(c) = self.disc.clus.as_ref() else {
            theme::caption(ui, "Cluster the pooled events first.");
            return;
        };
        let key = clus_key(c);
        let (k, pac) = (c.n_clusters, c.pac.clone());
        if !pac.is_empty() {
            App::qc_panel(ui, "k by consensus (PAC)", "run_clustering", |ui| {
                pac_plot(ui, &pac, k);
                match pac.iter().find(|(kk, _)| *kk == k) {
                    Some((_, p)) => theme::caption(ui, format!("k auto chose {k} (PAC {p:.3}): the share of node pairs that are clustered together in some resamplings and apart in others; lower is better.")),
                    None => theme::caption(ui, format!("k auto chose {k}. Lower PAC is better.")),
                }
            });
        }
        let have = self.disc.stability.as_ref().is_some_and(|r| r.key == key);
        let busy = self.is_busy();
        if ui
            .add_enabled(!busy, egui::Button::new(if have { "Check again" } else { "Check stability" }))
            .on_hover_text("Re-run this clustering 10 times on seeded 90% subsets and match each cluster to its re-runs (check_cluster_stability; Hennig 2007)")
            .clicked()
        {
            self.check_stability_now();
        }
        ui.add_space(6.0);
        let Some(r) = self.disc.stability.clone() else {
            theme::caption(ui, "Not checked yet. A cluster that dissolves when the clustering is re-run on a subset is not a population to report.");
            return;
        };
        if r.key != key {
            ui.label(RichText::new("The clustering changed since the last check: check again.").size(11.5).color(theme::warn()));
            return;
        }
        let s = &r.stab;
        let mut order: Vec<usize> = (0..s.jaccard.len()).collect();
        order.sort_by(|&a, &b| s.jaccard[a].total_cmp(&s.jaccard[b]));
        App::qc_panel(ui, "Per cluster", "check_cluster_stability", |ui| {
            theme::caption(ui, format!("{} runs on seeded 90% subsets", s.runs));
            egui::Grid::new("stability").num_columns(3).spacing([10.0, 4.0]).striped(true).show(ui, |ui| {
                ui.label(RichText::new("Cluster").color(theme::muted()));
                ui.label(RichText::new("Jaccard").color(theme::muted()));
                ui.label(RichText::new("Dissolved").color(theme::muted()));
                ui.end_row();
                for &kk in &order {
                    ui.horizontal(|ui| {
                        let (rr, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), Sense::hover());
                        ui.painter().rect_filled(rr, 2.0, PALETTE[kk % PALETTE.len()]);
                        ui.label(RichText::new(self.cluster_name(kk)).size(12.0));
                    });
                    let j = s.jaccard[kk];
                    let col = if j.is_finite() && j <= 0.5 { theme::warn() } else { theme::text() };
                    ui.label(RichText::new(if j.is_nan() { "–".to_string() } else { format!("{j:.2}") }).monospace().color(col)).on_hover_text(stability_verdict(j));
                    ui.label(RichText::new(format!("{} of {}", s.dissolved[kk], s.runs)).monospace().color(theme::muted()));
                    ui.end_row();
                }
            });
        });
        let unstable = s.jaccard.iter().filter(|j| j.is_finite() && **j <= 0.5).count();
        if unstable > 0 {
            egui::Frame::none().fill(theme::warn_bg()).rounding(4.0).inner_margin(egui::Margin::symmetric(8.0, 5.0)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new(format!("⚠ {unstable} cluster(s) dissolve: do not report them as populations on their own; merge them with neighbours (fewer clusters).")).size(11.5).color(theme::warn()));
            });
        } else {
            theme::pill(ui, theme::Pill::Ok, "No cluster dissolves");
        }
        ui.add_space(6.0);
        egui::Grid::new("stability_sum").num_columns(2).spacing([12.0, 4.0]).show(ui, |ui| {
            ui.label(RichText::new("Adjusted Rand").color(theme::muted())).on_hover_text("Mean agreement of the re-runs with the original clustering (1 = identical, 0 = chance)");
            ui.label(RichText::new(format!("{:.2} to the original", s.ari)).monospace());
            ui.end_row();
            ui.label(RichText::new("Events judged").color(theme::muted()));
            ui.label(RichText::new(fmt_n(s.n)).monospace());
            ui.end_row();
        });
        theme::caption(ui, "Jaccard >= 0.75 stable, 0.5-0.75 a pattern rather than a clear cluster, <= 0.5 dissolves.");
    }

    /// "Check stability": check_cluster_stability with its defaults; the tab reads the report it stores.
    pub(super) fn check_stability_now(&mut self) {
        self.run_busy("Checking cluster stability…", |app| {
            let out = app.run_tool("check_cluster_stability", &Json::obj());
            app.status = if out.is_error { format!("Cannot check stability: {}", out.text) } else { out.text.lines().last().unwrap_or_default().to_string() };
        });
    }

    // ---- Cluster table (Clustering's bottom dock) -----------------------------------------------------------

    /// The MEM labels of the current clustering, computed once per clustering with describe_clusters' function.
    fn ensure_mem(&mut self) {
        let (Some(inp), Some(c)) = (self.disc.input.as_ref(), self.disc.clus.as_ref()) else { return };
        let key = clus_key(c);
        if self.disc.mem.as_ref().map(|m| m.0) == Some(key) {
            return;
        }
        let feats: Vec<String> = inp.request.features.iter().map(|f| self.session.channel_label(f)).collect();
        let labels = embed::mem_labels(inp, c, &feats);
        self.disc.mem = Some((key, labels));
    }

    pub(super) fn cluster_table(&mut self, ui: &mut egui::Ui) {
        self.ensure_mem();
        let (Some(inp), Some(c)) = (self.disc.input.as_ref(), self.disc.clus.as_ref()) else {
            egui::Frame::none().inner_margin(egui::Margin::same(10.0)).show(ui, |ui| theme::caption(ui, "Cluster the pooled events: this table lists each cluster's size, medians, stability and MEM label."));
            return;
        };
        let key = clus_key(c);
        let d = inp.d();
        let markers: Vec<String> = inp.request.features.iter().map(|f| self.session.marker(f).unwrap_or_else(|| short_name(f))).collect();
        let total = c.counts.iter().sum::<usize>().max(1);
        let jac: Option<&embed::Stability> = self.disc.stability.as_ref().filter(|r| r.key == key).map(|r| &r.stab);
        let mem: Option<&Vec<String>> = self.disc.mem.as_ref().filter(|m| m.0 == key).and_then(|m| m.1.as_ref());
        let names: Vec<String> = (0..c.n_clusters).map(|k| self.cluster_name(k)).collect();
        let mut copy = false;
        let mut row = None;
        egui::Frame::none().inner_margin(egui::Margin { left: 10.0, right: 10.0, top: 6.0, bottom: 6.0 }).show(ui, |ui| {
            ui.horizontal(|ui| {
                theme::caption(ui, format!("{} clusters · {} · medians in transformed units · MEM labels as describe_clusters prints them (|MEM| >= 2)", c.n_clusters, c.actual.label()));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    copy = ui.small_button("Copy table").on_hover_text("The table as tab-separated text").clicked();
                });
            });
            ui.add_space(4.0);
            let cols = 3 + d + usize::from(jac.is_some()) + 1;
            egui::ScrollArea::horizontal().id_salt("cluster_table_h").show(ui, |ui| {
            egui::Grid::new("cluster_table").num_columns(cols).spacing([14.0, 3.0]).striped(true).show(ui, |ui| {
                let head = |ui: &mut egui::Ui, t: &str| ui.label(RichText::new(t).size(11.5).color(theme::muted()));
                head(ui, "Cluster");
                head(ui, "Events");
                head(ui, "%");
                for m in &markers {
                    head(ui, m);
                }
                if jac.is_some() {
                    head(ui, "Jaccard");
                }
                head(ui, "MEM label");
                ui.end_row();
                for k in 0..c.n_clusters {
                    ui.horizontal(|ui| {
                        let (rr, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), Sense::hover());
                        ui.painter().rect_filled(rr, 2.0, PALETTE[k % PALETTE.len()]);
                        if ui.selectable_label(self.disc.picked.get(k).copied().unwrap_or(false), RichText::new(&names[k]).size(12.0)).clicked() {
                            row = Some(k);
                        }
                    });
                    ui.label(RichText::new(fmt_n(c.counts[k])).monospace().size(11.5));
                    ui.label(RichText::new(format!("{:.1}", 100.0 * c.counts[k] as f64 / total as f64)).monospace().size(11.5));
                    for j in 0..d {
                        ui.label(RichText::new(format!("{:.2}", c.medians[k * d + j])).monospace().size(11.5));
                    }
                    if let Some(s) = jac {
                        let j = s.jaccard[k];
                        let col = if j.is_finite() && j <= 0.5 { theme::warn() } else { theme::text() };
                        ui.label(RichText::new(if j.is_nan() { "–".to_string() } else { format!("{j:.2}") }).monospace().size(11.5).color(col)).on_hover_text(stability_verdict(j));
                    }
                    let label = mem.map(|m| m[k].as_str()).unwrap_or("");
                    ui.label(RichText::new(if label.is_empty() && mem.is_some() { "–" } else { label }).monospace().size(11.5));
                    ui.end_row();
                }
            });
            });
            if jac.is_none() {
                theme::caption(ui, "Jaccard appears here after Check stability (Stability tab).");
            }
        });
        if copy {
            let mut t = format!("cluster\tevents\tpercent\t{}{}\tMEM\n", markers.join("\t"), if jac.is_some() { "\tjaccard" } else { "" });
            for k in 0..c.n_clusters {
                t += &format!(
                    "{}\t{}\t{:.1}\t{}{}\t{}\n",
                    names[k],
                    c.counts[k],
                    100.0 * c.counts[k] as f64 / total as f64,
                    (0..d).map(|j| format!("{:.4}", c.medians[k * d + j])).collect::<Vec<_>>().join("\t"),
                    jac.map_or(String::new(), |s| format!("\t{:.2}", s.jaccard[k])),
                    mem.map_or("", |m| m[k].as_str())
                );
            }
            ui.ctx().copy_text(t);
            self.status = "Cluster table copied.".into();
        }
        if let Some(k) = row {
            self.disc_pick_cluster(Some(k), ui.input(|i| i.modifiers.command || i.modifiers.shift));
        }
    }
}

/// PAC by k as a small line chart, the chosen k ringed.
fn pac_plot(ui: &mut egui::Ui, pac: &[(usize, f64)], chosen: usize) {
    let w = ui.available_width().max(160.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(w, 130.0), Sense::hover());
    let p = ui.painter_at(rect);
    let plot = egui::Rect::from_min_max(Pos2::new(rect.left() + 30.0, rect.top() + 6.0), Pos2::new(rect.right() - 8.0, rect.bottom() - 30.0));
    let (k0, k1) = (pac.first().map_or(2, |x| x.0) as f32, pac.last().map_or(20, |x| x.0) as f32);
    let ymax = pac.iter().map(|x| x.1).fold(0.0f64, f64::max).max(1e-6) as f32;
    let at = |k: usize, v: f64| Pos2::new(plot.left() + (k as f32 - k0) / (k1 - k0).max(1.0) * plot.width(), plot.bottom() - v as f32 / ymax * plot.height());
    let axis = Stroke::new(1.0f32, theme::plot_axis());
    p.line_segment([plot.left_bottom(), plot.right_bottom()], axis);
    p.line_segment([plot.left_bottom(), plot.left_top()], axis);
    let font = FontId::proportional(10.0);
    p.text(Pos2::new(plot.left() - 4.0, plot.bottom()), Align2::RIGHT_CENTER, "0", font.clone(), theme::plot_ink_soft());
    p.text(Pos2::new(plot.left() - 4.0, plot.top()), Align2::RIGHT_CENTER, format!("{ymax:.2}"), font.clone(), theme::plot_ink_soft());
    let step = ((pac.len() + 5) / 6).max(1);
    for (i, (k, _)) in pac.iter().enumerate() {
        if i % step == 0 || *k == chosen {
            p.text(Pos2::new(at(*k, 0.0).x, plot.bottom() + 3.0), Align2::CENTER_TOP, k.to_string(), font.clone(), theme::plot_ink_soft());
        }
    }
    p.text(Pos2::new(plot.center().x, rect.bottom() - 2.0), Align2::CENTER_BOTTOM, "k", font.clone(), theme::plot_ink_soft());
    p.text(Pos2::new(rect.left() + 2.0, plot.top() + 12.0), Align2::LEFT_TOP, "PAC", font, theme::plot_ink_soft());
    let pts: Vec<Pos2> = pac.iter().map(|&(k, v)| at(k, v)).collect();
    p.add(egui::Shape::line(pts.clone(), Stroke::new(1.5f32, theme::accent())));
    for (&(k, _), &q) in pac.iter().zip(&pts) {
        p.circle_filled(q, 2.2, theme::accent());
        if k == chosen {
            p.circle_stroke(q, 5.0, Stroke::new(1.5f32, theme::plot_ink()));
        }
    }
}
