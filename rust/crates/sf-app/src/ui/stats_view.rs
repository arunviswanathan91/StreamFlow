//! Statistics module: choose samples, channels and statistics; get a table (copy or save as CSV).

use super::{theme, App};
use crate::stats_table::{compute_channels, pop_label, to_csv, Extras, Metric, Table};
use eframe::egui::{self, RichText};
use std::collections::BTreeSet;

pub struct State {
    pub(super) selected: Vec<bool>,
    /// The first channel of the table (other modules read it as "the" statistics channel).
    pub(super) channel: String,
    /// Further channels: each channel statistic is given for every one of them too.
    pub more_channels: BTreeSet<String>,
    pub(super) metrics: Vec<(Metric, bool)>,
    pub(super) percentile: f64,
    /// Correlation: the second channel. "% of": the population, by path.
    pub vs: String,
    pub of: Option<Vec<String>>,
    /// Populations left out of the table (by path label).
    pub hidden: BTreeSet<String>,
    pub(super) table: Option<Table>,
}

impl Default for State {
    fn default() -> Self {
        State {
            selected: Vec::new(),
            channel: String::new(),
            more_channels: BTreeSet::new(),
            metrics: Metric::COMMON.iter().chain(Metric::MORE.iter()).map(|&m| (m, matches!(m, Metric::Count | Metric::PctParent | Metric::Median | Metric::Mean))).collect(),
            percentile: 90.0,
            vs: String::new(),
            of: None,
            hidden: BTreeSet::new(),
            table: None,
        }
    }
}

impl App {
    /// Compute the table from the current selection (the Compute button). Returns the number of rows.
    pub fn compute_statistics(&mut self) -> usize {
        let n = self.session.samples().len();
        self.stats.selected.resize(n, true);
        let samples: Vec<usize> = (0..n).filter(|&i| self.stats.selected[i]).collect();
        let metrics: Vec<Metric> = self.stats.metrics.iter().filter(|(_, on)| *on).map(|(m, _)| *m).collect();
        if samples.is_empty() || metrics.is_empty() {
            self.status = "Select at least one sample and one statistic.".into();
            return 0;
        }
        if self.stats.channel.is_empty() {
            self.stats.channel = self.session.samples()[samples[0]].channels.first().cloned().unwrap_or_default();
        }
        let mut channels = vec![self.stats.channel.clone()];
        channels.extend(self.stats.more_channels.iter().filter(|c| **c != self.stats.channel).cloned());
        let extras = Extras { vs: (!self.stats.vs.is_empty()).then(|| self.stats.vs.clone()), of: self.stats.of.clone() };
        match compute_channels(&mut self.session, &samples, &metrics, &channels, &extras) {
            Ok(mut t) => {
                if !self.stats.hidden.is_empty() {
                    t.rows.retain(|r| !self.stats.hidden.contains(&pop_label(&r.population)));
                }
                let rows = t.rows.len();
                self.status = format!("{rows} rows computed.");
                self.stats.table = Some(t);
                rows
            }
            Err(e) => {
                self.status = e;
                0
            }
        }
    }

    pub(super) fn statistics(&mut self, ui: &mut egui::Ui) {
        let n = self.session.samples().len();
        self.stats.selected.resize(n, true);
        if n == 0 {
            ui.centered_and_justified(|ui| ui.label(RichText::new("Load samples first (File ▸ Load FCS…).").color(theme::muted())));
            return;
        }
        self.dock(ui, super::docks::Side::Left, 270.0, |app, ui| {
            egui::Frame::none().inner_margin(egui::Margin::same(14.0)).show(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.label(RichText::new("Statistics").strong().size(16.0));
                theme::caption(ui, "One row per sample and population.");
                theme::section(ui, "Samples");
                ui.horizontal(|ui| {
                    if ui.small_button("All").clicked() {
                        app.stats.selected.iter_mut().for_each(|s| *s = true);
                    }
                    if ui.small_button("None").clicked() {
                        app.stats.selected.iter_mut().for_each(|s| *s = false);
                    }
                });
                egui::ScrollArea::vertical().id_salt("stats_samples").max_height(190.0).show(ui, |ui| {
                    for i in 0..n {
                        let name = app.session.samples()[i].name.clone();
                        ui.checkbox(&mut app.stats.selected[i], name);
                    }
                });
                theme::section(ui, "Channel");
                let channels = app.session.samples()[0].channels.clone();
                if app.stats.channel.is_empty() || !channels.contains(&app.stats.channel) {
                    app.stats.channel = channels.first().cloned().unwrap_or_default();
                }
                super::theme::combo("stats_chan").width(220.0).selected_text(app.session.channel_label(&app.stats.channel)).show_ui(ui, |ui| {
                    let q = super::theme::param_search(ui, "stats_chan", channels.len(), true);
                    for c in channels.iter().filter(|c| super::theme::param_matches(&q, &[c.as_str(), &app.session.channel_label(c)])) {
                        ui.selectable_value(&mut app.stats.channel, c.clone(), app.session.channel_label(c));
                    }
                });
                let n_more = app.stats.more_channels.len();
                egui::CollapsingHeader::new(if n_more > 0 { format!("More channels ({n_more})") } else { "More channels".to_string() }).id_salt("stats_more").show(ui, |ui| {
                    theme::caption(ui, "Every channel statistic is also given for each channel ticked here, in one table.");
                    let q = super::theme::param_search(ui, "stats_more", channels.len(), false);
                    egui::ScrollArea::vertical().id_salt("stats_more_list").max_height(160.0).show(ui, |ui| {
                        for c in channels.iter().filter(|c| **c != app.stats.channel && super::theme::param_matches(&q, &[c.as_str(), &app.session.channel_label(c)])) {
                            let mut on = app.stats.more_channels.contains(c);
                            if ui.checkbox(&mut on, app.session.channel_label(c)).changed() {
                                if on {
                                    app.stats.more_channels.insert(c.clone());
                                } else {
                                    app.stats.more_channels.remove(c);
                                }
                            }
                        }
                    });
                });
                theme::section(ui, "Statistics");
                for (m, on) in app.stats.metrics.iter_mut() {
                    ui.checkbox(on, m.label()).on_hover_text(match m {
                        Metric::RobustSd => "rSD = (P84.13 − P15.87) / 2: an SD that ignores outliers (FlowJo's definition)",
                        Metric::PctGrandparent => "Count as a percentage of the parent's parent",
                        Metric::PctOf => "Count as a percentage of the population chosen below",
                        Metric::Correlation => "Pearson r between the channel and the second channel chosen below",
                        _ => "",
                    });
                }
                let on = |m: Metric| app.stats.metrics.iter().any(|(x, o)| *x == m && *o);
                if on(Metric::Correlation) {
                    ui.horizontal(|ui| {
                        ui.label("Correlation with");
                        let shown = if app.stats.vs.is_empty() { "choose…".to_string() } else { app.session.channel_label(&app.stats.vs) };
                        super::theme::combo("stats_vs").width(140.0).selected_text(shown).show_ui(ui, |ui| {
                            let q = super::theme::param_search(ui, "stats_vs", channels.len(), true);
                            for c in channels.iter().filter(|c| super::theme::param_matches(&q, &[c.as_str(), &app.session.channel_label(c)])) {
                                ui.selectable_value(&mut app.stats.vs, c.clone(), app.session.channel_label(c));
                            }
                        });
                    });
                }
                let first = (0..n).find(|&i| app.stats.selected[i]).unwrap_or(0);
                let tree = app.session.tree(first).clone();
                let paths: Vec<Vec<String>> = tree.self_and_descendants(sf_gating::GateTree::ROOT).unwrap_or_default().into_iter().filter_map(|k| tree.path(k).ok()).collect();
                if on(Metric::PctOf) {
                    ui.horizontal(|ui| {
                        ui.label("% of");
                        let shown = app.stats.of.as_ref().map_or("choose…".to_string(), |p| pop_label(p));
                        super::theme::combo("stats_of").width(170.0).selected_text(shown).show_ui(ui, |ui| {
                            for p in &paths {
                                ui.selectable_value(&mut app.stats.of, Some(p.clone()), pop_label(p));
                            }
                        });
                    });
                }
                let n_hidden = app.stats.hidden.len();
                egui::CollapsingHeader::new(if n_hidden > 0 { format!("Populations ({n_hidden} left out)") } else { "Populations".to_string() }).id_salt("stats_pops").show(ui, |ui| {
                    theme::caption(ui, "Untick a population to leave it out of the table (by name, in every sample).");
                    egui::ScrollArea::vertical().id_salt("stats_pop_list").max_height(160.0).show(ui, |ui| {
                        for p in &paths {
                            let label = pop_label(p);
                            let mut keep = !app.stats.hidden.contains(&label);
                            if ui.checkbox(&mut keep, &label).changed() {
                                if keep {
                                    app.stats.hidden.remove(&label);
                                } else {
                                    app.stats.hidden.insert(label);
                                }
                            }
                        }
                    });
                });
                ui.horizontal(|ui| {
                    let has = app.stats.metrics.iter().any(|(m, _)| matches!(m, Metric::Percentile(_)));
                    let mut add = has;
                    ui.checkbox(&mut add, "Percentile");
                    ui.add(egui::DragValue::new(&mut app.stats.percentile).range(0.0..=100.0).speed(0.5));
                    if add && !has {
                        app.stats.metrics.push((Metric::Percentile(app.stats.percentile), true));
                    }
                    if !add && has {
                        app.stats.metrics.retain(|(m, _)| !matches!(m, Metric::Percentile(_)));
                    }
                    for (m, _) in app.stats.metrics.iter_mut() {
                        if let Metric::Percentile(p) = m {
                            *p = app.stats.percentile;
                        }
                    }
                });
                ui.add_space(10.0);
                if ui.add(egui::Button::new(RichText::new("Compute").strong()).fill(theme::accent_dim()).min_size(egui::vec2(220.0, 32.0))).clicked() {
                    app.compute_statistics();
                }
            });
        });
        });
        egui::CentralPanel::default().frame(egui::Frame::none().fill(theme::bg()).inner_margin(egui::Margin::same(14.0))).show_inside(ui, |ui| {
            let Some(t) = &self.stats.table else {
                ui.centered_and_justified(|ui| ui.label(RichText::new("Choose samples and statistics, then press Compute.").color(theme::muted())));
                return;
            };
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("{} rows", t.rows.len())).strong());
                if let Some(c) = &t.channel {
                    theme::caption(ui, format!("channel {c}"));
                }
                if ui.button("Copy CSV").clicked() {
                    ui.ctx().copy_text(to_csv(t));
                    self.status = "Table copied to the clipboard.".into();
                }
                if ui.button("Save CSV…").clicked() {
                    if let Some(p) = rfd::FileDialog::new().add_filter("CSV", &["csv"]).set_file_name("statistics.csv").save_file() {
                        self.status = match std::fs::write(&p, to_csv(t)) {
                            Ok(()) => format!("Saved {}", p.display()),
                            Err(e) => format!("Could not save: {e}"),
                        };
                    }
                }
            });
            if !t.notes.is_empty() {
                egui::CollapsingHeader::new(RichText::new(format!("⚠ {} note(s)", t.notes.len())).color(theme::warn())).show(ui, |ui| {
                    for n in t.notes.iter().take(50) {
                        theme::caption(ui, n);
                    }
                });
            }
            ui.add_space(6.0);
            let (w_s, w_p, w_m, row_h) = (150.0, 240.0, 92.0, 22.0);
            egui::ScrollArea::horizontal().auto_shrink([false, false]).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.add_sized([w_s, row_h], egui::Label::new(RichText::new("Sample").strong()));
                    ui.add_sized([w_p, row_h], egui::Label::new(RichText::new("Population").strong()));
                    for h in &t.headers {
                        ui.add_sized([w_m, row_h], egui::Label::new(RichText::new(h).strong()).truncate()).on_hover_text(h);
                    }
                });
                theme::rule(ui);
                egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, row_h, t.rows.len(), |ui, range| {
                    for i in range {
                        let r = &t.rows[i];
                        ui.horizontal(|ui| {
                            ui.add_sized([w_s, row_h], egui::Label::new(RichText::new(&r.sample).size(12.0)).truncate());
                            ui.add_sized([w_p, row_h], egui::Label::new(RichText::new(pop_label(&r.population)).size(12.0)).truncate());
                            for (m, v) in t.metrics.iter().zip(&r.values) {
                                let text = match (v, m) {
                                    (None, _) => "—".to_string(),
                                    (Some(v), Metric::Count) => format!("{v:.0}"),
                                    (Some(v), Metric::PctParent | Metric::PctTotal | Metric::PctGrandparent | Metric::PctOf | Metric::Cv | Metric::RobustCv) => format!("{v:.2}"),
                                    (Some(v), Metric::Correlation) => format!("{v:.3}"),
                                    (Some(v), _) => format!("{v:.1}"),
                                };
                                ui.add_sized([w_m, row_h], egui::Label::new(RichText::new(text).monospace().size(12.0)));
                            }
                        });
                    }
                });
            });
        });
    }
}
