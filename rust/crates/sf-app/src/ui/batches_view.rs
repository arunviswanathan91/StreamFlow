//! Cross-Sample's Batches tab: the run batches the files record (instrument and acquisition date), check_batches
//! and normalize_batches on them, and compare_samples' optimal-transport distances between the samples. The tools
//! fill the reports below and the tab only reads them, so its numbers are the tools'.

use super::docks::Side;
use super::{theme, App, Module};
use crate::stats_table::pop_label;
use eframe::egui::{self, RichText};
use sf_core::json::Json;
use sf_gating::GateTree;

/// check_batches' numbers, as it printed them.
#[derive(Clone, Debug)]
pub struct BatchReport {
    pub batches: Vec<(String, Vec<usize>)>,
    pub population: String,
    pub labels: Vec<String>,
    /// `medians[channel][batch]` in data units
    pub medians: Vec<Vec<Option<f64>>>,
    /// each flag as the tool prints it ("batch Day 2 on CD4: median 812 (limit 640)")
    pub flags: Vec<String>,
    /// Cramér's V between batch and group, and the samples it was counted over
    pub cramer: Option<(f64, usize)>,
}

/// compare_samples' numbers.
#[derive(Clone, Debug)]
pub struct DistReport {
    pub samples: Vec<usize>,
    pub population: String,
    pub method: String,
    /// `dist[a * n + b]`
    pub dist: Vec<f64>,
    /// each sample's median distance to the others, and its robust z across the samples
    pub med: Vec<f64>,
    pub z: Vec<f64>,
    /// the most distant sample (index into `samples`) and the markers it differs on most
    pub top: usize,
    pub top_markers: Vec<(String, f64)>,
    pub groups: Option<GroupDist>,
}

#[derive(Clone, Debug)]
pub struct GroupDist {
    pub within: f64,
    pub between: f64,
    pub pseudo_f: f64,
    pub r2: f64,
    pub p: f64,
    pub perms: usize,
}

/// Cramér's V of two labelings of the same items: 0 when every level of one holds the other in the same mix, 1 when
/// each level of one sits in a single level of the other. None with fewer than two levels on either side.
pub fn cramers_v(a: &[usize], b: &[usize]) -> Option<f64> {
    let n = a.len();
    if n == 0 || n != b.len() {
        return None;
    }
    let (ra, cb) = (a.iter().max()? + 1, b.iter().max()? + 1);
    let mut t = vec![0.0f64; ra * cb];
    for i in 0..n {
        t[a[i] * cb + b[i]] += 1.0;
    }
    let rows: Vec<f64> = (0..ra).map(|r| (0..cb).map(|c| t[r * cb + c]).sum()).collect();
    let cols: Vec<f64> = (0..cb).map(|c| (0..ra).map(|r| t[r * cb + c]).sum()).collect();
    let k = rows.iter().filter(|x| **x > 0.0).count().min(cols.iter().filter(|x| **x > 0.0).count());
    if k < 2 {
        return None;
    }
    let mut chi2 = 0.0;
    for r in 0..ra {
        for c in 0..cb {
            let e = rows[r] * cols[c] / n as f64;
            if e > 0.0 {
                chi2 += (t[r * cb + c] - e).powi(2) / e;
            }
        }
    }
    Some((chi2 / (n as f64 * (k - 1) as f64)).sqrt().min(1.0))
}

fn fmt_p(p: f64) -> String {
    if p < 1e-4 { format!("{p:.1e}") } else { format!("{p:.4}") }
}

/// `normalize_batches`' methods: its name, the screen's, and when it fits.
const NORM_METHODS: [(&str, &str, &str); 3] = [
    ("quantile", "Quantile splines", "CytoNorm: each channel's distribution is mapped onto the batches' mean. Best with a reference control in every batch."),
    ("cluster_combat", "ComBat in similar cells", "cyCombine: similar cells of all batches are corrected together. Needs no reference control. Corrects every event, so large files take a while."),
    ("combat", "ComBat on all cells", "Only sound when every batch holds the same mix of cell types."),
];

impl App {
    /// The Stats Comparison groups of `sel` as compare_groups takes them, when at least two groups have samples.
    fn batch_groups(&self, sel: &[usize]) -> Option<Json> {
        let mut names: Vec<String> = Vec::new();
        let mut obj = Json::obj();
        for &s in sel {
            let g = self.cmp.groups.get(s).map(|g| g.trim().to_string()).unwrap_or_default();
            if !g.is_empty() && !names.contains(&g) {
                names.push(g);
            }
        }
        if names.len() < 2 {
            return None;
        }
        for g in &names {
            let m: Vec<Json> = sel.iter().filter(|&&s| self.cmp.groups.get(s).map(|x| x.trim()) == Some(g.as_str())).map(|&s| Json::Num(s as f64)).collect();
            obj = obj.with(g, Json::Arr(m));
        }
        Some(obj)
    }

    fn batch_population_json(&self) -> Json {
        Json::Arr(self.xs.bpop.iter().map(|p| Json::Str(p.clone())).collect())
    }

    fn batches_json(batches: &[(String, Vec<usize>)]) -> Json {
        let mut o = Json::obj();
        for (b, m) in batches {
            o = o.with(b, Json::Arr(m.iter().map(|&s| Json::Num(s as f64)).collect()));
        }
        o
    }

    /// "Check batches": check_batches on the run batches of the ticked samples (with the groups, for Cramér's V).
    pub(super) fn run_check_batches(&mut self) {
        let sel = self.xs_selected();
        let batches = crate::fcs_diag::run_batches(self.session.samples(), &sel);
        let mut input = Json::obj().with("batches", Self::batches_json(&batches)).with("population", self.batch_population_json());
        if let Some(g) = self.batch_groups(&sel) {
            input = input.with("groups", g);
        }
        self.run_busy("Checking batches…", move |app| {
            let out = app.run_tool("check_batches", &input);
            app.status = if out.is_error { format!("Cannot check batches: {}", out.text) } else { out.text.lines().next().unwrap_or_default().to_string() };
        });
    }

    /// "Normalise batches": normalize_batches on the same batches and population (Norm- channels next to the originals).
    pub(super) fn run_normalise_batches(&mut self) {
        let sel = self.xs_selected();
        let batches = crate::fcs_diag::run_batches(self.session.samples(), &sel);
        let m = NORM_METHODS[self.xs.norm_method].0;
        let mut input = Json::obj().with("batches", Self::batches_json(&batches)).with("population", self.batch_population_json()).with("method", Json::Str(m.into()));
        if let Some(g) = self.batch_groups(&sel).filter(|_| m != "quantile") {
            input = input.with("condition", g);
        }
        self.run_busy("Normalising batches…", move |app| {
            let out = app.run_tool("normalize_batches", &input);
            app.status = if out.is_error { format!("Cannot normalise: {}", out.text) } else { out.text.lines().next().unwrap_or_default().to_string() };
            app.xs.norm_text = Some(out.text);
        });
    }

    /// "Compare samples": compare_samples on the ticked samples, with the groups for a PERMANOVA.
    pub(super) fn run_sample_distances(&mut self) {
        let sel = self.xs_selected();
        let mut input = Json::obj().with("samples", Json::Arr(sel.iter().map(|&s| Json::Num(s as f64)).collect())).with("population", self.batch_population_json());
        if let Some(g) = self.batch_groups(&sel) {
            input = input.with("groups", g);
        }
        self.run_busy("Comparing samples…", move |app| {
            let out = app.run_tool("compare_samples", &input);
            app.status = if out.is_error { format!("Cannot compare samples: {}", out.text) } else { out.text.lines().next().unwrap_or_default().to_string() };
        });
    }

    /// Open a sample in the Workstation with the Inspector on Gate review.
    fn open_for_review(&mut self, s: usize) {
        self.set_module(Module::Workstation);
        let _ = self.open_tab(s, GateTree::ROOT);
        self.ws.review_tab = true;
        self.set_dock(Side::Right, true);
    }

    pub(super) fn batches_tab(&mut self, ui: &mut egui::Ui) {
        let sel = self.xs_selected();
        let busy = self.is_busy();
        let population = pop_label(&self.xs.bpop);
        // the population both checks run on: All Events or any population of the Matrix
        let pops: Vec<Vec<String>> = self.xs.matrix.as_ref().map(|m| m.populations.clone()).unwrap_or_default();
        let mut pick: Option<Vec<String>> = None;
        ui.horizontal(|ui| {
            ui.label("Population");
            theme::combo("xs_batch_pop").width(260.0).selected_text(population.clone()).show_ui(ui, |ui| {
                if ui.selectable_label(self.xs.bpop.is_empty(), "All Events").clicked() {
                    pick = Some(Vec::new());
                }
                for p in &pops {
                    if ui.selectable_label(*p == self.xs.bpop, pop_label(p)).clicked() {
                        pick = Some(p.clone());
                    }
                }
            });
            if pops.is_empty() {
                theme::caption(ui, "Compute lists the gated populations here.");
            }
        });
        if let Some(p) = pick {
            self.xs.bpop = p;
        }
        ui.add_space(6.0);
        let names: Vec<String> = self.session.samples().iter().map(|s| s.name.trim_end_matches(".fcs").to_string()).collect();
        let distinct = theme::distinct_names(&names);
        super::theme::keep_scroll(ui, egui::ScrollArea::vertical().id_salt("xs_batches").auto_shrink([false, false]), |ui| {
            // ---- Batch check
            let batches = crate::fcs_diag::run_batches(self.session.samples(), &sel);
            let source = if batches.len() > 1 { "check_batches" } else { "fcs_diagnostics" };
            App::qc_panel(ui, "Batch check", source, |ui| {
                match batches.len() {
                    0 => theme::caption(ui, "Tick the samples to check."),
                    1 => {
                        ui.horizontal(|ui| {
                            theme::pill(ui, theme::Pill::Ok, "One batch");
                            theme::caption(ui, format!("every tube: {}", batches[0].0));
                        });
                        ui.add_enabled(false, egui::Button::new("Normalise batches").small()).on_disabled_hover_text("Needs two or more batches (run day, plate or site)");
                    }
                    n => {
                        ui.horizontal(|ui| {
                            theme::pill(ui, theme::Pill::Warn, &format!("{n} batches"));
                            theme::caption(ui, "read from each file's instrument ($CYT) and acquisition date ($DATE)");
                        });
                        for (b, m) in &batches {
                            ui.label(RichText::new(format!("{b}: {} file(s)", m.len())).size(12.0));
                        }
                        ui.horizontal(|ui| {
                            let have = self.xs.batch.as_ref().is_some_and(|r| r.batches == batches && r.population == population);
                            if ui.add_enabled(!busy, egui::Button::new(if have { "Check again" } else { "Check batches" })).on_hover_text("check_batches: each batch's medians against the other batches' Tukey fences and its distribution distance to the others (CytoBatchFlagR)").clicked() {
                                self.run_check_batches();
                            }
                            if ui.add_enabled(!busy, egui::Button::new("Normalise batches")).on_hover_text("normalize_batches: adds Norm- channels next to the originals, which stay as they are").clicked() {
                                self.run_normalise_batches();
                            }
                            theme::combo("xs_norm_method").width(190.0).selected_text(NORM_METHODS[self.xs.norm_method].1).show_ui(ui, |ui| {
                                for (i, m) in NORM_METHODS.iter().enumerate() {
                                    if ui.selectable_label(self.xs.norm_method == i, m.1).on_hover_text(m.2).clicked() {
                                        self.xs.norm_method = i;
                                    }
                                }
                            });
                        });
                        theme::caption(ui, NORM_METHODS[self.xs.norm_method].2);
                        if self.xs.norm_method > 0 && self.batch_groups(&sel).is_none() {
                            super::qc_rule::warning(ui, "No groups are set in Stats Comparison, so a real difference between the batches is corrected away too. Set them first to protect it.");
                        }
                        match self.xs.batch.as_ref() {
                            None => theme::caption(ui, "Not checked yet."),
                            Some(r) if r.batches != batches || r.population != population => {
                                ui.label(RichText::new("The samples or the population changed since the check: check again.").size(11.5).color(theme::warn()));
                            }
                            Some(r) => self.batch_report(ui, r),
                        }
                        if let Some(t) = self.xs.norm_text.as_ref() {
                            ui.add_space(4.0);
                            for line in t.lines().take(14) {
                                ui.add(egui::Label::new(RichText::new(line).size(11.5)).wrap());
                            }
                        }
                    }
                }
            });
            // ---- Sample distances
            let r = self.xs.dist.clone();
            let title = r.as_ref().map_or("Sample distances".to_string(), |r| format!("Sample distances ({}, arcsinh units)", r.method));
            let mut review: Option<usize> = None;
            App::qc_panel(ui, &title, "compare_samples", |ui| {
                let have = r.as_ref().is_some_and(|r| r.samples == sel && r.population == population);
                ui.horizontal(|ui| {
                    if ui.add_enabled(!busy && sel.len() >= 2, egui::Button::new(if have { "Compare again" } else { "Compare samples" })).on_hover_text("compare_samples: optimal-transport distances between the samples' events on every marker at once (seeded), with a PERMANOVA when Stats Comparison has groups").on_disabled_hover_text("Tick at least two samples").clicked() {
                        self.run_sample_distances();
                    }
                    theme::caption(ui, format!("{} on {population}", if sel.len() == 1 { "1 sample".to_string() } else { format!("{} samples", sel.len()) }));
                });
                let Some(r) = r.as_ref() else {
                    theme::caption(ui, "Not compared yet. Finds a sample that stands apart (an outlier or another batch) before any gating.");
                    return;
                };
                if !have {
                    ui.label(RichText::new("The samples or the population changed since the comparison: compare again.").size(11.5).color(theme::warn()));
                    return;
                }
                let n = r.samples.len();
                let labels: Vec<String> = r.samples.iter().map(|&s| distinct[s].clone()).collect();
                let values: Vec<Vec<f64>> = (0..n).map(|a| (0..n).map(|b| if a == b { f64::NAN } else { r.dist[a * n + b] }).collect()).collect();
                let off: Vec<f64> = values.iter().flatten().copied().collect();
                let zf = crate::cross_sample::z_scores(&off);
                let z: Vec<Vec<f64>> = (0..n).map(|a| zf[a * n..(a + 1) * n].to_vec()).collect();
                let h = (48.0 + 22.0 * n as f32 + 18.0).min(460.0);
                ui.allocate_ui(egui::vec2(ui.available_width(), h), |ui| super::cross_view::heat_table(ui, "xs_dist", &labels, &labels, &values, &z, 3, true));
                if let Some(g) = &r.groups {
                    let w = ((ui.available_width() - 16.0) / 3.0 - 18.0).max(80.0);
                    ui.horizontal(|ui| {
                        App::qc_tile(ui, w, "Within groups", &format!("{:.3}", g.within), "mean distance");
                        App::qc_tile(ui, w, "Between groups", &format!("{:.3}", g.between), "mean distance");
                        App::qc_tile(ui, w, "PERMANOVA", &format!("p {}", fmt_p(g.p)), &format!("pseudo-F {:.3}, R² {:.3}, {} permutations", g.pseudo_f, g.r2, g.perms));
                    });
                } else {
                    theme::caption(ui, "Set groups in Stats Comparison to test whether they differ (PERMANOVA on these distances).");
                }
                ui.add_space(4.0);
                let top = r.top;
                let markers = r.top_markers.iter().map(|(m, v)| format!("{m} {v:.3}")).collect::<Vec<_>>().join(", ");
                let apart = r.z[top] > 3.0;
                if apart {
                    egui::Frame::none().fill(theme::warn_bg()).rounding(4.0).inner_margin(egui::Margin::symmetric(8.0, 5.0)).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(RichText::new(format!("⚠ {} differs most (robust z {:.1}), most on {markers}. Check it before reading the group difference.", labels[top], r.z[top])).size(11.5).color(theme::warn()));
                    });
                } else {
                    ui.horizontal(|ui| {
                        theme::pill(ui, theme::Pill::Ok, "No sample stands apart");
                        theme::caption(ui, format!("most distant: {}, median distance {:.3}, most on {markers}", labels[top], r.med[top]));
                    });
                }
                if ui.link(format!("{} in Workstation ▸ Gate review", labels[top])).clicked() {
                    review = Some(r.samples[top]);
                }
            });
            if let Some(s) = review {
                self.open_for_review(s);
            }
        });
    }

    fn batch_report(&self, ui: &mut egui::Ui, r: &BatchReport) {
        ui.add_space(4.0);
        egui::ScrollArea::horizontal().id_salt("batch_medians").show(ui, |ui| {
            egui::Grid::new("batch_medians_g").num_columns(1 + r.batches.len()).spacing([14.0, 3.0]).striped(true).show(ui, |ui| {
                ui.label(RichText::new("Median (data units)").size(11.5).color(theme::muted()));
                for (b, _) in &r.batches {
                    ui.label(RichText::new(b).size(11.5).color(theme::muted()));
                }
                ui.end_row();
                for (c, l) in r.labels.iter().enumerate() {
                    ui.label(RichText::new(l).size(12.0));
                    for v in &r.medians[c] {
                        ui.label(RichText::new(v.map_or("–".to_string(), super::assistant_tools::fmt_val)).monospace().size(11.5));
                    }
                    ui.end_row();
                }
            });
        });
        if r.flags.is_empty() {
            theme::pill(ui, theme::Pill::Ok, "No batch stands out");
        } else {
            egui::Frame::none().fill(theme::warn_bg()).rounding(4.0).inner_margin(egui::Margin::symmetric(8.0, 5.0)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new(format!("⚠ {} flag(s)", r.flags.len())).size(11.5).color(theme::warn()).strong());
                for f in &r.flags {
                    ui.label(RichText::new(f).size(11.5).color(theme::warn()));
                }
            });
        }
        match r.cramer {
            Some((v, m)) => {
                let tangled = v >= 0.5;
                ui.label(RichText::new(format!("Batch and group: Cramér's V {v:.2} over {m} samples{}", if tangled { ": tangled, a batch effect would look like a group difference" } else { "" })).size(12.0).color(if tangled { theme::warn() } else { theme::text() }));
            }
            None => theme::caption(ui, "Set groups in Stats Comparison to see whether the batches are tangled with them (Cramér's V)."),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::cramers_v;

    #[test]
    fn cramers_v_is_one_when_confounded_and_zero_when_balanced() {
        assert!((cramers_v(&[0, 0, 1, 1], &[0, 0, 1, 1]).unwrap() - 1.0).abs() < 1e-12);
        assert!(cramers_v(&[0, 0, 1, 1], &[0, 1, 0, 1]).unwrap().abs() < 1e-12);
        assert!(cramers_v(&[0, 0, 0], &[0, 1, 0]).is_none());
        let v = cramers_v(&[0, 0, 0, 1, 1, 1], &[0, 0, 1, 1, 1, 1]).unwrap();
        assert!(v > 0.0 && v < 1.0, "{v}");
    }
}
