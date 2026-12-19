//! The Compensation screen's panels under the matrix editor (spillover estimate and quality, the controls, the FMO
//! thresholds) and its right dock (the matrix applied to the sample). Every number comes from compute_compensation's
//! report or from the same quality function it prints, so the screen and the tool can never disagree.

use super::assistant_comp::{condition_word, quality};
use super::assistant_tools::fmt_val;
use super::{theme, App};
use crate::comp_auto::detector_from_name;
use eframe::egui::{self, Align, Color32, Layout, RichText};
use sf_core::json::Json;

/// compute_compensation's methods: key, label, the line under it.
pub const METHODS: [(&str, &str, &str); 5] = [
    ("refined", "Robust regression + refinement", "AutoSpill-style; no negative population needed"),
    ("huber", "Huber regression", ""),
    ("ols", "Ordinary least squares", ""),
    ("medians", "Population medians", "needs a negative and a positive in each control"),
    ("slope", "Robust slope", ""),
];

/// Spreading above this hides dim populations in the receiving detector.
const SPREAD_HIGH: f64 = 1.0;

fn heat(pct: f64) -> Color32 {
    let h = (pct.abs() / 40.0).clamp(0.0, 1.0) as f32;
    Color32::from_rgba_unmultiplied(0, 180, 216, (h * 140.0) as u8)
}

fn warn_line(ui: &mut egui::Ui, text: &str) {
    egui::Frame::none().fill(theme::warn_bg()).rounding(4.0).inner_margin(egui::Margin::symmetric(8.0, 5.0)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(format!("⚠  {text}")).color(theme::warn()));
    });
    ui.add_space(4.0);
}

impl App {
    /// The input compute_compensation gets from this screen: the chosen method, the samples marked as controls (by
    /// file name until the user changes them in Quick compute) and the Compute-on population.
    pub(crate) fn comp_compute_input(&mut self) -> Json {
        let n = self.session.samples().len();
        if n > 0 && self.comp.controls.len() != n {
            let dets = super::comp_view::fluor_detectors(self.session.sample(0).base_channels());
            self.comp.controls = (0..n).map(|i| detector_from_name(&self.session.samples()[i].name, &dets)).collect();
        }
        let controls: Vec<Json> = self.comp.controls.iter().enumerate().filter_map(|(i, d)| d.as_ref().map(|d| Json::obj().with("sample", Json::Num(i as f64)).with("detector", Json::Str(d.clone())))).collect();
        let mut input = Json::obj().with("method", Json::Str(METHODS[self.comp.method.min(METHODS.len() - 1)].0.into()));
        if !controls.is_empty() {
            input = input.with("controls", Json::Arr(controls));
        }
        if !self.comp.quick_pop.is_empty() {
            input = input.with("population", Json::Arr(self.comp.quick_pop.iter().map(|p| Json::Str(p.clone())).collect()));
        }
        input
    }

    /// Compute the matrix with compute_compensation itself (the report the panels read is the tool's).
    pub(crate) fn comp_compute(&mut self) {
        let input = self.comp_compute_input();
        match self.run_comp_tool("compute_compensation", &input) {
            Some(out) if !out.is_error => {
                let k = self.comp.matrix.as_ref().map_or(0, |m| m.detectors.len());
                self.status = format!("Computed a {k}×{k} matrix ({}); review it, then apply.", self.comp.report.as_ref().map_or("", |r| r.method_label.as_str()));
            }
            Some(out) => self.status = format!("Cannot compute: {}", out.text),
            None => {}
        }
    }

    /// The panels under the matrix editor.
    pub(super) fn comp_panels(&mut self, ui: &mut egui::Ui) {
        self.comp_estimate_panel(ui);
        self.comp_controls_panel(ui);
        self.comp_fmo_panel(ui);
    }

    fn comp_estimate_panel(&mut self, ui: &mut egui::Ui) {
        let busy = self.is_busy();
        let Some(m) = self.comp.matrix.clone() else { return };
        let k = m.detectors.len();
        let q = quality(&m.spill, k, &m.detectors);
        let report = self.comp.report.clone();
        Self::qc_panel(ui, "Spillover estimate and quality", "compute_compensation", |ui| {
            // side by side when there is room, else one above the other (never wider than the screen)
            let two = ui.available_width() >= 2.0 * 260.0 + 24.0;
            let half = if two { ui.available_width() / 2.0 - 12.0 } else { ui.available_width() };
            ui.with_layout(if two { Layout::left_to_right(Align::Min) } else { Layout::top_down(Align::Min) }, |ui| {
                ui.vertical(|ui| {
                    ui.set_width(half);
                    ui.spacing_mut().item_spacing.y = 2.0;
                    for (i, (key, label, sub)) in METHODS.iter().enumerate() {
                        ui.horizontal(|ui| {
                            ui.radio_value(&mut self.comp.method, i, *label);
                            if report.as_ref().is_some_and(|r| r.method == *key) {
                                ui.label(RichText::new("made the matrix shown").size(11.0).color(theme::good()));
                            }
                        });
                        if !sub.is_empty() {
                            ui.horizontal(|ui| {
                                ui.add_space(22.0);
                                ui.label(RichText::new(*sub).size(11.0).color(theme::muted()));
                            });
                        }
                    }
                    ui.add_space(4.0);
                    if ui.add_enabled(!busy, egui::Button::new(RichText::new("Compute from the controls").strong()).fill(theme::accent_dim()).min_size(egui::vec2(220.0, 26.0))).on_hover_text("compute_compensation on the samples marked as single-stain controls (Quick compute lists them), on the Compute-on population").clicked() {
                        self.run_busy("Computing the spillover matrix…", |app| app.comp_compute());
                    }
                    ui.add_space(6.0);
                    egui::Grid::new("comp_quality").num_columns(2).spacing([18.0, 4.0]).show(ui, |ui| {
                        ui.label(RichText::new("Condition number").color(theme::muted()));
                        ui.horizontal(|ui| {
                            ui.label(format!("{:.1}", q.condition));
                            ui.label(RichText::new(condition_word(q.condition)).color(if q.condition < 30.0 { theme::muted() } else { theme::warn() }));
                        });
                        ui.end_row();
                        ui.label(RichText::new("Similar signatures").color(theme::muted()));
                        ui.label(if q.similar.is_empty() { "none above cosine 0.8".to_string() } else { q.similar.iter().map(|(a, b, c)| format!("{a} and {b} {c:.2}")).collect::<Vec<_>>().join(", ") });
                        ui.end_row();
                        if let Some(r) = report.as_ref().filter(|r| r.rounds > 0) {
                            ui.label(RichText::new("Refinement").color(theme::muted()));
                            ui.label(format!("{} round(s); largest slope left on a compensated control {:.4}.", r.rounds, r.residual_slope));
                            ui.end_row();
                        }
                    });
                    theme::caption(ui, "Condition number and similar signatures are of the matrix in the editor.");
                });
                ui.add_space(12.0);
                ui.vertical(|ui| {
                    ui.label(RichText::new("Spillover spreading, largest first").size(11.5).color(theme::muted()));
                    match report.as_ref().and_then(|r| r.spreading.as_ref()) {
                        Some(top) if !top.is_empty() => {
                            egui::Grid::new("comp_spread").num_columns(2).striped(true).spacing([28.0, 3.0]).show(ui, |ui| {
                                ui.label(RichText::new("From → into").color(theme::muted()));
                                ui.label(RichText::new("Spread").color(theme::muted()));
                                ui.end_row();
                                for (a, b, v) in top.iter().take(6) {
                                    ui.label(format!("{a} → {b}"));
                                    let t = RichText::new(format!("{v:.2}")).monospace();
                                    ui.label(if *v > SPREAD_HIGH { t.color(theme::warn()) } else { t });
                                    ui.end_row();
                                }
                            });
                            theme::caption(ui, "Noise SD added per square root of intensity; above about 1 hides dim populations in the receiving detector.");
                        }
                        Some(_) => theme::caption(ui, "None measurable: no control adds intensity-dependent noise to another detector."),
                        None => theme::caption(ui, "Measured by the regression methods (refinement, Huber, least squares)."),
                    }
                });
            });
        });
    }

    fn comp_controls_panel(&mut self, ui: &mut egui::Ui) {
        let report = self.comp.report.clone();
        Self::qc_panel(ui, "Controls", "compute_compensation", |ui| {
            let Some(r) = report else {
                theme::caption(ui, "Compute from the controls to see each control's events, positives and stain index.");
                return;
            };
            if r.controls.is_empty() {
                theme::caption(ui, &format!("{} does not report per control; the regression methods do.", r.method_label));
                return;
            }
            egui::Grid::new("comp_controls").num_columns(5).striped(true).spacing([28.0, 3.0]).min_col_width(60.0).show(ui, |ui| {
                for h in ["Control", "Dye", "Events", "Positive", "Stain index"] {
                    ui.label(RichText::new(h).color(theme::muted()));
                }
                ui.end_row();
                for c in &r.controls {
                    ui.label(c.name.trim_end_matches(".fcs")).on_hover_text(format!("sample {}: {} of {} events used", c.sample, c.n_clean, c.n_events));
                    ui.label(&c.detector);
                    ui.label(RichText::new(c.n_events.to_string()).monospace());
                    let pos = RichText::new(c.n_pos.to_string()).monospace();
                    ui.label(if c.blocks { pos.color(theme::warn()) } else { pos }).on_hover_text(format!("above {}", fmt_val(c.pos_min)));
                    ui.label(RichText::new(format!("{:.1}", c.stain_index)).monospace());
                    ui.end_row();
                }
            });
            ui.add_space(6.0);
            for c in r.controls.iter().filter(|c| !c.warnings.is_empty()) {
                warn_line(ui, &format!("{}: {}.{}", c.detector, c.warnings.join("; "), if c.blocks { " Re-run this single stain." } else { "" }));
            }
            theme::caption(ui, &format!("{}, {}.", r.method_label, r.population));
        });
    }

    fn comp_fmo_panel(&mut self, ui: &mut egui::Ui) {
        let fmo: Vec<(String, crate::session::Fmo)> = self.session.fmo_all().iter().map(|(c, f)| (c.clone(), f.clone())).collect();
        Self::qc_panel(ui, "FMO thresholds", "set_fmo_threshold · virtual_fmo", |ui| {
            if fmo.is_empty() {
                theme::caption(ui, "No FMO level is set. Set one from an FMO tube (a graph's FMO menu, or set_fmo_threshold), or predict one with virtual_fmo.");
                return;
            }
            egui::Grid::new("comp_fmo").num_columns(4).striped(true).spacing([24.0, 4.0]).show(ui, |ui| {
                for h in ["Channel", "Level", "Taken over", "From"] {
                    ui.label(RichText::new(h).color(theme::muted()));
                }
                ui.end_row();
                for (c, f) in &fmo {
                    ui.label(c);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(fmt_val(f.level)).strong());
                        if f.source.starts_with("virtual FMO") {
                            theme::pill(ui, theme::Pill::Neutral, "Predicted").on_hover_text("Predicted, not measured: virtual_fmo spreads the other dyes' signal into this channel; no FMO tube was run.");
                        }
                    });
                    ui.label(format!("{:.1}th percentile of {} events", f.percentile, f.n));
                    ui.label(RichText::new(&f.source).color(theme::muted()));
                    ui.end_row();
                }
            });
            if fmo.iter().any(|(_, f)| f.source.starts_with("virtual FMO")) {
                ui.add_space(4.0);
                theme::caption(ui, "A predicted level is not measured: where a real FMO tube exists, gate on it.");
            }
        });
    }

    /// The right dock: the matrix applied to the sample, read-only.
    pub(super) fn comp_applied_dock(&mut self, ui: &mut egui::Ui, si: usize) {
        egui::Frame::none().inner_margin(egui::Margin::same(10.0)).show(ui, |ui| {
            let Some(c) = self.session.sample(si).comp.clone() else {
                theme::caption(ui, "This sample is not compensated. Apply a matrix (left) and it shows here.");
                return;
            };
            // the caption and the agent's command share a row only when both fit, measured in the caption's font (the
            // dock can be dragged down to 220 px): otherwise the command goes on its own line, on the right
            const CAPTION: &str = "% of the row dye in the column detector";
            let width = |t: &str| ui.fonts(|f| f.layout_no_wrap(t.into(), egui::FontId::proportional(11.0), theme::muted()).size().x);
            let need = width(CAPTION) + width("get_compensation") + ui.spacing().item_spacing.x + 4.0;
            if ui.available_width() >= need {
                ui.horizontal(|ui| {
                    theme::caption(ui, CAPTION);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| theme::caption(ui, "get_compensation"));
                });
            } else {
                theme::caption(ui, CAPTION);
                ui.with_layout(Layout::right_to_left(Align::Min), |ui| theme::caption(ui, "get_compensation"));
            }
            ui.add_space(4.0);
            let k = c.detectors.len();
            egui::Grid::new("comp_applied").spacing([3.0, 3.0]).min_col_width(40.0).show(ui, |ui| {
                ui.label("");
                for d in &c.detectors {
                    ui.label(RichText::new(d.trim_end_matches("-A")).size(11.0).color(theme::muted()));
                }
                ui.end_row();
                for i in 0..k {
                    ui.label(RichText::new(c.detectors[i].trim_end_matches("-A")).size(11.0).color(theme::muted()));
                    for j in 0..k {
                        if i == j {
                            ui.add_sized([40.0, 20.0], egui::Label::new(RichText::new("—").color(theme::muted())));
                            continue;
                        }
                        let pct = 100.0 * c.spill[i * k + j];
                        egui::Frame::none().fill(heat(pct)).rounding(3.0).show(ui, |ui| ui.add_sized([40.0, 20.0], egui::Label::new(RichText::new(format!("{pct:.2}")).size(11.0).monospace())));
                    }
                    ui.end_row();
                }
            });
            ui.add_space(6.0);
            let n = self.session.samples().len();
            let same = (0..n).filter(|&i| self.session.sample(i).comp.as_ref().is_some_and(|o| o.detectors == c.detectors && o.spill == c.spill)).count();
            theme::caption(ui, &format!("{} · applied to {same} of {n} samples.", c.source));
        });
    }
}
