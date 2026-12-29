//! Spectral Unmixing screen: assign controls, build and inspect signatures, unmix samples.

use super::{theme, App};
use crate::spectral_app::{build_model_with, guess_role, SigMethod, spectral_detectors, unmix_sample, Reference, Role, SpectralModel};
use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Stroke};
use sf_core::spectral::Method;

const COLOURS: [Color32; 10] = [
    Color32::from_rgb(0x1F, 0x77, 0xB4),
    Color32::from_rgb(0xFF, 0x7F, 0x0E),
    Color32::from_rgb(0x2C, 0xA0, 0x2C),
    Color32::from_rgb(0xD6, 0x27, 0x28),
    Color32::from_rgb(0x94, 0x67, 0xBD),
    Color32::from_rgb(0x8C, 0x56, 0x4B),
    Color32::from_rgb(0xE3, 0x77, 0xC2),
    Color32::from_rgb(0x7F, 0x7F, 0x7F),
    Color32::from_rgb(0xBC, 0xBD, 0x22),
    Color32::from_rgb(0x17, 0xBE, 0xCF),
];

#[derive(Debug, Clone, PartialEq)]
pub enum Assign {
    None,
    Single(String),
    Unstained,
}

pub struct State {
    pub roles: Vec<Assign>,
    pub model: Option<SpectralModel>,
    pub method: Method,
    pub use_af: bool,
    /// How signatures are extracted from the controls.
    pub sig: SigMethod,
    pub af_k: usize,
    /// The controls are read on these cells of each (empty = all events).
    pub population: Vec<String>,
    pub unmix_sel: Vec<bool>,
    pub log: Vec<String>,
    /// Samples that were unmixed by the last run (each gets a "Show plot" button).
    pub done: Vec<usize>,
    /// What the last compare_unmixing measured (the Models tab reads it).
    pub compare: Option<UnmixCompare>,
    /// The right dock's tab: false = Models, true = Panel diagnostics.
    pub panel_tab: bool,
}

/// compare_unmixing's result as the Models tab shows it: one row per model, best (lowest spread of absent dyes
/// relative to OLS) first.
#[derive(Debug, Clone, Default)]
pub struct UnmixCompare {
    pub tubes: usize,
    pub rows: Vec<UnmixModelRow>,
    /// The best model's spread per dye against OLS: (its label, [(dye, OLS, it)]), when the best is not OLS.
    pub per_dye: Option<(String, Vec<(String, f64, f64)>)>,
    /// How many autofluorescence signatures were chosen and why (empty without an unstained tube).
    pub af: String,
    pub verdict: String,
    pub skipped: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct UnmixModelRow {
    pub label: String,
    /// Spread of absent dyes relative to OLS (geometric mean over dyes).
    pub ratio: f64,
    /// Largest median offset from 0.
    pub offset: f64,
    pub caveats: Vec<String>,
    /// The best among models that report negatives as measured.
    pub recommended: bool,
}

impl Default for State {
    fn default() -> Self {
        State { roles: vec![], model: None, method: Method::Wls, use_af: true, sig: SigMethod::default(), af_k: 4, population: vec![], unmix_sel: vec![], log: vec![], done: vec![], compare: None, panel_tab: false }
    }
}

impl App {
    /// Fill the control table from file names (`fitc alone.fcs` = single stain FITC, `unstained.fcs` = unstained).
    pub fn spectral_guess_roles(&mut self) {
        let n = self.session.samples().len();
        self.spec.roles = (0..n)
            .map(|i| match guess_role(&self.session.samples()[i].name) {
                Role::Single(l) => Assign::Single(l.to_uppercase()),
                Role::Unstained => Assign::Unstained,
                Role::Other => Assign::None,
            })
            .collect();
    }

    /// The rows of the chosen cells in every control and the unstained tube.
    pub(super) fn spectral_cells(&mut self) -> Result<crate::spectral_app::CellRows, String> {
        let mut out = crate::spectral_app::CellRows::new();
        let path = self.spec.population.clone();
        if path.is_empty() {
            return Ok(out);
        }
        let names: Vec<&str> = path.iter().map(String::as_str).collect();
        for i in (0..self.session.samples().len()).filter(|&i| self.spec.roles.get(i).is_some_and(|r| *r != Assign::None)) {
            let name = self.session.sample(i).name.clone();
            let node = self.session.tree(i).find(&names).ok_or(format!("control {i} ({name}) has no population {}; apply the gate to every control", path.join(" > ")))?;
            let rows = self.session.population_rows(i, node)?;
            if rows.is_empty() {
                return Err(format!("{} holds no events in control {i} ({name})", path.join(" > ")));
            }
            out.insert(i, rows);
        }
        Ok(out)
    }

    /// Build the signature model from the control table. Returns an error message, if any.
    pub fn spectral_build(&mut self) -> Result<(), String> {
        let n = self.session.samples().len();
        let refs: Vec<Reference> = (0..n).filter_map(|i| if let Assign::Single(l) = &self.spec.roles[i] { Some(Reference { sample: i, label: l.clone() }) } else { None }).collect();
        if refs.len() < 2 {
            return Err("assign at least two samples as single-stain controls".into());
        }
        let unstained = (0..n).find(|&i| self.spec.roles[i] == Assign::Unstained);
        let detectors = spectral_detectors(self.session.sample(refs[0].sample));
        let only = self.spectral_cells()?;
        let m = build_model_with(&self.session, &refs, unstained, &detectors, if unstained.is_some() { self.spec.af_k } else { 0 }, 42, self.spec.sig, &only)?;
        self.status = format!("Built {} signatures over {} detectors (condition number {:.1}).", m.f(), m.d(), m.qc.condition);
        self.spec.model = Some(m);
        Ok(())
    }

    pub fn spectral_unmix(&mut self, samples: &[usize]) {
        let Some(model) = self.spec.model.clone() else { return };
        let method = self.spec.method;
        let mut lines = Vec::new();
        let mut done = Vec::new();
        for &i in samples {
            match unmix_sample(&mut self.session, i, &model, method, self.spec.use_af && model.af_possible()) {
                Ok(r) => {
                    done.push(i);
                    let mut line = format!("{}: {} events, median residual {:.1}{}", r.sample, r.n_events, r.median_residual, if r.used_af { ", per-cell autofluorescence" } else { "" });
                    if let Some(rs) = &r.residuals {
                        line.push_str(&format!(" ({:.1}% of the brighter events' signal unexplained", 100.0 * rs.relative_median));
                        let mut by: Vec<(f64, usize)> = rs.per_detector.iter().copied().zip(0..).collect();
                        by.sort_by(|a, b| b.0.abs().total_cmp(&a.0.abs()));
                        let big: Vec<String> = by.iter().filter(|(v, _)| v.abs() >= 0.05).take(3).map(|(v, j)| format!("{} {:+.0}%", model.detectors[*j], 100.0 * v)).collect();
                        if big.is_empty() {
                            line.push_str("; no detector left with 5% or more of its light)");
                        } else {
                            line.push_str(&format!("; light the model does not account for: {} of the detector's signal; + = more light than the dyes explain: a dye without a control, or autofluorescence; - = the model expects light that is not there)", big.join(", ")));
                        }
                    }
                    lines.push(line)
                }
                Err(e) => lines.push(format!("{}: {e}", self.session.samples()[i].name)),
            }
        }
        // open a plot of the first two unmixed markers so the result is visible straight away
        if let Some(&first) = done.first() {
            let _ = self.open_unmixed_plot(first, false);
        }
        self.status = if done.is_empty() {
            format!("Nothing was unmixed: {}", lines.first().cloned().unwrap_or_else(|| "no sample was selected".into()))
        } else if done.len() < samples.len() {
            format!("Unmixed {} of {} sample(s); the others failed (see Last unmixing). The new channels (Unmix-…) are the first section of every axis menu.", done.len(), samples.len())
        } else {
            format!("Unmixed {} sample(s). The new channels (Unmix-…) are the first section of every axis menu, and the ◈ Unmixed button on a graph plots them.", done.len())
        };
        self.spec.done = done;
        self.spec.log = lines;
    }

    /// Open a plot of a sample's first two unmixed channels in the Workstation; `show` also switches to it.
    pub fn open_unmixed_plot(&mut self, si: usize, show: bool) -> Result<(), String> {
        let chans: Vec<String> = self.session.sample(si).channels.iter().filter(|c| c.starts_with(crate::sample::UNMIX_PREFIX) && !c.ends_with("Residual") && !c.ends_with("-AF")).cloned().collect();
        if chans.len() < 2 {
            return Err("this sample has fewer than two unmixed markers".into());
        }
        let id = self.session.open_population(si, sf_gating::GateTree::ROOT)?;
        let (xr, yr) = {
            let s = self.session.sample(si);
            (s.range_of(&chans[0]), s.range_of(&chans[1]))
        };
        if let Some(w) = self.session.window_mut(id) {
            w.x_scale = crate::session::default_scale(&chans[0], xr);
            w.y_scale = crate::session::default_scale(&chans[1], yr);
            w.x_chan = chans[0].clone();
            w.y_chan = chans[1].clone();
            w.drawing.cancel();
        }
        self.refit_window(id);
        if show {
            self.ws.tab = super::workstation::Tab::Graph(id);
            self.module = super::Module::Workstation;
        }
        Ok(())
    }

    pub(super) fn spectral(&mut self, ui: &mut egui::Ui) {
        let n = self.session.samples().len();
        if n == 0 {
            ui.centered_and_justified(|ui| ui.label(RichText::new("Load single-stain controls, an unstained tube and your samples first.").color(theme::muted())));
            return;
        }
        if self.spec.roles.len() != n {
            self.spectral_guess_roles();
        }
        self.spec.unmix_sel.resize(n, true);
        self.dock(ui, super::docks::Side::Left, 330.0, |app, ui| {
            egui::Frame::none().inner_margin(egui::Margin::same(12.0)).show(ui, |ui| {
            super::theme::panel_scroll(ui, |ui| {
                ui.label(RichText::new("Spectral unmixing").strong().size(16.0));
                theme::caption(ui, "Each single-stain control gives one fluorochrome's spectrum across the detectors. Unmixing then solves every event for the abundance of each fluorochrome.");
                theme::section(ui, "Controls");
                if ui.small_button("Guess from file names").clicked() {
                    app.spectral_guess_roles();
                }
                egui::ScrollArea::vertical().id_salt("spec_roles").max_height(260.0).show(ui, |ui| {
                    for i in 0..n {
                        let name = app.session.samples()[i].name.clone();
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(name.trim_end_matches(".fcs")).size(12.0));
                        });
                        ui.horizontal(|ui| {
                            let kind = match &app.spec.roles[i] {
                                Assign::None => "—",
                                Assign::Single(_) => "Single stain",
                                Assign::Unstained => "Unstained",
                            };
                            super::theme::combo(("role", i)).width(110.0).selected_text(kind).show_ui(ui, |ui| {
                                if ui.selectable_label(app.spec.roles[i] == Assign::None, "—").clicked() {
                                    app.spec.roles[i] = Assign::None;
                                }
                                if ui.selectable_label(matches!(app.spec.roles[i], Assign::Single(_)), "Single stain").clicked() && !matches!(app.spec.roles[i], Assign::Single(_)) {
                                    app.spec.roles[i] = Assign::Single(String::new());
                                }
                                if ui.selectable_label(app.spec.roles[i] == Assign::Unstained, "Unstained").clicked() {
                                    app.spec.roles[i] = Assign::Unstained;
                                }
                            });
                            if let Assign::Single(l) = &mut app.spec.roles[i] {
                                ui.add(egui::TextEdit::singleline(l).hint_text("fluorochrome").desired_width(110.0));
                            }
                        });
                    }
                });
                // the populations every control has, as in quick compensation
                let ctrl: Vec<usize> = (0..n).filter(|&i| app.spec.roles[i] != Assign::None).collect();
                let usable: Vec<Vec<String>> = ctrl.first().map_or(vec![], |&first| {
                    let t = app.session.tree(first);
                    let all: Vec<Vec<String>> = t.self_and_descendants(sf_gating::GateTree::ROOT).unwrap_or_default().into_iter().skip(1).filter_map(|k| t.path(k).ok()).collect();
                    all.into_iter().filter(|p| { let r: Vec<&str> = p.iter().map(String::as_str).collect(); ctrl.iter().all(|&i| app.session.tree(i).find(&r).is_some()) }).collect()
                });
                if !app.spec.population.is_empty() && !usable.contains(&app.spec.population) {
                    app.spec.population.clear();
                }
                ui.horizontal(|ui| {
                    ui.label("Read them on");
                    let cur = if app.spec.population.is_empty() { "All events".to_string() } else { app.spec.population.join(" > ") };
                    super::theme::combo("spec_population").width(170.0).selected_text(cur).show_ui(ui, |ui| {
                        ui.selectable_value(&mut app.spec.population, vec![], "All events");
                        for p in &usable {
                            ui.selectable_value(&mut app.spec.population, p.clone(), p.join(" > "));
                        }
                    });
                }).response.on_hover_text("A gate drawn on every control, for example the cells on forward and side scatter: debris has its own light and would enter the spectra.");
                theme::section(ui, "Autofluorescence");
                ui.horizontal(|ui| {
                    ui.label("library clusters");
                    ui.add(egui::DragValue::new(&mut app.spec.af_k).range(0..=12));
                });
                theme::caption(ui, "Clusters the unstained tube into typical autofluorescence spectra (0 = off). Each cell is then unmixed with its best-fitting one.");
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label("Signatures from");
                    // no wider than the panel: a wider row would widen every caption below past the panel's edge
                    super::theme::combo("sig_method").width((ui.available_width() - 4.0).clamp(140.0, 250.0)).selected_text(app.spec.sig.label()).show_ui(ui, |ui| {
                        for m in SigMethod::ALL {
                            ui.selectable_value(&mut app.spec.sig, m, m.label());
                        }
                    });
                });
                theme::caption(ui, "After building, the Crosstalk % column shows how cleanly each control unmixes; build with another method and compare.");
                if ui.add(egui::Button::new(RichText::new("Build signatures").strong()).fill(theme::accent_dim()).min_size(egui::vec2(290.0, 32.0))).clicked() {
                    app.run_busy("Building signatures…", |app| {
                        if let Err(e) = app.spectral_build() {
                            app.status = format!("Cannot build signatures: {e}");
                        }
                    });
                }
                if app.session.samples().iter().any(|s| s.acquisition_matrix().is_some()) {
                    app.sheet_button(ui, super::sheet::Work::FromFile, 0, &[]);
                }
                if app.spec.model.is_some() {
                    theme::section(ui, "Unmix");
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut app.spec.method, Method::Wls, "Weighted (WLS)");
                        ui.radio_value(&mut app.spec.method, Method::Ols, "Ordinary (OLS)");
                        ui.radio_value(&mut app.spec.method, Method::Nnls, "Non-negative (NNLS)");
                    });
                    theme::caption(ui, match app.spec.method {
                        Method::Ols => "Equal weight on every detector; biased where noise grows with brightness.",
                        Method::Wls => "Down-weights bright detectors, whose noise is larger (the usual choice).",
                        Method::Nnls => "Weighted, and no fluorochrome can come out below zero. Slower on large files.",
                    });
                    theme::caption(ui, "The method changes the unmixed values of the samples (see Last unmixing and the Unmix- channels), not the signature charts on the right: those describe the controls.");
                    let (has_lib, af_ok, f, d) = app.spec.model.as_ref().map_or((false, false, 0, 0), |m| (m.af_library.is_some(), m.af_possible(), m.f(), m.d()));
                    ui.add_enabled(af_ok, egui::Checkbox::new(&mut app.spec.use_af, "Per-cell autofluorescence"));
                    if has_lib && !af_ok {
                        ui.label(RichText::new(format!("Not available here: autofluorescence is one more unknown per cell, and {f} fluorochromes already use all {d} detectors. The unstained tube is still subtracted from every signature.")).size(11.0).color(theme::warn()));
                    }
                    ui.horizontal(|ui| {
                        if ui.small_button("All").clicked() {
                            app.spec.unmix_sel.iter_mut().for_each(|s| *s = true);
                        }
                        if ui.small_button("None").clicked() {
                            app.spec.unmix_sel.iter_mut().for_each(|s| *s = false);
                        }
                    });
                    egui::ScrollArea::vertical().id_salt("spec_unmix").max_height(150.0).show(ui, |ui| {
                        for i in 0..n {
                            let nm = app.session.samples()[i].name.clone();
                            let tag = if app.session.sample(i).unmixed { " ✔" } else { "" };
                            ui.checkbox(&mut app.spec.unmix_sel[i], format!("{nm}{tag}"));
                        }
                    });
                    if ui.add(egui::Button::new(RichText::new("Unmix selected samples").strong()).min_size(egui::vec2(290.0, 30.0))).clicked() {
                        let sel: Vec<usize> = (0..n).filter(|&i| app.spec.unmix_sel[i]).collect();
                        app.run_busy(format!("Unmixing {} sample(s)…", sel.len()), move |app| app.spectral_unmix(&sel));
                    }
                    if ui.button("Save these spectra…").on_hover_text("As a library of this instrument. Quality Control ▸ checks later runs against it.").clicked() {
                        if let Some(p) = rfd::FileDialog::new().add_filter("Spectral library", &["sfl"]).set_file_name("spectra.sfl").save_file() {
                            let out = app.run_as_user("save_spectral_library", &sf_core::json::Json::obj().with("path", sf_core::json::Json::Str(p.display().to_string())).with("overwrite", sf_core::json::Json::Bool(true)));
                            if out.is_error {
                                app.fail(out.text);
                            }
                        }
                    }
                    if ui.button("Remove unmixed channels from selected").clicked() {
                        for i in 0..n {
                            if app.spec.unmix_sel[i] {
                                app.session.clear_unmixed(i);
                            }
                        }
                        app.status = "Unmixed channels removed.".into();
                    }
                }
            });
        });
        });
        self.dock(ui, super::docks::Side::Right, 320.0, |app, ui| app.spectral_doctor(ui));
        egui::CentralPanel::default().frame(egui::Frame::none().fill(theme::bg()).inner_margin(egui::Margin::same(16.0))).show_inside(ui, |ui| {
            let mut show_plot: Option<usize> = None;
            let Some(m) = &self.spec.model else {
                let single = self.spec.roles.iter().filter(|r| matches!(r, Assign::Single(_))).count();
                let blank = self.spec.roles.iter().any(|r| matches!(r, Assign::Unstained));
                super::glance::ready(ui, "Each dye's light over all detectors, measured from its control", &[
                    (single >= 2, format!("{} assigned{}", super::glance::count_of(single, "single-stain control", "single-stain controls"), if single >= 2 { "" } else { ": at least two are needed" })),
                    (true, if blank { "An unstained control, for autofluorescence".into() } else { "No unstained control: autofluorescence is not modelled".into() }),
                ], "Build signatures");
                return;
            };
            super::theme::panel_scroll(ui, |ui| {
                ui.label(RichText::new(format!("{} signatures · {} detectors", m.f(), m.d())).strong().size(15.0));
                // ---- spectra
                let (w, h) = (ui.available_width().min(760.0), 230.0);
                let (rect, _) = ui.allocate_exact_size(egui::vec2(w, h), Sense::hover());
                super::picture::here(ui, "spectra", "Signatures over the detectors", rect);
                let p = ui.painter_at(rect);
                p.rect_filled(rect, 8.0, theme::panel_2());
                let plot = Rect::from_min_max(Pos2::new(rect.left() + 36.0, rect.top() + 12.0), Pos2::new(rect.right() - 14.0, rect.bottom() - 40.0));
                for q in 0..=4 {
                    let y = plot.bottom() - plot.height() * q as f32 / 4.0;
                    p.line_segment([Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)], Stroke::new(0.5_f32, if theme::is_dark() { Color32::from_gray(60) } else { theme::plot_axis() }));
                    p.text(Pos2::new(plot.left() - 5.0, y), Align2::RIGHT_CENTER, format!("{:.2}", q as f32 / 4.0), FontId::proportional(10.0), theme::muted());
                }
                let d = m.d();
                let xpos = |j: usize| plot.left() + plot.width() * (j as f32 + 0.5) / d as f32;
                for (j, det) in m.detectors.iter().enumerate() {
                    p.text(Pos2::new(xpos(j), plot.bottom() + 6.0), Align2::CENTER_TOP, crate::session::short_name(det), FontId::proportional(if d > 12 { 8.0 } else { 10.0 }), theme::muted());
                }
                for f in 0..m.f() {
                    let pts: Vec<Pos2> = (0..d).map(|j| Pos2::new(xpos(j), plot.bottom() - plot.height() * m.m[f * d + j].clamp(0.0, 1.05) as f32)).collect();
                    p.add(egui::Shape::line(pts, Stroke::new(2.0_f32, COLOURS[f % COLOURS.len()])));
                }
                ui.horizontal_wrapped(|ui| {
                    for (f, name) in m.fluors.iter().enumerate() {
                        let (r, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), Sense::hover());
                        ui.painter().rect_filled(r, 3.0, COLOURS[f % COLOURS.len()]);
                        ui.label(name);
                        ui.add_space(8.0);
                    }
                });
                // ---- QC
                ui.add_space(10.0);
                ui.label(RichText::new("Signature quality").strong());
                let cond = m.qc.condition;
                let verdict = if !cond.is_finite() { ("cannot be unmixed (a signature is explained by the others)", theme::GATE_RED) } else if cond > 30.0 { ("poorly conditioned: noise will be amplified", theme::warn()) } else { ("well conditioned", theme::good()) };
                ui.horizontal(|ui| {
                    ui.label(format!("condition number {}", if cond.is_finite() { format!("{cond:.2}") } else { "∞".into() }));
                    ui.label(RichText::new(verdict.0).color(verdict.1));
                });
                let bad = m.collinear(2.0);
                if !bad.is_empty() {
                    ui.label(RichText::new(format!("⚠ similar to others (collinearity ≥ 2): {}", bad.iter().map(|(f, c)| format!("{f} ({})", if c.is_finite() { format!("{c:.1}") } else { "∞".into() })).collect::<Vec<_>>().join(", "))).color(theme::warn()));
                }
                egui::Grid::new("cos").spacing([3.0, 3.0]).show(ui, |ui| {
                    ui.label("");
                    for f in &m.fluors {
                        ui.label(RichText::new(f).size(11.0).color(theme::muted()));
                    }
                    ui.label(RichText::new("collinearity").size(11.0).color(theme::muted()));
                    ui.end_row();
                    let f = m.f();
                    for a in 0..f {
                        ui.label(RichText::new(&m.fluors[a]).size(11.0).color(theme::muted()));
                        for b in 0..f {
                            let v = m.qc.cosine[a * f + b];
                            let col = if a == b { Color32::from_gray(50) } else { Color32::from_rgba_unmultiplied(214, 39, 40, (v.clamp(0.0, 1.0) * 220.0) as u8) };
                            egui::Frame::none().fill(col).rounding(4.0).inner_margin(egui::Margin::symmetric(6.0, 3.0)).show(ui, |ui| ui.label(RichText::new(format!("{v:.2}")).monospace().size(11.0)));
                        }
                        let c = m.qc.collinearity[a];
                        ui.label(RichText::new(if c.is_finite() { format!("{c:.2}") } else { "∞".into() }).monospace().size(11.0).color(if c < 2.0 { theme::good() } else { theme::warn() }));
                        ui.end_row();
                    }
                });
                ui.add_space(8.0);
                egui::Grid::new("siginfo").spacing([14.0, 3.0]).show(ui, |ui| {
                    for h in ["Fluorochrome", "Control", "Peak detector", "Positive", "Negative", "Saturated", "Crosstalk %", "Signature from"] {
                        ui.label(RichText::new(h).size(11.0).color(theme::muted()));
                    }
                    ui.end_row();
                    for i in &m.infos {
                        ui.label(&i.fluor);
                        ui.label(RichText::new(&i.sample).size(11.0));
                        ui.label(&i.peak_detector);
                        ui.label(format!("{}", i.n_pos));
                        ui.label(format!("{}", i.n_neg));
                        ui.label(format!("{}", i.n_saturated));
                        match i.crosstalk {
                            Some(c) => ui.label(RichText::new(format!("{c:.1}")).monospace().color(if c < 10.0 { theme::good() } else if c < 25.0 { theme::text() } else { theme::warn() })),
                            None => ui.label("—"),
                        }
                        .on_hover_text("Unmixing this control with the finished model: among its brightest tenth, the largest amount of any other fluorochrome as a percentage of its own. A single-stain control should show almost none; compare the signature methods by this number.");
                        ui.label(RichText::new(i.method).size(11.0).color(theme::muted()));
                        ui.end_row();
                    }
                });
                {
                    // how alike the signatures are: close to 1 means the two fluorochromes are hard to tell apart
                    let f = m.f();
                    let cos = crate::comp_wizard::cosine_rows(&m.m, f, m.d());
                    let mut pairs: Vec<(usize, usize, f64)> = (0..f).flat_map(|i| (i + 1..f).map(move |k| (i, k))).map(|(i, k)| (i, k, cos[i * f + k])).filter(|p| p.2 >= 0.9).collect();
                    pairs.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
                    ui.add_space(6.0);
                    egui::CollapsingHeader::new(format!("Signature similarity ({} pair(s) ≥ 0.90)", pairs.len())).default_open(!pairs.is_empty()).show(ui, |ui| {
                        for (i, k, c) in pairs.iter().take(8) {
                            ui.label(RichText::new(format!("{} ~ {}: {c:.3}", m.fluors[*i], m.fluors[*k])).color(if *c >= 0.98 { theme::GATE_RED } else { theme::warn() }));
                        }
                        super::comp_wizard_view::matrix_table(ui, "spec_cos", &m.fluors, &cos, 1.0, [0, 150, 200], "Cosine similarity of the signatures: values near 1 mean two fluorochromes look alike and unmixing will struggle to separate them.");
                    });
                }
                if let Some((lib, counts)) = &m.af_library {
                    ui.add_space(6.0);
                    ui.label(format!("Autofluorescence library: {} spectra from the unstained tube (cluster sizes {:?})", lib.len() / m.d(), counts));
                }
                for r in &m.rejected {
                    ui.label(RichText::new(format!("✕ {r}")).color(theme::warn()).size(12.0));
                }
                if !self.spec.log.is_empty() {
                    ui.add_space(8.0);
                    ui.label(RichText::new("Last unmixing").strong());
                    for l in &self.spec.log {
                        theme::caption(ui, l);
                    }
                    for &si in self.spec.done.iter().filter(|&&i| i < n) {
                        let nm = self.session.samples()[si].name.clone();
                        if ui.button(format!("Show unmixed plot ▸ {nm}")).on_hover_text("Opens the first two unmixed markers of this sample in the Workstation").clicked() {
                            show_plot = Some(si);
                        }
                    }
                }
            });
            if let Some(si) = show_plot {
                if let Err(e) = self.open_unmixed_plot(si, true) {
                    self.fail(e);
                }
            }
        });
    }
}

/// compare_unmixing's / spectral_unmix's name for a signature method.
pub fn sig_key(s: SigMethod) -> &'static str {
    match s {
        SigMethod::Medians => "medians",
        SigMethod::Slope => "slope",
        SigMethod::Brightest => "brightest",
        SigMethod::AfMatched => "af_matched",
    }
}

impl App {
    /// compare_unmixing's input from the control table as it stands (the tool would otherwise re-guess the roles).
    pub(super) fn spectral_compare_input(&self) -> sf_core::json::Json {
        use sf_core::json::Json;
        let controls: Vec<Json> = self.spec.roles.iter().enumerate().filter_map(|(i, r)| if let Assign::Single(l) = r { Some(Json::obj().with("sample", Json::Num(i as f64)).with("dye", Json::Str(l.clone()))) } else { None }).collect();
        let unstained = self.spec.roles.iter().position(|r| *r == Assign::Unstained).map_or(Json::Null, |i| Json::Num(i as f64));
        Json::obj().with("controls", Json::Arr(controls)).with("unstained", unstained).with("signature", Json::Str(sig_key(self.spec.sig).into()))
    }

    /// The sample the Panel diagnostics tab reads: the first that is not a control, else the first.
    pub(super) fn spectral_panel_sample(&self) -> usize {
        self.spec.roles.iter().position(|r| *r == Assign::None).unwrap_or(0)
    }

    /// The right dock: Models (compare_unmixing) and Panel diagnostics (check_panel).
    fn spectral_doctor(&mut self, ui: &mut egui::Ui) {
        egui::Frame::none().inner_margin(egui::Margin::same(12.0)).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.spec.panel_tab, false, "Models");
                ui.selectable_value(&mut self.spec.panel_tab, true, "Panel diagnostics");
            });
            ui.add_space(8.0);
            super::theme::keep_scroll(ui, egui::ScrollArea::vertical().id_salt("spec_doctor").auto_shrink([false, false]), |ui| {
                if self.spec.panel_tab {
                    self.spectral_panel_tab(ui);
                } else {
                    self.spectral_models_tab(ui);
                }
            });
        });
    }

    fn spectral_models_tab(&mut self, ui: &mut egui::Ui) {
        let singles = self.spec.roles.iter().filter(|r| matches!(r, Assign::Single(_))).count();
        let can = singles >= 2 && !self.is_busy();
        if ui.add_enabled(can, egui::Button::new("Compare models")).on_disabled_hover_text("Assign at least two single-stain controls.").clicked() {
            self.run_busy("Comparing unmixing models…", |app| {
                let input = app.spectral_compare_input();
                let out = app.run_tool("compare_unmixing", &input);
                app.status = if out.is_error { format!("Cannot compare: {}", out.text) } else { "Compared the unmixing models on the controls; nothing was changed.".into() };
            });
        }
        let Some(c) = self.spec.compare.clone() else {
            theme::caption(ui, "Unmixes every single-stain control with each model and measures how widely the dyes that are not in the tube spread around 0. Nothing is changed.");
            return;
        };
        super::App::qc_panel(ui, "Spread of absent dyes, relative to OLS", "compare_unmixing", |ui| {
            egui::Grid::new("unmix_models").num_columns(3).spacing([14.0, 4.0]).striped(true).show(ui, |ui| {
                ui.label(RichText::new("Model").color(theme::muted()));
                ui.label(RichText::new("× OLS").color(theme::muted()));
                ui.label(RichText::new("Offset").color(theme::muted()));
                ui.end_row();
                for r in &c.rows {
                    ui.horizontal(|ui| {
                        let l = ui.label(&r.label);
                        if !r.caveats.is_empty() {
                            l.on_hover_text(r.caveats.join("; "));
                            ui.label(RichText::new("⚠").color(theme::warn()));
                        }
                        if r.recommended {
                            theme::pill(ui, theme::Pill::Ok, "Recommended");
                        }
                    });
                    ui.label(format!("{:.2}", r.ratio));
                    ui.label(super::assistant_tools::fmt_val(r.offset));
                    ui.end_row();
                }
            });
            ui.add_space(4.0);
            theme::caption(ui, format!("{} control tube(s). {}", c.tubes, c.verdict));
            if !c.skipped.is_empty() {
                theme::caption(ui, format!("Not compared: {}.", c.skipped.join("; ")));
            }
        });
        if let Some((label, per)) = &c.per_dye {
            super::App::qc_panel(ui, &format!("Per dye, OLS → {label} spread"), "compare_unmixing", |ui| {
                egui::Grid::new("unmix_per_dye").num_columns(3).spacing([14.0, 2.0]).show(ui, |ui| {
                    for (dye, a, b) in per {
                        ui.label(dye);
                        ui.label(super::assistant_tools::fmt_val(*a));
                        ui.label(super::assistant_tools::fmt_val(*b));
                        ui.end_row();
                    }
                });
            });
        }
        if !c.af.is_empty() {
            super::App::qc_panel(ui, "Autofluorescence", "compare_unmixing", |ui| theme::caption(ui, c.af.trim_start_matches("Autofluorescence: ")));
        }
    }

    fn spectral_panel_tab(&mut self, ui: &mut egui::Ui) {
        let si = self.spectral_panel_sample();
        let s = self.session.sample(si);
        let chans: Vec<(String, Option<String>)> = s.base_channels().iter().map(|c| (c.clone(), self.session.marker(c))).collect();
        let m = s.comp.clone().or_else(|| s.embedded_spillover().and_then(Result::ok));
        let name = s.name.clone();
        let lib = crate::dye_library::loaded();
        let (matched, conf) = crate::panel_check::conflicts(&chans, 30, lib.as_deref());
        theme::caption(ui, format!("Sample {si} ({name})"));
        let mut go_comp = false;
        super::App::qc_panel(ui, "Dyes on this panel", "check_panel", |ui| {
            if matched.is_empty() {
                theme::caption(ui, "No channel matches a known fluorochrome.");
            }
            egui::Grid::new("panel_dyes").num_columns(3).spacing([14.0, 2.0]).striped(true).show(ui, |ui| {
                if !matched.is_empty() {
                    ui.label(RichText::new("Dye").color(theme::muted()));
                    ui.label(RichText::new("Peak").color(theme::muted()));
                    ui.label(RichText::new("Channel").color(theme::muted()));
                    ui.end_row();
                }
                for x in &matched {
                    let r = ui.label(x.dye.as_str());
                    if let Some(d) = &x.record {
                        r.on_hover_text(format!("From the dye library ({})", d.source));
                    }
                    ui.label(format!("{} nm", x.em));
                    ui.label(x.channel.as_str());
                    ui.end_row();
                }
            });
            ui.add_space(4.0);
            if conf.is_empty() {
                theme::caption(ui, "No two dyes are likely to spill into each other.");
            }
            for c in &conf {
                ui.label(RichText::new(format!("{} and {}: {}. Expect spillover between them.", c.fluor_a, c.fluor_b, c.why())).color(theme::warn()).size(12.0));
            }
            theme::caption(ui, match &lib {
                Some(l) => l.summary(),
                None => format!("Built-in dye table; {}.", crate::dye_library::where_text()),
            });
        });
        super::App::qc_panel(ui, "Measured spillover above 10%", "check_panel", |ui| match &m {
            Some(m) if m.is_identity() => theme::caption(ui, format!("The matrix ({}) is the identity: it records no spillover.", m.source)),
            Some(m) => {
                let top = crate::panel_check::measured(m, 0.10);
                if top.is_empty() {
                    theme::caption(ui, format!("No dye spills more than 10% into another detector ({}).", m.source));
                } else {
                    egui::Grid::new("panel_measured").num_columns(2).spacing([14.0, 2.0]).striped(true).show(ui, |ui| {
                        ui.label(RichText::new("From → into").color(theme::muted()));
                        ui.label(RichText::new("%").color(theme::muted()));
                        ui.end_row();
                        for (a, b, v) in top.iter().take(12) {
                            ui.label(format!("{a} → {b}"));
                            ui.label(format!("{:.1}", 100.0 * v));
                            ui.end_row();
                        }
                    });
                }
                let d = m.detectors.len();
                let q = super::assistant_comp::quality(&m.spill, d, &m.detectors);
                ui.add_space(4.0);
                if ui.link(format!("Condition number {:.1} ({}): Compensation ▸ Spillover estimate", q.condition, super::assistant_comp::condition_word(q.condition))).clicked() {
                    go_comp = true;
                }
            }
            None => theme::caption(ui, "No spillover matrix to measure against (apply compensation, or use a file with $SPILLOVER)."),
        });
        if go_comp {
            self.set_module(super::Module::Compensation);
        }
    }
}
