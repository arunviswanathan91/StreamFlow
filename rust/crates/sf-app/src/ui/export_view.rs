//! Export module: statistics tables, GatingML 2.0 gates, and the workspace.

use super::{theme, App};
use crate::stats_table::Metric;
use eframe::egui::{self, RichText};
use sf_gating::gatingml::to_gatingml;

const CSV_COUNTS: [Metric; 3] = [Metric::Count, Metric::PctParent, Metric::PctTotal];
const CSV_STATS: [Metric; 7] = [Metric::Median, Metric::Mean, Metric::GeoMean, Metric::Sd, Metric::Cv, Metric::RobustCv, Metric::Mad];

pub struct State {
    sample: usize,
    /// Statistics CSV: which count statistics, which channel statistics, and for which channels.
    pub csv_counts: [bool; 3],
    pub csv_stats: [bool; 7],
    pub csv_channels: std::collections::BTreeSet<String>,
    /// Warnings from the last GatingML export (things that could not be written exactly).
    gml_warnings: Vec<String>,
    last_gml: Option<(String, usize)>,
}

impl Default for State {
    fn default() -> Self {
        State { sample: 0, csv_counts: [true; 3], csv_stats: [true, false, false, false, false, false, false], csv_channels: Default::default(), gml_warnings: Vec::new(), last_gml: None }
    }
}

impl App {
    /// The statistics CSV with the chosen statistics and channels (see `stats_table::wide_csv`).
    pub fn statistics_csv(&mut self) -> Result<(String, Vec<String>), String> {
        let samples: Vec<usize> = (0..self.session.samples().len()).collect();
        let counts: Vec<Metric> = CSV_COUNTS.iter().zip(self.export.csv_counts).filter(|(_, on)| *on).map(|(m, _)| *m).collect();
        let stats: Vec<Metric> = CSV_STATS.iter().zip(self.export.csv_stats).filter(|(_, on)| *on).map(|(m, _)| *m).collect();
        let channels: Vec<String> = self.export.csv_channels.iter().cloned().collect();
        crate::stats_table::wide_csv(&mut self.session, &samples, &counts, &stats, &channels)
    }
}

impl App {
    pub(super) fn export_module(&mut self, ui: &mut egui::Ui) {
        egui::Frame::none().inner_margin(egui::Margin::same(20.0)).show(ui, |ui| {
            ui.label(RichText::new("Export").strong().size(18.0));
            theme::caption(ui, "Everything is written exactly as computed; anything that cannot be represented is listed, never approximated.");
            ui.add_space(12.0);
            let n = self.session.samples().len();
            if n == 0 {
                ui.label(RichText::new("Load samples first.").color(theme::muted()));
                return;
            }
            if self.export.sample >= n {
                self.export.sample = 0;
            }
            card(ui, "Statistics", "Every population of every sample: the counts, and the statistics you tick for each channel you tick.", |ui| {
                ui.horizontal_wrapped(|ui| {
                    for (m, on) in CSV_COUNTS.iter().zip(self.export.csv_counts.iter_mut()) {
                        ui.checkbox(on, m.label());
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    for (m, on) in CSV_STATS.iter().zip(self.export.csv_stats.iter_mut()) {
                        ui.checkbox(on, m.label());
                    }
                });
                let chans: Vec<String> = self.session.samples()[0].channels.iter().filter(|c| { let u = sf_core::paramclass::upper_name(c); !u.starts_with("FSC") && !u.starts_with("SSC") && u != "TIME" }).cloned().collect();
                ui.label(RichText::new("Channels for the channel statistics").size(12.0).color(theme::muted()));
                let q = theme::param_search(ui, "csv_chans", chans.len(), false);
                egui::ScrollArea::vertical().id_salt("csv_chans").max_height(140.0).show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        for c in chans.iter().filter(|c| theme::param_matches(&q, &[c.as_str(), &self.session.channel_label(c)])) {
                            let mut on = self.export.csv_channels.contains(c);
                            if ui.checkbox(&mut on, self.session.channel_label(c)).changed() {
                                if on {
                                    self.export.csv_channels.insert(c.clone());
                                } else {
                                    self.export.csv_channels.remove(c);
                                }
                            }
                        }
                    });
                });
                if self.export.csv_stats.iter().any(|s| *s) && self.export.csv_channels.is_empty() {
                    ui.label(RichText::new("No channel ticked: only the counts will be written.").size(11.0).color(theme::warn()));
                }
                if ui.button("Export all samples as CSV…").clicked() {
                    if let Some(p) = rfd::FileDialog::new().add_filter("CSV", &["csv"]).set_file_name("statistics.csv").save_file() {
                        self.status = match self.statistics_csv().and_then(|(csv, notes)| std::fs::write(&p, csv).map(|_| notes).map_err(|e| e.to_string())) {
                            Ok(notes) if notes.is_empty() => format!("Saved {}.", p.display()),
                            Ok(notes) => format!("Saved {} with {} note(s): {}", p.display(), notes.len(), notes.join(" | ")),
                            Err(e) => format!("Could not save: {e}"),
                        };
                    }
                }
            });
            card(ui, "Gates (GatingML 2.0)", "Rectangle, interval, polygon and ellipse gates on linear axes, nested; And/Or/Not gates at the top level. Opens in FlowJo, FlowKit, Cytobank, FCS Express.", |ui| {
                ui.horizontal(|ui| {
                    let name = self.session.samples()[self.export.sample].name.clone();
                    super::theme::combo("exp_sample").width(220.0).selected_text(name).show_ui(ui, |ui| {
                        for i in 0..n {
                            let nm = self.session.samples()[i].name.clone();
                            ui.selectable_value(&mut self.export.sample, i, nm);
                        }
                    });
                    if ui.button("Export…").clicked() {
                        let si = self.export.sample;
                        let ex = to_gatingml(self.session.tree(si), &Default::default());
                        if let Some(p) = rfd::FileDialog::new().add_filter("GatingML", &["xml"]).set_file_name("gates.xml").save_file() {
                            self.status = match std::fs::write(&p, &ex.xml) {
                                Ok(()) => format!("Wrote {} gate(s) to {}; {} could not be exported.", ex.exported.len(), p.display(), ex.warnings.len()),
                                Err(e) => format!("Could not save: {e}"),
                            };
                            self.export.last_gml = Some((p.display().to_string(), ex.exported.len()));
                            self.export.gml_warnings = ex.warnings;
                        }
                    }
                });
                if let Some((path, k)) = &self.export.last_gml {
                    theme::caption(ui, format!("Last export: {k} gate(s) → {path}"));
                }
                if !self.export.gml_warnings.is_empty() {
                    ui.add_space(4.0);
                    ui.label(RichText::new(format!("Not exported ({}):", self.export.gml_warnings.len())).color(theme::warn()).size(12.0));
                    egui::ScrollArea::vertical().max_height(140.0).show(ui, |ui| {
                        for w in &self.export.gml_warnings {
                            theme::caption(ui, w);
                        }
                    });
                }
            });
            card(ui, "Workspace", "Samples, gating trees (with each gate's scales), compensation and remembered views.", |ui| {
                if ui.button("Save workspace  (Ctrl+S)").clicked() {
                    self.save_workspace();
                }
            });
        });
    }
}

fn card(ui: &mut egui::Ui, title: &str, blurb: &str, body: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::none().fill(theme::panel_2()).rounding(10.0).inner_margin(egui::Margin::same(14.0)).show(ui, |ui| {
        ui.set_width(ui.available_width().min(760.0));
        ui.label(RichText::new(title).strong().size(14.0));
        theme::caption(ui, blurb);
        ui.add_space(6.0);
        body(ui);
    });
    ui.add_space(10.0);
}
