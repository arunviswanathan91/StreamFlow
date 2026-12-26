//! Stats Comparison's differential questions (plan fuse step 5): which question is asked, the design (the unit,
//! pairing by subject, covariates from FCS keywords), and one results panel per question. Each panel reads the report
//! its tool fills while it prints its answer (compare_clusters_mixed, compare_hyperspheres, differential_state,
//! conditional_markers, compare_composition), so the numbers on screen are the tool's. The first question is the
//! module's own comparison (compare_groups), left as it was.

use super::analysis_view::{plot_area, Frame};
use super::{theme, App};
use eframe::egui::{self, Align2, FontId, Pos2, RichText};
use sf_core::json::Json;
use sf_gating::GateTree;

/// (question, what answers it, the tool).
pub const QUESTIONS: [(&str, &str, &str); 6] = [
    ("Is one statistic different?", "Mann-Whitney U, Welch t, effect sizes", "compare_groups"),
    ("Abundance per cluster", "MASC mixed model, odds ratio per cluster", "compare_clusters_mixed"),
    ("Abundance without clusters", "hyperspheres, spatial FDR", "compare_hyperspheres"),
    ("Marker state in clusters", "diffcyt-DS, moderated t", "differential_state"),
    ("Which markers separate the groups", "CytoGLMM, each marker given the others", "conditional_markers"),
    ("Composition of the parent", "log-ratios, count model, PERMANOVA", "compare_composition"),
];

pub fn fmt_p(p: f64) -> String {
    if !p.is_finite() {
        "-".into()
    } else if p < 1e-4 {
        format!("{p:.1e}")
    } else {
        format!("{p:.4}")
    }
}

/// The last answer of each differential tool, as the tool printed it.
#[derive(Default)]
pub struct Reports {
    pub masc: Option<MascReport>,
    pub hyper: Option<HyperReport>,
    pub ds: Option<DsReport>,
    pub cg: Option<CgReport>,
    pub composition: Option<CompositionReport>,
}

#[derive(Clone)]
pub struct MascRow {
    pub cluster: String,
    pub pct_ref: f64,
    pub pct_other: f64,
    pub or: f64,
    pub lo: f64,
    pub hi: f64,
    pub sigma: f64,
    pub p: f64,
    pub q: f64,
    pub converged: bool,
}

#[derive(Clone)]
pub struct MascReport {
    pub reference: String,
    pub other: String,
    pub by_subject: bool,
    pub units: usize,
    pub samples: usize,
    /// Smallest p first, as printed.
    pub rows: Vec<MascRow>,
    pub failed: Vec<String>,
}

#[derive(Clone)]
pub struct HyperTop {
    pub logfc: f64,
    pub p: f64,
    pub q: f64,
    pub mean_events: f64,
    pub at: Vec<f64>,
}

#[derive(Clone)]
pub struct HyperReport {
    pub reference: String,
    pub other: String,
    pub alpha: f64,
    pub drawn: usize,
    pub tested: usize,
    pub up: usize,
    pub down: usize,
    pub untestable: usize,
    /// (cluster, tested, up, down) when there are clusters.
    pub by_cluster: Vec<(String, usize, usize, usize)>,
    /// Every tested hypersphere: (log fold change, p, spatial q).
    pub points: Vec<(f64, f64, f64)>,
    pub markers: Vec<String>,
    pub top: Vec<HyperTop>,
}

#[derive(Clone)]
pub struct DsRow {
    pub cluster: String,
    pub marker: String,
    pub mean_ref: f64,
    pub mean_other: f64,
    pub estimate: f64,
    pub t: f64,
    pub p: f64,
    pub q: f64,
}

#[derive(Clone)]
pub struct DsReport {
    pub reference: String,
    pub other: String,
    pub alpha: f64,
    /// Every tested cluster x marker row, smallest q first; the tool prints the first `top`.
    pub rows: Vec<DsRow>,
    pub top: usize,
    pub skipped: usize,
    /// A tested marker was one the clusters were made from.
    pub type_markers: bool,
}

#[derive(Clone)]
pub struct CgRow {
    pub marker: String,
    pub beta: f64,
    pub lo: f64,
    pub hi: f64,
    pub p: f64,
    pub q: f64,
}

#[derive(Clone)]
pub struct CgReport {
    pub population: String,
    pub reference: String,
    pub other: String,
    pub alpha: f64,
    pub cells: usize,
    pub subjects: usize,
    /// Smallest p first, as printed.
    pub rows: Vec<CgRow>,
}

#[derive(Clone)]
pub struct CompositionRow {
    pub name: String,
    /// Mean % of the parent per group, in the order of `groups`.
    pub means: Vec<f64>,
    pub clr_p: f64,
    pub clr_q: f64,
    /// The count model's (estimate, p, q), or why the part was not tested; None with more than two groups.
    pub model: Option<Result<(f64, f64, f64), String>>,
}

#[derive(Clone)]
pub struct CompositionReport {
    pub parent: String,
    pub groups: Vec<String>,
    pub rows: Vec<CompositionRow>,
    /// (pseudo-F, R², p).
    pub permanova: (f64, f64, f64),
    pub dispersion_p: Option<f64>,
    pub kernel_p: Option<f64>,
    pub dm_p: Option<f64>,
}

impl App {
    /// The named groups in the order they first appear, with their samples.
    pub(super) fn diff_groups(&self) -> Vec<(String, Vec<usize>)> {
        let mut out: Vec<(String, Vec<usize>)> = Vec::new();
        for (si, g) in self.cmp.groups.iter().enumerate() {
            let g = g.trim();
            if g.is_empty() {
                continue;
            }
            match out.iter_mut().find(|(n, _)| n == g) {
                Some(e) => e.1.push(si),
                None => out.push((g.to_string(), vec![si])),
            }
        }
        out
    }

    fn kw_value(&self, si: usize, kw: &str) -> Option<String> {
        self.fact(si, kw)
    }

    /// FCS keywords whose value differs between the loaded samples: the candidates for a subject or a covariate.
    pub(super) fn diff_keywords(&self) -> Vec<String> {
        let n = self.session.samples().len();
        let mut out: Vec<String> = Vec::new();
        if n < 2 {
            return out;
        }
        for (k, _) in &self.session.sample(0).keywords {
            let up = k.to_ascii_uppercase();
            if up.starts_with('$') || up.starts_with("P") && up[1..].chars().next().is_some_and(|c| c.is_ascii_digit()) || out.iter().any(|o| o.eq_ignore_ascii_case(k)) {
                continue;
            }
            let vals: Vec<Option<String>> = (0..n).map(|si| self.kw_value(si, k)).collect();
            if vals.iter().all(Option::is_some) && vals.iter().any(|v| *v != vals[0]) {
                out.push(k.clone());
            }
        }
        out.sort();
        out
    }

    /// Why question `q` cannot run on what is loaded now, or None.
    pub(super) fn diff_blocked(&self, q: usize) -> Option<String> {
        match q {
            1 | 3 if self.disc.clus.is_none() => Some("needs clusters: run Clustering on the samples of both groups first".into()),
            2 if self.disc.input.is_none() => Some("needs pooled events: run Dim. Reduction or Clustering first".into()),
            5 => {
                let tree = self.session.tree(0);
                let refs: Vec<&str> = self.cmp.restrict.iter().map(String::as_str).collect();
                let node = if refs.is_empty() { Some(GateTree::ROOT) } else { tree.find(&refs) };
                let kids = node.and_then(|n| tree.children(n).ok()).map_or(0, |c| c.len());
                (kids < 2).then(|| format!("{} has fewer than two child populations: pick a parent with its parts gated", if refs.is_empty() { "All events".to_string() } else { self.cmp.restrict.join(" ▸ ") }))
            }
            _ => None,
        }
    }

    /// The tool input for question `q` from the groups, the population and the design on screen.
    pub(super) fn diff_input(&self, q: usize) -> Result<Json, String> {
        let groups = self.diff_groups();
        if groups.len() != 2 {
            return Err(format!("this question compares exactly two groups (the first is the reference); {} named", groups.len()));
        }
        // a list, so that the first group stays the reference: the names of an object come in alphabetical order
        let g = Json::Arr(groups.iter().map(|(name, m)| Json::obj().with("name", Json::Str(name.clone())).with("samples", Json::Arr(m.iter().map(|&s| Json::num(s as f64)).collect()))).collect());
        let samples: Vec<usize> = groups.iter().flat_map(|(_, m)| m.iter().copied()).collect();
        let name = |s: usize| self.session.sample(s).name.clone();
        let mut input = Json::obj().with("groups", g);
        let kw = self.cmp.subject_kw.trim();
        let subjects = if kw.is_empty() {
            None
        } else {
            let mut m = Json::obj();
            for &s in &samples {
                m = m.with(&s.to_string(), Json::Str(self.kw_value(s, kw).ok_or(format!("{} has no {kw} keyword", name(s)))?));
            }
            Some(m)
        };
        let mut covs = Json::obj();
        let mut ncov = 0;
        for c in &self.cmp.covariates {
            let vals: Vec<String> = samples.iter().map(|&s| self.kw_value(s, c).ok_or(format!("{} has no {c} keyword", name(s)))).collect::<Result<_, _>>()?;
            let numeric = vals.iter().all(|v| v.parse::<f64>().is_ok_and(f64::is_finite));
            let mut m = Json::obj();
            for (&s, v) in samples.iter().zip(&vals) {
                m = m.with(&s.to_string(), if numeric { Json::num(v.parse().unwrap_or(f64::NAN)) } else { Json::Str(v.clone()) });
            }
            covs = covs.with(c, m);
            ncov += 1;
        }
        // MASC and CytoGLMM take the subject as the unit; the count and linear models take it as a blocking factor
        // when the design is paired
        let block = subjects.is_some() && self.cmp.paired;
        if q == 1 || q == 4 {
            if let Some(s) = subjects {
                input = input.with("subjects", s);
            }
        } else if block {
            covs = covs.with("subject", subjects.unwrap_or_else(Json::obj));
            ncov += 1;
        }
        if ncov > 0 && q != 4 {
            input = input.with("covariates", covs);
        }
        let path = Json::Arr(self.cmp.restrict.iter().map(|s| Json::Str(s.clone())).collect());
        if q == 4 {
            input = input.with("population", path);
        } else if q == 5 {
            input = input.with("parent", path);
            if block {
                input = input.with("strata", Json::Str("subject".into()));
            }
        }
        Ok(input)
    }

    /// Run the chosen differential question through its tool; its report is what the panel shows.
    pub(super) fn run_diff(&mut self) {
        let q = self.cmp.question.min(QUESTIONS.len() - 1);
        if let Some(why) = self.diff_blocked(q) {
            self.cmp.diff_error = Some(why.clone());
            self.status = why;
            return;
        }
        let input = match self.diff_input(q) {
            Ok(i) => i,
            Err(e) => {
                self.cmp.diff_error = Some(e.clone());
                self.fail(e);
                return;
            }
        };
        let tool = QUESTIONS[q].2;
        self.run_busy(format!("{} ({tool})", QUESTIONS[q].0), move |app| {
            let out = app.run_tool(tool, &input);
            if out.is_error {
                app.status = out.text.clone();
                app.cmp.diff_error = Some(out.text);
            } else {
                app.cmp.diff_error = None;
                app.status = format!("{}: done ({tool}).", QUESTIONS[q].0);
            }
        });
    }

    /// The Question section of the left dock.
    pub(super) fn diff_question_section(&mut self, ui: &mut egui::Ui) {
        theme::section(ui, "Question");
        for (i, (q, sub, _)) in QUESTIONS.iter().enumerate() {
            let blocked = self.diff_blocked(i);
            let r = ui.add_enabled_ui(blocked.is_none() || self.cmp.question == i, |ui| ui.radio_value(&mut self.cmp.question, i, *q)).inner;
            if let Some(why) = &blocked {
                r.on_disabled_hover_text(why.as_str());
            }
            ui.indent(("diffq", i), |ui| theme::caption(ui, if let Some(why) = &blocked { why.as_str() } else { sub }));
        }
        let inside = self.cmp.restrict.clone();
        for w in [super::sheet::Work::EveryPopulation, super::sheet::Work::MarkerPaths] {
            self.sheet_button(ui, w, 0, &inside);
        }
        if ui.link("% positive against the FMO").on_hover_text("Positivity from an FMO tube or a virtual FMO, per sample").clicked() {
            let ch = self.cmp.channel.clone();
            self.open_positivity(&ch);
        }
    }

    /// The Design section: the unit of analysis, pairing and covariates.
    pub(super) fn diff_design_section(&mut self, ui: &mut egui::Ui) {
        theme::section(ui, "Design");
        let kws = self.fact_columns();
        let unit = if self.cmp.subject_kw.is_empty() { "Sample (= subject)".to_string() } else { format!("Subject from {}", self.cmp.subject_kw) };
        ui.horizontal(|ui| {
            ui.label(RichText::new("Unit").color(theme::muted()));
            theme::combo("diff_unit").width(220.0).selected_text(unit).show_ui(ui, |ui| {
                if ui.selectable_label(self.cmp.subject_kw.is_empty(), "Sample (= subject)").clicked() {
                    self.cmp.subject_kw.clear();
                }
                for k in &kws {
                    if ui.selectable_label(self.cmp.subject_kw == *k, format!("Subject from {k}")).clicked() {
                        self.cmp.subject_kw = k.clone();
                    }
                }
            });
        });
        if !self.cmp.subject_kw.is_empty() {
            theme::caption(ui, if self.cmp.paired { "Paired by subject: the subject's samples are matched across the groups." } else { "Tick Paired under Groups to match each subject's samples across the groups." });
        }
        let cur = if self.cmp.covariates.is_empty() { "none".to_string() } else { self.cmp.covariates.join(", ") };
        ui.horizontal(|ui| {
            ui.label(RichText::new("Covariates").color(theme::muted()));
            theme::combo("diff_cov").width(196.0).selected_text(cur).show_ui(ui, |ui| {
                if kws.is_empty() {
                    ui.label(RichText::new("Nothing tells the samples apart yet.").color(theme::muted()));
                }
                if ui.button("Write about the samples…").clicked() {
                    self.about.open = true;
                    ui.close_menu();
                }
                for k in &kws {
                    let mut on = self.cmp.covariates.contains(k);
                    if ui.checkbox(&mut on, k.as_str()).changed() {
                        if on {
                            self.cmp.covariates.push(k.clone());
                        } else {
                            self.cmp.covariates.retain(|c| c != k);
                        }
                    }
                }
            });
        });
        match self.cmp.question {
            0 if !self.cmp.covariates.is_empty() => theme::caption(ui, "The rank and t tests take no covariates; the other questions adjust for them."),
            4 if !self.cmp.covariates.is_empty() => theme::caption(ui, "This question takes no covariates; it uses the subjects."),
            _ => {}
        }
        theme::caption(ui, "The subject, never the cell, is the unit of every test.");
    }

    /// The results of questions 2 to 6, each read from its tool's report.
    pub(super) fn diff_results(&mut self, ui: &mut egui::Ui) {
        let q = self.cmp.question.min(QUESTIONS.len() - 1);
        let groups = self.diff_groups();
        let head = match groups.as_slice() {
            [a, b] => format!("Comparison {} ({}) vs {} ({})", a.0, a.1.len(), b.0, b.1.len()),
            _ => "Comparison".to_string(),
        };
        ui.label(RichText::new(head).strong().size(16.0));
        ui.add_space(6.0);
        if let Some(e) = &self.cmp.diff_error {
            ui.label(RichText::new(e).color(theme::warn()));
            ui.add_space(6.0);
        }
        let need = self.needs_groups();
        let empty = |ui: &mut egui::Ui| {
            super::glance::ready(ui, "The difference between two groups; the first is the reference", &[need.clone()], "Compare");
        };
        let d = &self.cmp.diff;
        match q {
            1 => match &d.masc { Some(r) => masc_panel(ui, r), None => empty(ui) },
            2 => match &d.hyper { Some(r) => hyper_panel(ui, r), None => empty(ui) },
            3 => match &d.ds { Some(r) => ds_panel(ui, r), None => empty(ui) },
            4 => match &d.cg { Some(r) => cg_panel(ui, r), None => empty(ui) },
            _ => match &d.composition { Some(r) => composition_panel(ui, r), None => empty(ui) },
        }
    }
}

fn head(ui: &mut egui::Ui, cols: &[&str]) {
    for h in cols {
        ui.label(RichText::new(*h).color(theme::muted()));
    }
    ui.end_row();
}

fn cell(ui: &mut egui::Ui, text: String, strong: bool) {
    ui.label(if strong { RichText::new(text).strong() } else { RichText::new(text) });
}

/// Estimate against -log10 p, the rows under the threshold in the accent colour.
fn volcano(ui: &mut egui::Ui, points: &[(f64, f64, f64)], alpha: f64, x_title: &str) {
    let pts: Vec<(f64, f64, bool)> = points.iter().filter(|p| p.0.is_finite() && p.1.is_finite() && p.1 > 0.0).map(|p| (p.0, -p.1.log10(), p.2 < alpha)).collect();
    if pts.is_empty() {
        return;
    }
    let xm = pts.iter().map(|p| p.0.abs()).fold(0.0f64, f64::max).max(1e-6) * 1.1;
    let ym = pts.iter().map(|p| p.1).fold(0.0f64, f64::max).max(1.0) * 1.1;
    let rect = plot_area(ui, 234.0);
    // a strip under the tick labels for the axis title
    let frame = Frame::new(egui::Rect::from_min_max(rect.min, Pos2::new(rect.right(), rect.bottom() - 14.0)), -xm, xm, 0.0, ym);
    frame.draw_axes(ui);
    frame.vline(ui, 0.0, theme::line(), "");
    let painter = ui.painter_at(rect);
    for &(x, y, hit) in &pts {
        painter.circle_filled(frame.to_screen(x, y), if hit { 3.5 } else { 2.5 }, if hit { theme::accent() } else { theme::plot_ink_soft() });
    }
    painter.text(Pos2::new(rect.center().x, rect.bottom() - 2.0), Align2::CENTER_BOTTOM, x_title, FontId::proportional(11.0), theme::muted());
    painter.text(Pos2::new(rect.left() + 4.0, rect.top() + 2.0), Align2::LEFT_TOP, "-log10 p", FontId::proportional(11.0), theme::muted());
}

/// One row per estimate with its 95% interval, around the line of no change.
fn forest(ui: &mut egui::Ui, rows: &[(String, f64, f64, f64, bool)], x_title: &str) {
    let rows: Vec<&(String, f64, f64, f64, bool)> = rows.iter().filter(|r| r.1.is_finite() && r.2.is_finite() && r.3.is_finite()).take(25).collect();
    if rows.is_empty() {
        return;
    }
    let xm = rows.iter().map(|r| r.2.abs().max(r.3.abs())).fold(0.0f64, f64::max).max(1e-6) * 1.1;
    let rect = plot_area(ui, 18.0 * rows.len() as f32 + 54.0);
    let left = 150.0;
    let inner = egui::Rect::from_min_max(Pos2::new(rect.left() + left, rect.top()), Pos2::new(rect.right(), rect.bottom() - 14.0));
    let frame = Frame::new(inner, -xm, xm, rows.len() as f64, 0.0);
    // x ticks only: the rows are labelled by name, not by number
    let painter = ui.painter_at(rect);
    for k in 0..=4 {
        let x = -xm + 2.0 * xm * k as f64 / 4.0;
        let s = frame.to_screen(x, 0.0);
        painter.line_segment([Pos2::new(s.x, frame.rect.top()), Pos2::new(s.x, frame.rect.bottom())], egui::Stroke::new(1.0f32, theme::plot_grid()));
        painter.text(Pos2::new(s.x, frame.rect.bottom() + 3.0), Align2::CENTER_TOP, format!("{x:.2}"), FontId::proportional(10.0), theme::muted());
    }
    painter.rect_stroke(frame.rect, 0.0, egui::Stroke::new(1.0f32, theme::plot_axis()));
    frame.vline(ui, 0.0, theme::line(), "");
    for (i, r) in rows.iter().enumerate() {
        let y = i as f64 + 0.5;
        let c = if r.4 { theme::accent() } else { theme::plot_ink_soft() };
        painter.line_segment([frame.to_screen(r.2, y), frame.to_screen(r.3, y)], egui::Stroke::new(1.5f32, c));
        painter.circle_filled(frame.to_screen(r.1, y), 3.5, c);
        painter.text(Pos2::new(inner.left() - 8.0, frame.to_screen(0.0, y).y), Align2::RIGHT_CENTER, r.0.chars().take(22).collect::<String>(), FontId::proportional(11.0), theme::text());
    }
    painter.text(Pos2::new(inner.center().x, rect.bottom() - 2.0), Align2::CENTER_BOTTOM, x_title, FontId::proportional(11.0), theme::muted());
}

fn masc_panel(ui: &mut egui::Ui, r: &MascReport) {
    App::qc_panel(ui, "Abundance per cluster: MASC mixed model", "compare_clusters_mixed", |ui| {
        theme::caption(ui, format!("Odds ratio {} vs {} per cluster, random intercept per {} ({} units, {} samples); likelihood-ratio p, Benjamini-Hochberg q; bold: q < 0.05.", r.other, r.reference, if r.by_subject { "subject" } else { "sample" }, r.units, r.samples));
        egui::Grid::new("masc_tbl").num_columns(6).spacing([18.0, 4.0]).striped(true).show(ui, |ui| {
            head(ui, &["Cluster", &format!("{} %", r.reference), &format!("{} %", r.other), "Odds ratio (95% CI)", "p", "q"]);
            for row in &r.rows {
                let b = row.q < 0.05;
                cell(ui, row.cluster.clone(), b);
                cell(ui, format!("{:.2}", row.pct_ref), b);
                cell(ui, format!("{:.2}", row.pct_other), b);
                cell(ui, format!("{:.3} ({:.3} to {:.3})", row.or, row.lo, row.hi), b);
                cell(ui, fmt_p(row.p), b);
                cell(ui, fmt_p(row.q), b);
                ui.end_row();
            }
        });
        let rows: Vec<(String, f64, f64, f64, bool)> = r.rows.iter().map(|x| (x.cluster.clone(), x.or.ln(), x.lo.ln(), x.hi.ln(), x.q < 0.05)).collect();
        ui.add_space(6.0);
        forest(ui, &rows, &format!("log odds ratio, {} vs {} (0 = no change)", r.other, r.reference));
        let unstable: Vec<&str> = r.rows.iter().filter(|x| !x.converged || x.hi / x.lo.max(1e-300) > 100.0).map(|x| x.cluster.as_str()).collect();
        if !unstable.is_empty() {
            ui.label(RichText::new(format!("Unstable fit (not converged or a very wide interval): {}. Read their odds ratios with care.", unstable.join(", "))).color(theme::warn()));
        }
        if !r.failed.is_empty() {
            ui.label(RichText::new(format!("Not fitted: {}.", r.failed.join("; "))).color(theme::warn()));
        }
    });
}

fn hyper_panel(ui: &mut egui::Ui, r: &HyperReport) {
    App::qc_panel(ui, "Abundance without clusters: hyperspheres", "compare_hyperspheres", |ui| {
        ui.label(RichText::new(format!("{} of {} hyperspheres at spatial FDR < {}: {} more abundant in {}, {} less", r.up + r.down, r.tested, r.alpha, r.up, r.other, r.down)).strong());
        theme::caption(ui, format!("{} centres drawn, {} tested (enough events per sample); log fold change of the share, {} vs {}.{}", r.drawn, r.tested, r.other, r.reference, if r.untestable > 0 { format!(" {} could not be fitted.", r.untestable) } else { String::new() }));
        volcano(ui, &r.points, r.alpha, &format!("log fold change, {} vs {}", r.other, r.reference));
        if !r.by_cluster.is_empty() {
            ui.add_space(6.0);
            theme::section(ui, "Where they sit");
            egui::Grid::new("hs_clus").num_columns(4).spacing([18.0, 4.0]).striped(true).show(ui, |ui| {
                head(ui, &["Cluster", "Tested", "Up", "Down"]);
                for (c, t, u, d) in &r.by_cluster {
                    let most = *u + *d > 0 && (*u + *d) * 2 >= *t;
                    cell(ui, c.clone(), most);
                    cell(ui, t.to_string(), most);
                    cell(ui, u.to_string(), most);
                    cell(ui, d.to_string(), most);
                    ui.end_row();
                }
            });
        }
        ui.add_space(6.0);
        theme::section(ui, "Top hyperspheres");
        egui::Grid::new("hs_top").num_columns(5).spacing([18.0, 4.0]).striped(true).show(ui, |ui| {
            head(ui, &["log FC", "p", "q", "Mean events", "Centre"]);
            for t in &r.top {
                cell(ui, format!("{:+.2}", t.logfc), t.q < r.alpha);
                cell(ui, fmt_p(t.p), false);
                cell(ui, fmt_p(t.q), false);
                cell(ui, format!("{:.1}", t.mean_events), false);
                cell(ui, r.markers.iter().zip(&t.at).take(6).map(|(m, v)| format!("{m} {v:.2}")).collect::<Vec<_>>().join(", "), false);
                ui.end_row();
            }
        });
        theme::caption(ui, "Hyperspheres overlap, so neighbours report the same change: read them as regions.");
    });
}

fn ds_panel(ui: &mut egui::Ui, r: &DsReport) {
    App::qc_panel(ui, "Marker state in clusters: diffcyt-DS", "differential_state", |ui| {
        let hits = r.rows.iter().filter(|x| x.q < r.alpha).count();
        ui.label(RichText::new(format!("{hits} of {} cluster x marker rows at q < {}", r.rows.len(), r.alpha)).strong());
        let pts: Vec<(f64, f64, f64)> = r.rows.iter().map(|x| (x.estimate, x.p, x.q)).collect();
        volcano(ui, &pts, r.alpha, &format!("difference of the medians, {} - {}", r.other, r.reference));
        ui.add_space(6.0);
        egui::Grid::new("ds_tbl").num_columns(8).spacing([16.0, 4.0]).striped(true).show(ui, |ui| {
            head(ui, &["Cluster", "Marker", &r.reference, &r.other, "Estimate", "t", "p", "q"]);
            for x in r.rows.iter().take(r.top) {
                let b = x.q < r.alpha;
                cell(ui, x.cluster.clone(), b);
                cell(ui, x.marker.clone(), b);
                cell(ui, format!("{:.3}", x.mean_ref), b);
                cell(ui, format!("{:.3}", x.mean_other), b);
                cell(ui, format!("{:+.3}", x.estimate), b);
                cell(ui, format!("{:.2}", x.t), b);
                cell(ui, fmt_p(x.p), b);
                cell(ui, fmt_p(x.q), b);
                ui.end_row();
            }
        });
        if r.skipped > 0 {
            theme::caption(ui, format!("{} row(s) not tested: a sample needs enough events in the cluster.", r.skipped));
        }
        if r.type_markers {
            ui.label(RichText::new("Some tested markers made the clusters, so a difference in them can come from where the cluster borders fall.").color(theme::warn()));
        }
    });
}

fn cg_panel(ui: &mut egui::Ui, r: &CgReport) {
    App::qc_panel(ui, &format!("Which markers separate the groups in {}", r.population), "conditional_markers", |ui| {
        let hits = r.rows.iter().filter(|x| x.q < r.alpha).count();
        ui.label(RichText::new(format!("{hits} marker(s) at q < {}", r.alpha)).strong());
        theme::caption(ui, format!("Change in log-odds of {} per SD of each marker, given all the others; {} cells of {} subjects, bootstrap over subjects then cells.", r.other, r.cells, r.subjects));
        let rows: Vec<(String, f64, f64, f64, bool)> = r.rows.iter().map(|x| (x.marker.clone(), x.beta, x.lo, x.hi, x.q < r.alpha)).collect();
        forest(ui, &rows, &format!("log-odds of {} per SD (0 = no change)", r.other));
        ui.add_space(6.0);
        egui::Grid::new("cg_tbl").num_columns(4).spacing([18.0, 4.0]).striped(true).show(ui, |ui| {
            head(ui, &["Marker", "Effect (95% CI)", "p", "q"]);
            for x in &r.rows {
                let b = x.q < r.alpha;
                cell(ui, x.marker.clone(), b);
                cell(ui, format!("{:+.3} ({:+.3} to {:+.3})", x.beta, x.lo, x.hi), b);
                cell(ui, fmt_p(x.p), b);
                cell(ui, fmt_p(x.q), b);
                ui.end_row();
            }
        });
        if r.subjects < 10 {
            ui.label(RichText::new(format!("{} subjects: treat these as leads.", r.subjects)).color(theme::warn()));
        }
    });
}

fn composition_panel(ui: &mut egui::Ui, r: &CompositionReport) {
    App::qc_panel(ui, &format!("Composition of {}", r.parent), "compare_composition", |ui| {
        let model = r.rows.iter().any(|x| x.model.is_some());
        let ncol = 1 + r.groups.len() + 2 + if model { 3 } else { 0 };
        egui::Grid::new("comp_tbl").num_columns(ncol).spacing([16.0, 4.0]).striped(true).show(ui, |ui| {
            let mut h: Vec<String> = vec!["Population".into()];
            h.extend(r.groups.iter().map(|g| format!("{g} %")));
            h.extend(["CLR p", "CLR q"].map(String::from));
            if model {
                h.extend(["Model est.", "Model p", "Model q"].map(String::from));
            }
            head(ui, &h.iter().map(String::as_str).collect::<Vec<_>>());
            for x in &r.rows {
                let b = x.clr_q < 0.05 || matches!(x.model, Some(Ok((_, _, q))) if q < 0.05);
                cell(ui, x.name.clone(), b);
                for m in &x.means {
                    cell(ui, format!("{m:.2}"), b);
                }
                cell(ui, fmt_p(x.clr_p), b);
                cell(ui, fmt_p(x.clr_q), b);
                match &x.model {
                    Some(Ok((e, p, q))) => {
                        cell(ui, format!("{e:.3}"), b);
                        cell(ui, fmt_p(*p), b);
                        cell(ui, fmt_p(*q), b);
                    }
                    Some(Err(e)) => {
                        ui.label(RichText::new("not tested").color(theme::muted())).on_hover_text(e.as_str());
                        ui.label("");
                        ui.label("");
                    }
                    None => {}
                }
                ui.end_row();
            }
        });
        ui.add_space(6.0);
        theme::section(ui, "The composition as a whole");
        let (f, r2, p) = r.permanova;
        ui.label(format!("PERMANOVA (Aitchison): pseudo-F {f:.3}, R² {r2:.3}, p {}", fmt_p(p)));
        if let Some(kp) = r.kernel_p {
            ui.label(format!("Kernel test (CODAK): p {}", fmt_p(kp)));
        }
        if let Some(dp) = r.dm_p {
            ui.label(format!("Dirichlet-multinomial likelihood ratio: p {}", fmt_p(dp)));
        }
        if r.dispersion_p.is_some_and(|d| d < 0.05) && p < 0.05 {
            ui.label(RichText::new("The groups differ in spread, so part of the PERMANOVA difference may be spread rather than a shift.").color(theme::warn()));
        }
    });
}
