//! Compensation module: view and edit a spillover matrix, apply it to a sample or to all samples.
//! Compensated detectors become `Comp-<detector>` channels on every axis list.

use super::{theme, App};
use crate::comp_auto::{detector_from_name, spillover_from_controls, Estimator};
use crate::sample::{matrix_to_csv, parse_matrix_csv, CompInfo};
use eframe::egui::{self, Color32, RichText};
use sf_core::compensation::Mode;

#[derive(Default)]
pub struct State {
    pub(super) wiz: super::comp_wizard_view::WizState,
    pub(super) sample: usize,
    /// Per sample: the detector it is a single-stain control for.
    pub(super) controls: Vec<Option<String>>,
    slope: bool,
    /// Quick compute on this population of each control (empty = all events).
    pub(super) quick_pop: Vec<String>,
    pub(super) notes: Vec<String>,
    /// The matrix being edited (not applied until the user says so).
    pub(super) matrix: Option<CompInfo>,
    pub(super) for_sample: Option<usize>,
    non_negative: bool,
    /// Residual correlation of the matrix in the editor on the chosen sample, and the matrix/sample it was made for.
    pub residual: Option<(u64, Result<crate::comp_check::Residual, String>)>,
    /// Before/after picture: the two detectors, and the two textures with the key they were made for.
    pub prev_x: String,
    pub prev_y: String,
    prev_tex: Option<(u64, egui::TextureHandle, egui::TextureHandle)>,
    /// What the last compute_compensation measured (the panels under the editor read it).
    pub(crate) report: Option<super::assistant_comp::CompReport>,
    /// The method the "Compute from the controls" button passes (index into comp_panels::METHODS).
    pub(super) method: usize,
}

/// Fluorescence detectors of a sample: area channels that are not scatter, time or already compensated.
pub(super) fn fluor_detectors(channels: &[String]) -> Vec<String> {
    detectors_of(channels)
}

fn detectors_of(channels: &[String]) -> Vec<String> {
    channels
        .iter()
        .filter(|c| {
            let u = sf_core::paramclass::upper_name(c);
            // already compensated / unmixed channels are not detectors to compensate (ALTRA-2)
            u.ends_with("-A") && !u.contains("FSC") && !u.contains("SSC") && !u.contains("TIME") && !crate::sample::is_precompensated_name(c)
        })
        .cloned()
        .collect()
}

impl App {
    /// Compute the matrix from the samples marked as single-stain controls (the "Compute matrix" button).
    pub fn compensation_from_controls(&mut self) -> bool {
        let n = self.session.samples().len();
        if n == 0 {
            return false;
        }
        let dets = detectors_of(self.session.sample(0).base_channels());
        if self.comp.controls.len() != n {
            self.comp.controls = (0..n).map(|i| detector_from_name(&self.session.samples()[i].name, &dets)).collect();
        }
        let controls: Vec<(usize, String)> = (0..n).filter_map(|i| self.comp.controls[i].clone().map(|d| (i, d))).collect();
        // on a population of each control when one is chosen (cells, not debris, on both sides of the estimate)
        let path = self.comp.quick_pop.clone();
        let mut gated: Vec<Option<crate::sample::LoadedSample>> = Vec::with_capacity(n);
        for i in 0..n {
            gated.push(if controls.iter().any(|(c, _)| *c == i) {
                match self.population_copy(i, &path) {
                    Ok(g) => g,
                    Err(e) => {
                        self.fail(format!("Cannot compute: {e}"));
                        return false;
                    }
                }
            } else {
                None
            });
        }
        let refs: Vec<&crate::sample::LoadedSample> = (0..n).map(|i| gated[i].as_ref().unwrap_or_else(|| self.session.sample(i))).collect();
        let est = if self.comp.slope { Estimator::Slope } else { Estimator::Medians };
        match spillover_from_controls(&refs, &controls, &dets, est) {
            Ok(r) => {
                self.status = format!("Computed a {0}×{0} matrix from {1} control(s); review it, then apply.", dets.len(), controls.len());
                self.comp.notes = r.notes;
                self.comp.matrix = Some(r.matrix);
                self.comp.for_sample = Some(self.comp.sample);
                true
            }
            Err(e) => {
                self.fail(format!("Cannot compute: {e}"));
                false
            }
        }
    }

    /// What a sample starts from: its applied matrix, else the one embedded in the file, else identity.
    fn starting_matrix(&self, si: usize) -> CompInfo {
        let s = self.session.sample(si);
        if let Some(c) = &s.comp {
            return c.clone();
        }
        if let Some(Ok(c)) = s.embedded_spillover() {
            return c;
        }
        CompInfo::identity(detectors_of(s.base_channels()))
    }

    pub(super) fn compensation(&mut self, ui: &mut egui::Ui) {
        let n = self.session.samples().len();
        if n == 0 {
            ui.centered_and_justified(|ui| ui.label(RichText::new("Load samples first (File ▸ Load FCS…).").color(theme::muted())));
            return;
        }
        if self.comp.sample >= n {
            self.comp.sample = 0;
            self.comp.matrix = None;
        }
        if self.comp.matrix.is_none() || self.comp.for_sample != Some(self.comp.sample) {
            self.comp.matrix = Some(self.starting_matrix(self.comp.sample));
            self.comp.for_sample = Some(self.comp.sample);
        }
        let si = self.comp.sample;
        self.dock(ui, super::docks::Side::Left, 290.0, |app, ui| {
            egui::Frame::none().inner_margin(egui::Margin::same(14.0)).show(ui, |ui| {
            super::theme::panel_scroll(ui, |ui| {
                ui.label(RichText::new("Compensation").strong().size(16.0));
                theme::caption(ui, "Spillover matrix: row i = how much of detector i's signal appears in each detector. Corrected = measured × inverse(matrix).");
                theme::section(ui, "Sample");
                let mut pick = si;
                let name = app.session.samples()[si].name.clone();
                super::theme::combo("comp_sample").width(240.0).selected_text(name).show_ui(ui, |ui| {
                    for i in 0..n {
                        let nm = app.session.samples()[i].name.clone();
                        ui.selectable_value(&mut pick, i, nm);
                    }
                });
                if pick != si {
                    app.comp.sample = pick;
                    return;
                }
                let applied = app.session.sample(si).comp.clone();
                match &applied {
                    Some(c) => {
                        ui.label(RichText::new(format!("✔ Applied ({}): {} detectors", c.source, c.detectors.len())).color(theme::good()));
                        if c.is_identity() {
                            theme::caption(ui, "This matrix is the identity, so Comp- channels equal the raw ones.");
                        }
                    }
                    None => {
                        theme::pill(ui, theme::Pill::Warn, "⚠ Not compensated");
                    }
                }
                theme::section(ui, "Matrix source");
                if ui.button("Use the matrix embedded in the file").on_hover_text("$SPILLOVER keyword").clicked() {
                    match app.session.sample(si).embedded_spillover() {
                        Some(Ok(c)) => app.comp.matrix = Some(c),
                        Some(Err(e)) => app.status = format!("The embedded matrix is unusable: {e}"),
                        None => app.status = "This file has no embedded spillover matrix.".into(),
                    }
                }
                if ui.button("Reset to identity").clicked() {
                    let det = app.comp.matrix.as_ref().map(|m| m.detectors.clone()).unwrap_or_default();
                    app.comp.matrix = Some(CompInfo::identity(det));
                }
                if ui.button("Import matrix (CSV / TSV)…").clicked() {
                    if let Some(p) = rfd::FileDialog::new().add_filter("Matrix", &["csv", "tsv", "txt"]).pick_file() {
                        match std::fs::read_to_string(&p).map_err(|e| e.to_string()).and_then(|t| parse_matrix_csv(&t)) {
                            Ok(m) => {
                                app.status = format!("Imported a {0}×{0} matrix from {1}", m.detectors.len(), p.display());
                                app.comp.matrix = Some(m);
                            }
                            Err(e) => app.status = format!("Could not import: {e}"),
                        }
                    }
                }
                if ui.button("Export matrix (CSV)…").clicked() {
                    if let (Some(m), Some(p)) = (&app.comp.matrix, rfd::FileDialog::new().add_filter("CSV", &["csv"]).set_file_name("spillover.csv").save_file()) {
                        app.status = match std::fs::write(&p, matrix_to_csv(m)) {
                            Ok(()) => format!("Saved {}", p.display()),
                            Err(e) => format!("Could not save: {e}"),
                        };
                    }
                }
                if ui.add(egui::Button::new(RichText::new("Compensation wizard…").strong()).fill(theme::accent_dim()).min_size(egui::vec2(240.0, 30.0))).on_hover_text("Assign single-stain and unstained controls, mark negative and positive events, calculate with a chosen method and check the quality").clicked() {
                    app.open_comp_wizard();
                }
                egui::CollapsingHeader::new("Quick compute from controls").default_open(false).show(ui, |ui| {
                    let dets = detectors_of(app.session.sample(0).base_channels());
                    if app.comp.controls.len() != n {
                        app.comp.controls = (0..n).map(|i| detector_from_name(&app.session.samples()[i].name, &dets)).collect();
                    }
                    theme::caption(ui, "Mark which samples are single-stain controls and for which detector. Each control gives one row of the matrix.");
                    egui::ScrollArea::vertical().id_salt("comp_ctrl").max_height(180.0).show(ui, |ui| {
                        for i in 0..n {
                            let nm = app.session.samples()[i].name.clone();
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(nm.trim_end_matches(".fcs")).size(11.5));
                            });
                            let cur = app.comp.controls[i].clone().unwrap_or_else(|| "—".into());
                            super::theme::combo(("ctrl", i)).width(190.0).selected_text(cur).show_ui(ui, |ui| {
                                if ui.selectable_label(app.comp.controls[i].is_none(), "—").clicked() {
                                    app.comp.controls[i] = None;
                                }
                                let q = super::theme::param_search(ui, ("ctrl", i), dets.len(), true);
                                for d in dets.iter().filter(|d| super::theme::param_matches(&q, &[d.as_str()])) {
                                    if ui.selectable_label(app.comp.controls[i].as_deref() == Some(d.as_str()), d).clicked() {
                                        app.comp.controls[i] = Some(d.clone());
                                    }
                                }
                            });
                        }
                    });
                    // the populations every control has (drawn once and applied to all samples, e.g. a scatter gate)
                    let ctrl_idx: Vec<usize> = (0..n).filter(|&i| app.comp.controls[i].is_some()).collect();
                    let first = ctrl_idx.first().copied().unwrap_or(0);
                    let paths: Vec<Vec<String>> = {
                        let t = app.session.tree(first);
                        t.self_and_descendants(sf_gating::GateTree::ROOT).unwrap_or_default().into_iter().filter(|&k| k != sf_gating::GateTree::ROOT).filter_map(|k| t.path(k).ok()).collect()
                    };
                    let usable: Vec<Vec<String>> = paths.into_iter().filter(|p| { let r: Vec<&str> = p.iter().map(String::as_str).collect(); ctrl_idx.iter().all(|&i| app.session.tree(i).find(&r).is_some()) }).collect();
                    if !app.comp.quick_pop.is_empty() && !usable.contains(&app.comp.quick_pop) {
                        app.comp.quick_pop.clear();
                    }
                    ui.horizontal(|ui| {
                        ui.label("Compute on");
                        let cur = if app.comp.quick_pop.is_empty() { "All events".to_string() } else { app.comp.quick_pop.join(" > ") };
                        super::theme::combo("comp_quick_pop").width(170.0).selected_text(cur).show_ui(ui, |ui| {
                            if ui.selectable_label(app.comp.quick_pop.is_empty(), "All events").clicked() {
                                app.comp.quick_pop.clear();
                            }
                            for p in &usable {
                                if ui.selectable_label(app.comp.quick_pop == *p, p.join(" > ")).clicked() {
                                    app.comp.quick_pop = p.clone();
                                }
                            }
                        });
                    });
                    if app.comp.quick_pop.is_empty() {
                        theme::caption(ui, "Tip: gate the cells (FSC-A × SSC-A) on one control, apply it to all samples and compute on it: debris counted as negatives inflates the spillover.");
                    }
                    ui.radio_value(&mut app.comp.slope, false, Estimator::Medians.label());
                    ui.radio_value(&mut app.comp.slope, true, Estimator::Slope.label());
                    if ui.add(egui::Button::new("Compute matrix").min_size(egui::vec2(240.0, 26.0))).clicked() {
                        app.run_busy("Computing the spillover matrix…", |app| { app.compensation_from_controls(); });
                    }
                    for note in &app.comp.notes {
                        theme::caption(ui, note);
                    }
                });
                let cells = app.session.selected.filter(|(s, _)| *s == si).and_then(|(s, n)| app.session.tree(s).path(n).ok()).unwrap_or_default();
                for w in [super::sheet::Work::References, super::sheet::Work::Spill] {
                    app.sheet_button(ui, w, si, &cells);
                }
                theme::section(ui, "Method");
                ui.radio_value(&mut app.comp.non_negative, false, "Standard (matrix inverse)");
                ui.radio_value(&mut app.comp.non_negative, true, "Non-negative least squares");
                theme::caption(ui, "Non-negative never produces values below zero, but is a different estimator from FlowJo's.");
                theme::section(ui, "Apply");
                let mode = if app.comp.non_negative { Mode::NonNegative } else { Mode::Standard };
                if ui.add(egui::Button::new(RichText::new("Apply to this sample").strong()).fill(theme::accent_dim()).min_size(egui::vec2(240.0, 30.0))).clicked() {
                    if let Some(m) = app.comp.matrix.clone() {
                        let failed = app.session.compensate(&[si], &m, mode);
                        app.status = match failed.first() {
                            None => format!("Compensated {}: new channels Comp-… are available on every axis. Undo takes it back.", app.session.samples()[si].name),
                            Some(e) => format!("Not applied: {e}"),
                        };
                    }
                }
                if ui.add(egui::Button::new("Apply to all samples").min_size(egui::vec2(240.0, 28.0))).clicked() {
                    if let Some(m) = app.comp.matrix.clone() {
                        app.run_busy(format!("Compensating {n} samples…"), move |app| {
                            let failed = app.session.set_compensation_all(&m, mode);
                            app.status = if failed.is_empty() { format!("Compensated all {n} samples.") } else { format!("Compensated {} of {n}; {} could not be: {}", n - failed.len(), failed.len(), failed.join(" | ")) };
                        });
                    }
                }
                if ui.add_enabled(applied.is_some(), egui::Button::new("Remove compensation").min_size(egui::vec2(240.0, 28.0))).clicked() {
                    app.session.uncompensate(&[si]);
                    app.status = "Compensation removed. Undo brings it back.".into();
                }
            });
        });
        });
        self.dock(ui, super::docks::Side::Right, 300.0, |app, ui| app.comp_applied_dock(ui, si));
        egui::CentralPanel::default().frame(egui::Frame::none().fill(theme::bg()).inner_margin(egui::Margin::same(16.0))).show_inside(ui, |ui| {
            self.comp_check_panel(ui, si);
            // the editor takes the height it needs (up to about half the screen, then it scrolls); the panels below
            // fill the rest
            let editor_h = (ui.available_height() * 0.5).max(160.0);
            self.comp_matrix_editor(ui, editor_h);
            ui.add_space(10.0);
            super::theme::keep_scroll(ui, egui::ScrollArea::vertical().id_salt("comp_panels").auto_shrink([false, false]), |ui| self.comp_panels(ui));
        });
    }

    fn comp_matrix_editor(&mut self, ui: &mut egui::Ui, max_h: f32) {
        {
            let Some(m) = self.comp.matrix.as_mut() else { return };
            let k = m.detectors.len();
            if k == 0 {
                ui.label(RichText::new("This sample has no fluorescence detectors to compensate.").color(theme::muted()));
                return;
            }
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(format!("Spillover matrix  ({k} × {k})")).strong());
                theme::caption(ui, "values in percent · diagonal fixed at 100%");
            });
            ui.add_space(6.0);
            egui::ScrollArea::both().max_height(max_h).auto_shrink([false, true]).show(ui, |ui| {
                egui::Grid::new("comp_grid").spacing([4.0, 4.0]).min_col_width(64.0).show(ui, |ui| {
                    ui.label("");
                    for d in &m.detectors {
                        ui.label(RichText::new(d.trim_end_matches("-A")).size(11.0).color(theme::muted()));
                    }
                    ui.end_row();
                    for i in 0..k {
                        ui.label(RichText::new(m.detectors[i].trim_end_matches("-A")).size(11.0).color(theme::muted()));
                        for j in 0..k {
                            let idx = i * k + j;
                            if i == j {
                                ui.add_sized([64.0, 24.0], egui::Label::new(RichText::new("100").monospace().color(theme::muted())));
                                continue;
                            }
                            let mut pct = m.spill[idx] * 100.0;
                            // heat: stronger cyan with larger spillover
                            let heat = (pct.abs() / 40.0).clamp(0.0, 1.0) as f32;
                            let bg = Color32::from_rgba_unmultiplied(0, 180, 216, (heat * 140.0) as u8);
                            let r = egui::Frame::none().fill(bg).rounding(4.0).show(ui, |ui| ui.add_sized([64.0, 22.0], egui::DragValue::new(&mut pct).speed(0.05).range(-50.0..=200.0).fixed_decimals(2))).inner;
                            if r.changed() {
                                m.spill[idx] = pct / 100.0;
                                m.source = "edited".into();
                            }
                        }
                        ui.end_row();
                    }
                });
            });
        }
    }
}

impl App {
    /// The key of the matrix in the editor on a sample (a residual or picture made for another key is out of date).
    pub fn comp_check_key(&self, si: usize) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        if let Some(m) = &self.comp.matrix {
            (&m.detectors, m.spill.iter().map(|v| v.to_bits()).collect::<Vec<_>>()).hash(&mut h);
        }
        (si, self.comp.non_negative).hash(&mut h);
        h.finish()
    }

    /// Run the residual correlation of the matrix in the editor on the chosen sample.
    pub fn comp_run_residual(&mut self, si: usize) {
        let Some(m) = self.comp.matrix.clone() else { return };
        let mode = if self.comp.non_negative { Mode::NonNegative } else { Mode::Standard };
        let r = crate::comp_check::residual(self.session.sample(si), &m, mode, crate::comp_check::RESIDUAL_THRESHOLD);
        self.comp.residual = Some((self.comp_check_key(si), r));
    }

    /// Under the matrix: the residual check and the before/after picture, both of the matrix AS EDITED.
    fn comp_check_panel(&mut self, ui: &mut egui::Ui, si: usize) {
        let Some(m) = self.comp.matrix.clone() else { return };
        if m.detectors.len() < 2 {
            return;
        }
        let key = self.comp_check_key(si);
        let mode = if self.comp.non_negative { Mode::NonNegative } else { Mode::Standard };
        if !m.detectors.contains(&self.comp.prev_x) {
            self.comp.prev_x = m.detectors[0].clone();
        }
        if !m.detectors.contains(&self.comp.prev_y) {
            self.comp.prev_y = m.detectors[1].clone();
        }
        let sname = self.session.samples()[si].name.clone();
        self.dock(ui, super::docks::Side::Bottom, 290.0, |app, ui| {
            // scrolls when the panel is shorter than the pictures and their caption
            super::theme::keep_scroll(ui, egui::ScrollArea::vertical().id_salt("comp_check").auto_shrink([false, false]), |ui| egui::Frame::none().inner_margin(egui::Margin::same(10.0)).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Check this matrix").strong());
                theme::caption(ui, format!("as it is in the editor (applied or not), on {sname}"));
            });
            ui.columns(2, |cols| {
                // ---- residual correlation
                let ui = &mut cols[0];
                if ui.button("Residual correlation").on_hover_text("Pearson r between every pair of compensated channels").clicked() {
                    app.comp_run_residual(si);
                }
                theme::caption(ui, "On a single-stain control, good compensation leaves no correlation: |r| > 0.2 is flagged, r > 0 = spill left (under), r < 0 = too much removed (over). In a stained sample, co-expressed markers also correlate, so check a flag on the single-stain control.");
                match &app.comp.residual {
                    None => {}
                    Some((k, _)) if *k != key => {
                        ui.label(RichText::new("The matrix or sample changed: run it again.").size(11.0).color(theme::warn()));
                    }
                    Some((_, Err(e))) => {
                        ui.label(RichText::new(e).color(theme::warn()));
                    }
                    Some((_, Ok(r))) => {
                        if r.flagged.is_empty() {
                            ui.label(RichText::new(format!("✔ No pair above |r| {} ({} events).", crate::comp_check::RESIDUAL_THRESHOLD, r.n)).color(theme::good()));
                        } else {
                            egui::ScrollArea::vertical().id_salt("resid").max_height(150.0).show(ui, |ui| {
                                for f in &r.flagged {
                                    ui.label(RichText::new(format!("{} ↔ {}   r {:+.2}   {}", r.detectors[f.a], r.detectors[f.b], f.r, f.verdict())).monospace().size(11.0).color(if f.r > 0.0 { theme::warn() } else { theme::GATE_RED }));
                                }
                            });
                        }
                    }
                }
                // ---- before / after
                let ui = &mut cols[1];
                // pictures and pickers share the column's width (two side by side, at most 180 px each)
                let px = ((ui.available_width() - ui.spacing().item_spacing.x) / 2.0).clamp(60.0, 180.0);
                // the two pickers side by side ("X vs Y"), or one above the other in a narrow column
                let side = ui.available_width() >= 180.0;
                let pick_w = if side { ((ui.available_width() - 60.0) / 2.0).clamp(36.0, 110.0) } else { (ui.available_width() - 24.0).clamp(36.0, 110.0) };
                let mut pickers = |ui: &mut egui::Ui| {
                    for (id, which) in [("prev_x", true), ("prev_y", false)] {
                        let cur = if which { app.comp.prev_x.clone() } else { app.comp.prev_y.clone() };
                        let mut pick = cur.clone();
                        super::theme::combo(id).width(pick_w).selected_text(&pick).show_ui(ui, |ui| {
                            for d in &m.detectors {
                                ui.selectable_value(&mut pick, d.clone(), d);
                            }
                        });
                        if pick != cur {
                            if which { app.comp.prev_x = pick } else { app.comp.prev_y = pick }
                        }
                        if which {
                            ui.label("vs");
                        }
                    }
                };
                if side {
                    ui.horizontal(|ui| pickers(ui));
                } else {
                    ui.vertical(|ui| pickers(ui));
                }
                let pkey = {
                    use std::hash::{Hash, Hasher};
                    let mut h = std::collections::hash_map::DefaultHasher::new();
                    (key, &app.comp.prev_x, &app.comp.prev_y).hash(&mut h);
                    h.finish()
                };
                if app.comp.prev_tex.as_ref().map(|t| t.0) != Some(pkey) {
                    match crate::comp_check::preview(app.session.sample(si), &m, mode, &app.comp.prev_x, &app.comp.prev_y, 20_000) {
                        Ok((raw, comp)) => {
                            let (a, b) = before_after_images(&raw, &comp, 180);
                            let ctx = ui.ctx().clone();
                            let ta = super::picture::texture(&ctx, "comp_before", a, egui::TextureOptions::NEAREST);
                            let tb = super::picture::texture(&ctx, "comp_after", b, egui::TextureOptions::NEAREST);
                            app.comp.prev_tex = Some((pkey, ta, tb));
                        }
                        Err(e) => {
                            ui.label(RichText::new(e).color(theme::warn()));
                            return;
                        }
                    }
                }
                if let Some((_, ta, tb)) = &app.comp.prev_tex {
                    ui.horizontal(|ui| {
                        for (t, title) in [(ta, "before"), (tb, "after (this matrix)")] {
                            ui.vertical(|ui| {
                                ui.set_max_width(px);
                                ui.add(egui::Label::new(RichText::new(title).size(11.0).color(theme::muted())).truncate());
                                let (rect, _) = ui.allocate_exact_size(egui::vec2(px, px), egui::Sense::hover());
                                super::picture::here(ui, format!("comp {}", rect.left() as i32), "Compensation", rect);
                                ui.painter().rect_filled(rect, 0.0, Color32::WHITE);
                                ui.painter().image(t.id(), rect, egui::Rect::from_min_max(egui::Pos2::ZERO, egui::Pos2::new(1.0, 1.0)), Color32::WHITE);
                                ui.painter().rect_stroke(rect, 0.0, egui::Stroke::new(1.0_f32, Color32::from_gray(150)));
                            });
                        }
                    });
                    theme::caption(ui, format!("{} → , {} ↑, logicle scale, same axes in both", app.comp.prev_x, app.comp.prev_y));
                }
            });
        }));
        });
    }
}

/// The before/after pictures: both on the standard logicle, on ONE shared range (so a population that moves, moves),
/// drawn with the app's usual pseudocolour density.
pub(crate) fn before_after_images(raw: &[(f64, f64)], comp: &[(f64, f64)], px: usize) -> (egui::ColorImage, egui::ColorImage) {
    use crate::embed::FeatureTransform;
    let tf = |p: &(f64, f64)| (FeatureTransform::Logicle.apply(p.0), FeatureTransform::Logicle.apply(p.1));
    let (a, b): (Vec<(f64, f64)>, Vec<(f64, f64)>) = (raw.iter().map(tf).collect(), comp.iter().map(tf).collect());
    let both = || a.iter().chain(b.iter());
    let xs: Vec<f64> = both().map(|p| p.0).filter(|v| v.is_finite()).collect();
    let ys: Vec<f64> = both().map(|p| p.1).filter(|v| v.is_finite()).collect();
    let pad = |lo: f64, hi: f64| {
        let s = (hi - lo).max(1e-6) * 0.05;
        (lo - s, hi + s)
    };
    let (x0, x1) = pad(sf_core::stats::percentile(&xs, 0.2), sf_core::stats::percentile(&xs, 99.8));
    let (y0, y1) = pad(sf_core::stats::percentile(&ys, 0.2), sf_core::stats::percentile(&ys, 99.8));
    let range = crate::density::Range { x0, x1, y0, y1 };
    let img = |pts: &[(f64, f64)]| {
        let grid = crate::density::bin(pts.iter().copied(), range, px, px);
        let pixels = crate::density::render(&grid).into_iter().map(|p| Color32::from_rgba_unmultiplied(p[0], p[1], p[2], p[3])).collect();
        egui::ColorImage { size: [px, px], pixels }
    };
    (img(&a), img(&b))
}

impl State {
    /// Put a calculated matrix in the editor (not applied until the user presses Apply).
    pub(super) fn use_matrix(&mut self, m: CompInfo, notes: Vec<String>) {
        self.matrix = Some(m);
        self.notes = notes;
    }

    /// The matrix currently being edited (tests).
    #[cfg(test)]
    pub fn matrix_for_test(&self) -> Option<CompInfo> {
        self.matrix.clone()
    }
}
