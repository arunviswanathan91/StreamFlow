//! The Panel Designer screen: which dye each marker should get on this instrument. The dyes are this workspace's
//! single-stain controls (the signatures spectral_unmix builds), the markers are the names on their detectors, and the
//! brightness of each dye is either the same for all or the stain index compute_compensation measured on its control.
//! Assign dyes runs assign_panel, which fills the report below; the screen only reads it, so its numbers are the tool's.
//! Brightness can also be the dye library's 1-5 rating (`crate::dye_library`, the user's own dye files), and the
//! library's spectra of this panel's dyes are drawn under the results. A dye without a control in this workspace
//! still cannot be proposed: its signature on this instrument is not known.

use super::docks::Side;
use super::{theme, App};
use crate::spectral_app::{guess_role, spectral_detectors, Role};
use eframe::egui::{self, RichText};
use sf_core::json::Json;

/// How strongly a marker is expressed, as assign_panel reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Level {
    Dim,
    #[default]
    Medium,
    Bright,
}

impl Level {
    pub const ALL: [Level; 3] = [Level::Dim, Level::Medium, Level::Bright];
    pub fn label(self) -> &'static str {
        match self {
            Level::Dim => "dim",
            Level::Medium => "medium",
            Level::Bright => "bright",
        }
    }
}

/// The word for an expression level assign_panel used (it reads dim as 0.1, medium as 1, bright as 10).
pub fn level_word(x: f64) -> String {
    match x {
        x if x == 0.1 => "dim".into(),
        x if x == 1.0 => "medium".into(),
        x if x == 10.0 => "bright".into(),
        x => format!("{x}"),
    }
}

/// assign_panel's result, as it printed it.
#[derive(Debug, Clone, Default)]
pub struct PanelReport {
    /// Where the signatures came from ("the 6 single-stain controls of this workspace").
    pub source: String,
    pub detectors: usize,
    pub method: String,
    /// (marker, expression, proposed dye), in the order the markers were given.
    pub rows: Vec<(String, f64, String)>,
    /// Each dye's brightness as the tool used it (1 for every dye when none was given).
    pub brightness: Vec<(String, f64)>,
    pub given_brightness: bool,
    pub unused: Vec<String>,
    pub score: f64,
    pub brightness_only: f64,
    /// The lines the tool prints after the score: what was missing, and its notes.
    pub notes: Vec<String>,
    /// The proposed dyes' signatures, detectors x dyes, and their names.
    pub signatures: (Vec<String>, Vec<f64>),
}

impl PanelReport {
    pub fn brightness_of(&self, dye: &str) -> Option<f64> {
        self.brightness.iter().find(|(d, _)| d == dye).map(|(_, b)| *b)
    }
}

/// A dye of this workspace: its name (the control's label), the control and, once signatures are built, its peak.
#[derive(Debug, Clone)]
pub struct PdDye {
    pub name: String,
    pub sample: Option<usize>,
    pub control: String,
    pub peak: Option<String>,
}

#[derive(Default)]
pub struct State {
    /// false: every dye equally bright; true: each dye's stain index from compute_compensation.
    pub measured: bool,
    /// Each dye's 1-5 brightness rating from the dye library (wins over `measured`).
    pub library: bool,
    /// The brightness the last Assign dyes used, as the results caption says it.
    pub assigned_with: Option<String>,
    /// Expression per marker name.
    pub expr: std::collections::BTreeMap<String, Level>,
    pub report: Option<PanelReport>,
    pub note: Option<String>,
}

impl App {
    /// The dyes: the built signatures when there are some, else the control table (or the file names) as
    /// assign_panel would read it.
    pub(crate) fn pd_dyes(&self) -> Vec<PdDye> {
        let samples = self.session.samples();
        if let Some(m) = &self.spec.model {
            return m
                .fluors
                .iter()
                .map(|f| {
                    let info = m.infos.iter().find(|i| &i.fluor == f);
                    let control = info.map(|i| i.sample.clone()).unwrap_or_default();
                    PdDye { name: f.clone(), sample: samples.iter().position(|s| s.name == control), control, peak: info.map(|i| i.peak_detector.clone()) }
                })
                .collect();
        }
        let n = samples.len();
        (0..n)
            .filter_map(|i| {
                let label = if self.spec.roles.len() == n {
                    match &self.spec.roles[i] {
                        super::spectral_view::Assign::Single(l) => Some(l.clone()),
                        _ => None,
                    }
                } else {
                    match guess_role(&samples[i].name) {
                        Role::Single(l) => Some(l.to_uppercase()),
                        _ => None,
                    }
                };
                label.map(|l| PdDye { name: l, sample: Some(i), control: samples[i].name.clone(), peak: None })
            })
            .collect()
    }

    /// The markers: the names on this workspace's fluorescence detectors, with their detector.
    pub(crate) fn pd_markers(&self) -> Vec<(String, String)> {
        if self.session.samples().is_empty() {
            return vec![];
        }
        spectral_detectors(self.session.sample(0)).into_iter().filter_map(|d| self.session.marker(&d).map(|m| (m, d))).collect()
    }

    /// Each dye's stain index from the last compute_compensation: (dye, stain index, positive events, control warnings).
    pub(crate) fn pd_stain_indexes(&self) -> Option<Vec<(String, f64, usize, Vec<String>)>> {
        let r = self.comp.report.as_ref().filter(|r| !r.controls.is_empty())?;
        let v: Vec<_> = self
            .pd_dyes()
            .into_iter()
            .filter_map(|d| {
                let c = r.controls.iter().find(|c| Some(c.sample) == d.sample)?;
                Some((d.name, c.stain_index, c.n_pos, c.warnings.clone()))
            })
            .collect();
        Some(v).filter(|v| !v.is_empty())
    }

    /// Each dye's library record (by its name), when the dye library is loaded: (dye, its brightness 1-5).
    pub(crate) fn pd_library_dyes(&self) -> Vec<(String, Option<sf_core::dyelib::Dye>)> {
        let lib = crate::dye_library::loaded();
        self.pd_dyes().into_iter().map(|d| {
            let rec = lib.as_ref().and_then(|l| l.get(&d.name).or_else(|| l.match_label(&d.name)).cloned());
            (d.name, rec)
        }).collect()
    }

    /// The library brightness of each dye, when two or more dyes have a rating.
    pub(crate) fn pd_library_brightness(&self) -> Option<Vec<(String, Option<u8>)>> {
        let v: Vec<(String, Option<u8>)> = self.pd_library_dyes().into_iter().map(|(n, r)| (n, r.and_then(|r| r.brightness))).collect();
        (v.iter().filter(|(_, b)| b.is_some()).count() >= 2).then_some(v)
    }

    pub(crate) fn pd_reason(&self) -> Option<&'static str> {
        if self.pd_dyes().len() < 2 {
            return Some("Needs two or more single-stain controls (files named like 'FITC alone', or the control table in Spectral Unmixing)");
        }
        if self.pd_markers().is_empty() {
            return Some("Name the markers on the detectors first (Samples ▸ Channel markers)");
        }
        if self.pd.library && self.pd_library_brightness().is_none() {
            return Some("The dye library rates fewer than two of these dyes");
        }
        if self.pd.measured && !self.pd.library && self.pd_stain_indexes().is_none() {
            return Some("Compute compensation from the controls first: the stain indexes come from there");
        }
        None
    }

    /// assign_panel's input: every named marker with its expression, and each dye's stain index when measured.
    pub(crate) fn pd_input(&self) -> Json {
        let markers = self.pd_markers().into_iter().map(|(m, _)| {
            let e = self.pd.expr.get(&m).copied().unwrap_or_default();
            Json::obj().with("name", Json::Str(m)).with("expression", Json::Str(e.label().into()))
        });
        let mut input = Json::obj().with("markers", Json::Arr(markers.collect())).with("seed", Json::Num(1.0));
        if self.pd.library {
            // an unrated dye counts as the middle of the scale, and the caption says so
            let mut b = Json::obj();
            for (d, r) in self.pd_library_brightness().unwrap_or_default() {
                b = b.with(&d, Json::Num(r.unwrap_or(3) as f64));
            }
            return input.with("dye_brightness", b);
        }
        if self.pd.measured {
            let mut b = Json::obj();
            for (d, si, _, _) in self.pd_stain_indexes().unwrap_or_default() {
                if si.is_finite() && si > 0.0 {
                    b = b.with(&d, Json::Num(si));
                }
            }
            input = input.with("dye_brightness", b);
        }
        input
    }

    /// Assign dyes: assign_panel on the Setup dock's choices.
    pub(crate) fn pd_assign(&mut self) {
        if let Some(why) = self.pd_reason() {
            self.status = why.to_string();
            return;
        }
        let input = self.pd_input();
        self.pd.assigned_with = Some(if self.pd.library {
            let unrated: Vec<String> = self.pd_library_brightness().unwrap_or_default().into_iter().filter(|(_, b)| b.is_none()).map(|(d, _)| d).collect();
            if unrated.is_empty() { "dye brightness = the dye library's 1-5 rating".to_string() } else { format!("dye brightness = the dye library's 1-5 rating ({} unrated, counted as 3)", unrated.join(", ")) }
        } else if self.pd.measured {
            "dye brightness = stain index measured on this instrument".to_string()
        } else {
            "every dye equally bright".to_string()
        });
        self.run_busy("Assigning dyes…", move |app| {
            let out = app.run_tool("assign_panel", &input);
            if out.is_error {
                app.status = format!("Could not match the dyes to the markers: {}", out.text.lines().next().unwrap_or_default());
                app.pd.note = Some(out.text);
            } else {
                app.status = out.text.lines().next().unwrap_or_default().to_string();
                app.pd.note = None;
            }
        });
    }

    /// Build the signatures from the controls, the way assign_panel does when there are none.
    fn pd_read_controls(&mut self) {
        self.run_busy("Reading the single-stain controls…", |app| {
            if app.spec.roles.len() != app.session.samples().len() {
                app.spectral_guess_roles();
            }
            if let Err(e) = app.spectral_build() {
                app.status = format!("Cannot build the dye signatures: {e}");
            }
        });
    }

    /// The toolbar's part: dye brightness and Assign dyes.
    pub(super) fn pd_tools(&mut self, ui: &mut egui::Ui, busy: bool) {
        ui.label(RichText::new("Dye brightness").color(theme::muted()));
        if ui.add(egui::SelectableLabel::new(!self.pd.measured && !self.pd.library, "All equal")).clicked() {
            self.pd.measured = false;
            self.pd.library = false;
        }
        let has_si = self.pd_stain_indexes().is_some();
        let r = ui.add_enabled(has_si, egui::SelectableLabel::new(self.pd.measured && !self.pd.library, "Measured stain index"));
        let r = if has_si { r.on_hover_text("Each dye's stain index on this instrument, from the single-stain controls") } else { r.on_disabled_hover_text("Compute compensation from the controls first: the stain indexes come from there") };
        if r.clicked() {
            self.pd.measured = true;
            self.pd.library = false;
        }
        let lib_b = self.pd_library_brightness();
        let r = ui.add_enabled(lib_b.is_some(), egui::SelectableLabel::new(self.pd.library, "Library rating"));
        let r = match &lib_b {
            Some(v) => r.on_hover_text(format!(
                "Each dye's 1-5 brightness from the dye library (published ratings, not this instrument): {}",
                v.iter().map(|(d, b)| format!("{d} {}", b.map(|b| b.to_string()).unwrap_or_else(|| "unrated (3)".into()))).collect::<Vec<_>>().join(", ")
            )),
            None => r.on_disabled_hover_text(format!("The dye library rates fewer than two of these dyes; {}", crate::dye_library::where_text())),
        };
        if r.clicked() {
            self.pd.library = true;
        }
        ui.separator();
        let reason = self.pd_reason();
        let r = ui.add_enabled(!busy && reason.is_none(), egui::Button::new(RichText::new("Assign dyes").strong()).fill(theme::accent_dim()));
        let r = match reason {
            Some(why) => r.on_disabled_hover_text(why),
            None => r,
        };
        if r.clicked() {
            self.pd_assign();
        }
    }

    pub(super) fn pd_screen(&mut self, ui: &mut egui::Ui) {
        if self.session.samples().is_empty() {
            ui.centered_and_justified(|ui| ui.label(RichText::new("Load samples first.").color(theme::muted())));
            return;
        }
        if self.pd.measured && self.pd_stain_indexes().is_none() {
            self.pd.measured = false;
        }
        if self.pd.library && self.pd_library_brightness().is_none() {
            self.pd.library = false;
        }
        self.dock(ui, Side::Left, 290.0, |app, ui| app.pd_setup(ui));
        egui::CentralPanel::default().frame(egui::Frame::none().inner_margin(egui::Margin::same(14.0))).show_inside(ui, |ui| {
            super::theme::panel_scroll(ui, |ui| {
                if let Some(n) = &self.pd.note {
                    ui.label(RichText::new(n.lines().next().unwrap_or_default()).color(theme::warn())).on_hover_text(n.as_str());
                    ui.add_space(6.0);
                }
                self.pd_view(ui);
                ui.add_space(10.0);
                self.pd_spectra(ui);
            });
        });
    }

    // ---------------------------------------------------------------- the Setup dock

    fn pd_setup(&mut self, ui: &mut egui::Ui) {
        egui::Frame::none().inner_margin(egui::Margin::same(10.0)).show(ui, |ui| {
            super::theme::panel_scroll(ui, |ui| {
                let s = self.session.sample(0);
                let cyt = s.keywords.get("$CYT").map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
                let fl = spectral_detectors(s).len();
                let scatter: Vec<&str> = ["FSC", "SSC"].into_iter().filter(|p| s.base_channels().iter().any(|c| sf_core::paramclass::upper_name(c).starts_with(p))).collect();
                theme::section(ui, "Cytometer");
                egui::Grid::new("pd_cyt").num_columns(2).spacing([10.0, 3.0]).show(ui, |ui| {
                    ui.label(RichText::new("Instrument").color(theme::muted()));
                    ui.label(cyt.unwrap_or_else(|| "—".into()));
                    ui.end_row();
                    ui.label(RichText::new("Detectors").color(theme::muted()));
                    ui.label(if scatter.is_empty() { format!("{fl} fluorescence") } else { format!("{fl} fluorescence, {}", scatter.join(", ")) });
                    ui.end_row();
                    ui.label(RichText::new("Lasers, filters").color(theme::muted()));
                    ui.label(RichText::new("not in the files").color(theme::muted())).on_hover_text("The FCS files do not carry them");
                    ui.end_row();
                });
                ui.add_space(8.0);
                theme::section(ui, "Dyes");
                let dyes = self.pd_dyes();
                let recs = self.pd_library_dyes();
                let names: Vec<String> = dyes.iter().map(|d| d.control.trim_end_matches(".fcs").to_string()).collect();
                egui::Grid::new("pd_dyes").num_columns(2).spacing([10.0, 3.0]).show(ui, |ui| {
                    for ((d, c), (_, rec)) in dyes.iter().zip(&names).zip(&recs) {
                        ui.label(RichText::new(d.name.as_str()).strong());
                        let em = match rec {
                            Some(r) => r.em_max_nm.map(|nm| format!("{nm:.0} nm · ")),
                            None => crate::panel_check::match_fluor(&d.name).map(|(_, nm)| format!("{nm} nm · ")),
                        };
                        let r = ui.label(RichText::new(format!("{}{c}", em.unwrap_or_default())).size(12.0).color(theme::muted()));
                        let mut hover = Vec::new();
                        if let Some(p) = &d.peak {
                            hover.push(format!("Peaks in {p}"));
                        }
                        if let Some(rec) = rec {
                            hover.push(format!("Dye library: {}", super::assistant_panel::dye_line(rec)));
                        }
                        if !hover.is_empty() {
                            r.on_hover_text(hover.join("\n"));
                        }
                        ui.end_row();
                    }
                });
                if dyes.is_empty() {
                    theme::caption(ui, "No single-stain control found (files named like 'FITC alone', or the control table in Spectral Unmixing).");
                } else {
                    theme::caption(ui, "From this workspace's single-stain controls.");
                }
                if self.spec.model.is_none() && dyes.len() >= 2 {
                    let busy = self.is_busy();
                    if ui.add_enabled(!busy, egui::Button::new("Read the controls")).on_hover_text("Build each dye's signature from its control, as spectral_unmix does (Assign dyes does it too)").clicked() {
                        self.pd_read_controls();
                    }
                }
                ui.add_space(8.0);
                theme::section(ui, "Markers");
                let markers = self.pd_markers();
                if markers.is_empty() {
                    theme::caption(ui, "No marker is named on these detectors: name them in Samples ▸ Channel markers.");
                }
                egui::Grid::new("pd_markers").num_columns(2).spacing([10.0, 3.0]).show(ui, |ui| {
                    for (m, d) in &markers {
                        ui.label(RichText::new(m.as_str()).strong()).on_hover_text(d.as_str());
                        let cur = self.pd.expr.get(m).copied().unwrap_or_default();
                        theme::combo(format!("pd_expr_{m}")).width(90.0).selected_text(cur.label()).show_ui(ui, |ui| {
                            for l in Level::ALL {
                                if ui.selectable_label(cur == l, l.label()).clicked() {
                                    self.pd.expr.insert(m.clone(), l);
                                }
                            }
                        });
                        ui.end_row();
                    }
                });
                theme::caption(ui, "Expression: how much antigen each marker carries. Bright dyes go to dim markers.");
            });
        });
    }

    // ---------------------------------------------------------------- spectra

    /// The dye library's excitation (dashed) and emission (filled line) curves of this workspace's dyes, 350-850 nm,
    /// with the common laser lines. Nothing is drawn when the library has none of the dyes.
    fn pd_spectra(&mut self, ui: &mut egui::Ui) {
        let recs: Vec<sf_core::dyelib::Dye> = self.pd_library_dyes().into_iter().filter_map(|(_, r)| r).filter(|r| r.has_spectra()).collect();
        if recs.is_empty() {
            if !self.pd_dyes().is_empty() {
                theme::caption(ui, format!("Spectra: no dye of this panel is in the dye library ({}).", crate::dye_library::where_text()));
            }
            return;
        }
        Self::qc_panel(ui, "Spectra of this panel's dyes", "find_dyes", |ui| {
            let w = ui.available_width().clamp(320.0, 900.0);
            let (rect, _) = ui.allocate_exact_size(egui::vec2(w, 190.0), egui::Sense::hover());
            super::picture::here(ui, "panel spectra", "Dyes over the detectors", rect);
            let p = ui.painter_at(rect);
            let plot = rect.shrink2(egui::vec2(8.0, 14.0));
            let (lo, hi) = (350.0_f64, 850.0_f64);
            let x = |nm: f64| plot.left() + ((nm - lo) / (hi - lo)) as f32 * plot.width();
            let y = |v: f64| plot.bottom() - v.clamp(0.0, 1.0) as f32 * plot.height();
            p.rect_stroke(plot, 0.0_f32, egui::Stroke::new(1.0_f32, theme::muted().gamma_multiply(0.4)));
            for l in sf_core::dyelib::GENERIC_LASERS {
                p.line_segment([egui::pos2(x(l), plot.top()), egui::pos2(x(l), plot.bottom())], egui::Stroke::new(1.0_f32, theme::muted().gamma_multiply(0.5)));
                p.text(egui::pos2(x(l), rect.top()), egui::Align2::CENTER_TOP, format!("{l:.0}"), egui::FontId::proportional(10.0), theme::muted());
            }
            for nm in (400..=800).step_by(100) {
                p.text(egui::pos2(x(nm as f64), rect.bottom()), egui::Align2::CENTER_BOTTOM, format!("{nm}"), egui::FontId::proportional(10.0), theme::muted());
            }
            let n = recs.len();
            for (i, d) in recs.iter().enumerate() {
                let c = egui::Color32::from(egui::ecolor::Hsva::new(i as f32 / n.max(1) as f32, 0.75, 0.9, 1.0));
                let curve = |cv: &[(f64, f64)]| cv.iter().filter(|q| q.0 >= lo && q.0 <= hi).map(|q| egui::pos2(x(q.0), y(q.1))).collect::<Vec<_>>();
                let em = curve(&d.emission);
                if em.len() > 1 {
                    p.add(egui::Shape::line(em, egui::Stroke::new(1.8_f32, c)));
                }
                let ex = curve(&d.excitation);
                if ex.len() > 1 {
                    p.extend(egui::Shape::dashed_line(&ex, egui::Stroke::new(1.0_f32, c), 4.0, 3.0));
                }
            }
            ui.horizontal_wrapped(|ui| {
                for (i, d) in recs.iter().enumerate() {
                    let c = egui::Color32::from(egui::ecolor::Hsva::new(i as f32 / n.max(1) as f32, 0.75, 0.9, 1.0));
                    let (sw, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                    ui.painter().rect_filled(sw, 1.0, c);
                    ui.label(RichText::new(d.name.as_str()).size(12.0)).on_hover_text(super::assistant_panel::dye_line(d));
                }
            });
            theme::caption(ui, "Emission solid, excitation dashed, each scaled to its own peak; vertical lines are the 355, 405, 488, 561 and 640 nm lasers. From the dye library, not measured on this instrument.");
        });
    }

    // ---------------------------------------------------------------- results

    fn pd_view(&mut self, ui: &mut egui::Ui) {
        let Some(r) = self.pd.report.clone() else {
            ui.add_space(60.0);
            ui.vertical_centered(|ui| ui.label(RichText::new("Press Assign dyes: each named marker gets a dye from this workspace's single-stain controls.").color(theme::muted())));
            return;
        };
        // the dye each marker is on now: the dye whose control peaks in the marker's detector
        let dyes = self.pd_dyes();
        let markers = self.pd_markers();
        let now = |m: &str| -> Option<String> {
            let det = &markers.iter().find(|(n, _)| n == m)?.1;
            dyes.iter().find(|d| d.peak.as_deref() == Some(det.as_str())).map(|d| d.name.clone())
        };
        let si = self.pd_stain_indexes().unwrap_or_default();
        ui.label(RichText::new(format!("Panel: {} markers", r.rows.len())).strong().size(15.0));
        let caption = self.pd.assigned_with.clone().unwrap_or_else(|| if r.given_brightness { "dye brightness = stain index measured on this instrument".into() } else { "every dye equally bright".into() });
        theme::caption(ui, caption);
        ui.add_space(8.0);
        let mut go_comp = false;
        let moved = r.rows.iter().filter(|(m, _, d)| now(m).as_deref() != Some(d.as_str())).count();
        Self::qc_panel(ui, "Markers → dyes", "assign_panel", |ui| {
            egui::Grid::new("pd_table").num_columns(5).spacing([18.0, 4.0]).striped(true).show(ui, |ui| {
                for h in ["Marker", "Expression", "In this panel", "Proposed", "Dye stain index"] {
                    ui.label(RichText::new(h).color(theme::muted()));
                }
                ui.end_row();
                for (m, e, d) in &r.rows {
                    ui.label(RichText::new(m.as_str()).strong());
                    ui.label(level_word(*e));
                    let cur = now(m);
                    ui.label(cur.clone().unwrap_or_else(|| "—".into()));
                    ui.horizontal(|ui| {
                        if cur.as_deref() == Some(d.as_str()) {
                            ui.label(d.as_str());
                        } else {
                            ui.label(RichText::new(d.as_str()).strong());
                            theme::pill(ui, theme::Pill::Warn, "moved");
                        }
                    });
                    match (r.given_brightness, r.brightness_of(d)) {
                        (true, Some(b)) => ui.label(RichText::new(format!("{b:.1}")).monospace()),
                        _ => ui.label(RichText::new("equal").color(theme::muted())),
                    };
                    ui.end_row();
                }
            });
            ui.add_space(6.0);
            theme::caption(ui, format!("{moved} of {} markers move. Signatures from {} ({} detectors), {}.", r.rows.len(), r.source, r.detectors, r.method));
            if !r.unused.is_empty() {
                theme::caption(ui, format!("Dyes left free: {}.", r.unused.join(", ")));
            }
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(format!("Score {:.3}; by brightness alone {:.3}.", r.score, r.brightness_only)).size(12.0)).on_hover_text("Brightness benefit minus the similarity and spreading penalties. The score ranks options; it is not a measured quantity.");
                theme::pill(ui, theme::Pill::Neutral, "Predicted, not measured");
            });
            for n in &r.notes {
                theme::caption(ui, n.as_str());
            }
            // a proposed dye whose stain index rests on a weak control
            if r.given_brightness {
                for (_, _, d) in &r.rows {
                    if let Some((_, s, n_pos, w)) = si.iter().find(|(n, ..)| n == d) {
                        if *n_pos < 100 || !w.is_empty() {
                            let why = if w.is_empty() { String::new() } else { format!(" ({})", w.join("; ")) };
                            ui.label(RichText::new(format!("{d}'s stain index ({s:.1}) comes from {n_pos} positive events{why}. Re-run the {d} single stain before relying on it.")).color(theme::warn()).size(12.0));
                            if ui.link(format!("{d} control: Compensation ▸ Controls")).clicked() {
                                go_comp = true;
                            }
                        }
                    }
                }
            }
            if ui.link("Spreading: Compensation ▸ Spillover estimate").clicked() {
                go_comp = true;
            }
        });
        if r.signatures.0.len() >= 2 {
            Self::qc_panel(ui, "Spread of the negatives, alone and in the panel", "", |ui| super::measure_view::spread_widths(ui, "designer", &r.signatures.0, &r.signatures.1, r.detectors));
        }
        if go_comp {
            self.set_module(super::Module::Compensation);
        }
    }
}
