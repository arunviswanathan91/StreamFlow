//! Longitudinal module: a population's statistic across timepoints, one line per subject (see `crate::longitudinal`).

use super::analysis_view::{plot_area, Frame, GEN};
use super::{theme, App};
use crate::longitudinal::{series, series_text, Assign, Series};
use crate::stats_table::{pop_label, Metric};
use eframe::egui::{self, Color32, RichText, Stroke};

pub struct State {
    /// One per loaded sample.
    pub assigns: Vec<Assign>,
    pub path: Vec<String>,
    pub metric: Metric,
    pub channel: String,
    pub result: Option<(Vec<Series>, Vec<String>, String)>,
}

impl Default for State {
    fn default() -> Self {
        State { assigns: Vec::new(), path: Vec::new(), metric: Metric::PctTotal, channel: String::new(), result: None }
    }
}

const CHOICES: [Metric; 8] = [Metric::PctTotal, Metric::PctParent, Metric::Count, Metric::Median, Metric::Mean, Metric::GeoMean, Metric::Cv, Metric::RobustSd];

impl App {
    pub fn run_longitudinal(&mut self) {
        let n = self.session.samples().len();
        self.long.assigns.resize(n, Assign::default());
        let (assigns, path, metric, channel) = (self.long.assigns.clone(), self.long.path.clone(), self.long.metric, self.long.channel.clone());
        if metric.needs_channel() && channel.is_empty() {
            self.status = format!("Choose a channel for {}.", metric.label());
            return;
        }
        let (s, notes) = series(&mut self.session, &assigns, &path, metric, &channel);
        let what = if metric.needs_channel() { format!("{} of {}", metric.label(), self.session.channel_label(&channel)) } else { metric.label() };
        self.status = if s.is_empty() { "Nothing to plot: give samples a subject and a numeric timepoint.".into() } else { format!("{} subject(s) plotted.", s.len()) };
        self.long.result = Some((s, notes, what));
    }

    pub(super) fn longitudinal_screen(&mut self, ui: &mut egui::Ui) {
        let n = self.session.samples().len();
        if n == 0 {
            ui.centered_and_justified(|ui| ui.label(RichText::new("Load samples first (File ▸ Load FCS…).").color(theme::MUTED)));
            return;
        }
        self.long.assigns.resize(n, Assign::default());
        egui::SidePanel::left("long_cfg").resizable(false).exact_width(330.0).frame(egui::Frame::none().fill(theme::PANEL_2).inner_margin(egui::Margin::same(14.0))).show_inside(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.label(RichText::new("Longitudinal").strong().size(16.0));
                theme::caption(ui, "One population's statistic across timepoints, one line per subject (donor, patient, mouse): for treatment response and time series.");
                theme::section(ui, "Population");
                let tree = self.session.tree(0).clone();
                let paths: Vec<Vec<String>> = tree.self_and_descendants(sf_gating::GateTree::ROOT).unwrap_or_default().into_iter().filter_map(|k| tree.path(k).ok()).collect();
                egui::ComboBox::from_id_salt("long_pop").width(290.0).selected_text(pop_label(&self.long.path)).show_ui(ui, |ui| {
                    for p in &paths {
                        ui.selectable_value(&mut self.long.path, p.clone(), pop_label(p));
                    }
                });
                theme::section(ui, "Statistic");
                ui.horizontal(|ui| {
                    egui::ComboBox::from_id_salt("long_metric").width(120.0).selected_text(self.long.metric.label()).show_ui(ui, |ui| {
                        for m in CHOICES {
                            ui.selectable_value(&mut self.long.metric, m, m.label());
                        }
                    });
                    if self.long.metric.needs_channel() {
                        let chans = self.session.sample(0).channels.clone();
                        let shown = if self.long.channel.is_empty() { "channel…".to_string() } else { self.session.channel_label(&self.long.channel) };
                        egui::ComboBox::from_id_salt("long_chan").width(150.0).selected_text(shown).show_ui(ui, |ui| {
                            for c in &chans {
                                ui.selectable_value(&mut self.long.channel, c.clone(), self.session.channel_label(c));
                            }
                        });
                    }
                });
                theme::section(ui, "Samples");
                theme::caption(ui, "Give each sample a subject and a numeric timepoint (days, hours, visit number). Blank = not plotted.");
                ui.horizontal(|ui| {
                    if ui.small_button("Subject = group").on_hover_text("Fill the subject from each sample's group (the first group it is in)").clicked() {
                        for s in 0..n {
                            if let Some(g) = self.session.groups_of(s).into_iter().find(|g| g != crate::session::ALL_SAMPLES) {
                                self.long.assigns[s].subject = g;
                            }
                        }
                    }
                });
                egui::Grid::new("long_grid").num_columns(3).striped(true).show(ui, |ui| {
                    ui.label(RichText::new("Sample").size(11.0).color(theme::MUTED));
                    ui.label(RichText::new("Subject").size(11.0).color(theme::MUTED));
                    ui.label(RichText::new("Time").size(11.0).color(theme::MUTED));
                    ui.end_row();
                    for s in 0..n {
                        let name = self.session.samples()[s].name.trim_end_matches(".fcs").to_string();
                        ui.label(RichText::new(&name).size(12.0)).on_hover_text(&name);
                        let a = &mut self.long.assigns[s];
                        ui.add(egui::TextEdit::singleline(&mut a.subject).desired_width(90.0));
                        let bad = !a.time.trim().is_empty() && a.time_value().is_none();
                        ui.add(egui::TextEdit::singleline(&mut a.time).desired_width(50.0).text_color(if bad { theme::WARN } else { theme::TEXT }));
                        ui.end_row();
                    }
                });
                ui.add_space(8.0);
                if ui.add(egui::Button::new(RichText::new("Plot").strong()).fill(theme::ACCENT_DIM).min_size(egui::vec2(290.0, 32.0))).clicked() {
                    self.run_longitudinal();
                }
            });
        });
        egui::CentralPanel::default().frame(egui::Frame::none().fill(theme::BG).inner_margin(egui::Margin::same(14.0))).show_inside(ui, |ui| {
            let Some((lines, notes, what)) = self.long.result.clone() else {
                ui.label(RichText::new("Choose a population, give samples a subject and a timepoint, then press Plot.").color(theme::MUTED));
                return;
            };
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("{what} of {} over time", pop_label(&self.long.path))).strong());
                if ui.small_button("Copy table").clicked() {
                    ui.ctx().copy_text(series_text(&lines, &what));
                    self.status = "Longitudinal values copied.".into();
                }
            });
            if lines.is_empty() {
                ui.label(RichText::new("Nothing to plot.").color(theme::WARN));
            } else {
                let rect = plot_area(ui, 360.0);
                let pts = || lines.iter().flat_map(|s| s.points.iter());
                let (t0, t1) = (pts().map(|p| p.time).fold(f64::INFINITY, f64::min), pts().map(|p| p.time).fold(f64::NEG_INFINITY, f64::max));
                let (v0, v1) = (pts().map(|p| p.value).fold(f64::INFINITY, f64::min), pts().map(|p| p.value).fold(f64::NEG_INFINITY, f64::max));
                let tp = ((t1 - t0) * 0.05).max(0.5);
                let vp = ((v1 - v0) * 0.08).max(v1.abs() * 0.05).max(1e-9);
                let frame = Frame::new(rect, t0 - tp, t1 + tp, (v0 - vp).min(0.0f64.max(v0 - vp)), v1 + vp);
                frame.draw_axes(ui);
                for (k, s) in lines.iter().enumerate() {
                    let c = GEN[k % GEN.len()];
                    let x: Vec<f64> = s.points.iter().map(|p| p.time).collect();
                    let y: Vec<f64> = s.points.iter().map(|p| p.value).collect();
                    frame.line(ui, &x, &y, c, 2.0);
                    for (a, b) in x.iter().zip(&y) {
                        ui.painter_at(frame.rect).circle(frame.to_screen(*a, *b), 3.5, c, Stroke::new(1.0_f32, Color32::WHITE));
                    }
                }
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    for (k, s) in lines.iter().enumerate() {
                        ui.label(RichText::new(format!("● {}  ({} timepoint{})", s.subject, s.points.len(), if s.points.len() == 1 { "" } else { "s" })).color(GEN[k % GEN.len()]));
                    }
                });
                theme::caption(ui, "x = timepoint, y = the statistic.");
            }
            for n in &notes {
                ui.label(RichText::new(n).size(11.0).color(theme::WARN));
            }
        });
    }
}
