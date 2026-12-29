//! "Compare on the map": the cross entropy test between groups, samples, clusters or populations gated on the
//! map, and the changed-regions colouring between two groups. The numbers come from `crate::map_compare`; this
//! file only asks for them and draws them.

use super::discover_view::ColorBy;
use super::{theme, App};
use crate::jobs::{self, Job};
use crate::map_compare::{self, Labels, MapComparison, Partition, PointCe};
use eframe::egui::{self, Align2, Color32, FontId, Pos2, RichText, Sense, Stroke};
use sf_core::crossentropy::{ecdf_curve, GroupShare, Merge};

const COLOURS: [Color32; 10] = [
    Color32::from_rgb(0x4E, 0xA8, 0xDE),
    Color32::from_rgb(0xFF, 0x9F, 0x40),
    Color32::from_rgb(0x5F, 0xD0, 0x7A),
    Color32::from_rgb(0xF0, 0x6A, 0x6A),
    Color32::from_rgb(0xB3, 0x8D, 0xE0),
    Color32::from_rgb(0xC9, 0x9A, 0x7A),
    Color32::from_rgb(0xF0, 0x9A, 0xD0),
    Color32::from_rgb(0xB0, 0xB0, 0xB0),
    Color32::from_rgb(0xD4, 0xD6, 0x4A),
    Color32::from_rgb(0x4A, 0xD6, 0xE0),
];

pub struct CompareUi {
    pub open: bool,
    pub by: Partition,
    /// The sample groups to compare, as an agent named them (None: every group that shares no sample with another).
    pub groups: Option<Vec<String>>,
    job: Option<Job<PointCe>>,
    /// The cross entropy of every pooled event of the CURRENT map (dropped when the map changes).
    pub values: Option<PointCe>,
    pub result: Option<Result<MapComparison, String>>,
    result_by: Option<Partition>,
    /// The changed-regions share of every pooled event, and the two groups it was made for (A, B).
    pub changed: Option<(GroupShare, String, String)>,
    pub pair: (usize, usize),
    /// The cross entropies of each partition of `result`, for the cumulative curves.
    curves: Option<Vec<Vec<f64>>>,
    /// Groups tested inside every cluster (each cluster mapped again).
    inside_job: Option<Job<Vec<map_compare::ClusterTest>>>,
    pub inside: Option<Result<Vec<map_compare::ClusterTest>, String>>,
}

impl Default for CompareUi {
    fn default() -> Self {
        CompareUi { open: false, by: Partition::Group, groups: None, job: None, values: None, result: None, result_by: None, changed: None, pair: (0, 1), curves: None, inside_job: None, inside: None }
    }
}

impl CompareUi {
    /// The map changed: everything computed from the old one is void.
    pub fn reset(&mut self) {
        let (open, by) = (self.open, self.by);
        *self = CompareUi { open, by, ..Default::default() };
    }
    pub fn is_busy(&self) -> bool {
        self.job.is_some()
    }
    pub fn inside_busy(&self) -> bool {
        self.inside_job.is_some()
    }
    /// What is running, for job_status ("Cross entropy 4s").
    pub fn job_label(&self) -> Option<String> {
        self.job.as_ref().map(|j| format!("{} {}s", j.label, j.elapsed().as_secs())).or_else(|| self.inside_job.as_ref().map(|j| format!("{} {}s", j.label, j.elapsed().as_secs())))
    }
}

/// Leaves of a dendrogram in drawing order (left to right), from its merges.
pub fn leaf_order(merges: &[Merge], k: usize) -> Vec<usize> {
    fn walk(id: usize, k: usize, merges: &[Merge], out: &mut Vec<usize>) {
        if id < k {
            out.push(id);
        } else if let Some(m) = merges.get(id - k) {
            walk(m.a, k, merges, out);
            walk(m.b, k, merges, out);
        }
    }
    let mut out = Vec::with_capacity(k);
    match merges.len() {
        0 => out.extend(0..k),
        m => walk(k + m - 1, k, merges, &mut out),
    }
    out
}

fn fmt_p(p: f64) -> String {
    if p < 0.0001 { format!("{p:.1e}") } else { format!("{p:.4}") }
}

impl App {
    pub(super) fn compare_labels(&mut self, by: Partition) -> Result<Labels, String> {
        let input = self.disc.input.clone().ok_or("make a map first")?;
        let clus = self.disc.clus.clone();
        let names = self.disc.names.clone();
        let groups = self.disc.cmp.groups.clone();
        map_compare::labels(&mut self.session, &input, by, clus.as_ref().map(|c| (c, names.as_slice())), groups.as_deref())
    }

    /// Start (or reuse) the cross entropy of the current map, then compare the chosen partition.
    pub fn disc_run_cross_entropy_test(&mut self) {
        let Some(emb) = self.disc.emb.clone() else {
            self.status = "Make a map first (Run embedding).".into();
            return;
        };
        if self.disc.cmp.values.is_some() {
            self.compare_now();
        } else if self.disc.cmp.job.is_none() {
            self.status = "Computing the cross entropy of every pooled event…".into();
            self.disc.cmp.job = Some(jobs::spawn("Cross entropy", move || map_compare::point_cross_entropy(&emb)));
        }
    }

    pub(super) fn compare_now(&mut self) {
        let by = self.disc.cmp.by;
        let mut curves = None;
        let out = (|| {
            let labels = self.compare_labels(by)?;
            let (input, values) = (self.disc.input.as_ref().ok_or("make a map first")?, self.disc.cmp.values.as_ref().ok_or("run the test first")?);
            let c = map_compare::compare(input, values, &labels, by)?;
            let mut parts = vec![Vec::new(); labels.names.len()];
            for (v, l) in values.ce.iter().zip(&labels.label) {
                if let Some(l) = l {
                    parts[*l].push(*v);
                }
            }
            curves = Some(parts);
            Ok(c)
        })();
        self.disc.cmp.curves = curves;
        self.status = match &out {
            Ok(c) => format!("Cross entropy test between {}: {} partitions compared.", by.label().to_lowercase(), c.cells.names.len()),
            Err(e) => format!("Cross entropy test: {e}"),
        };
        self.disc.cmp.result = Some(out);
        self.disc.cmp.result_by = Some(by);
    }

    /// Start the group test inside every cluster on a worker thread (one new map per cluster).
    pub fn disc_test_inside_clusters(&mut self) {
        if self.disc.cmp.inside_busy() {
            return;
        }
        let (Some(input), Some(res)) = (self.disc.input.clone(), self.disc.clus.clone()) else {
            self.status = "Cluster the pooled events first.".into();
            return;
        };
        let groups = match self.compare_labels(Partition::Group) {
            Ok(g) => g,
            Err(e) => {
                self.status = format!("Inside each cluster: {e}");
                self.disc.cmp.inside = Some(Err(e));
                return;
            }
        };
        let names: Vec<String> = (0..res.n_clusters).map(|c| self.disc.names.get(c).cloned().filter(|s| !s.is_empty()).unwrap_or_else(|| format!("Cluster {}", c + 1))).collect();
        self.status = format!("Mapping each of the {} clusters again and testing the groups inside it…", res.n_clusters);
        self.disc.cmp.inside = None;
        self.disc.cmp.inside_job = Some(jobs::spawn("Inside clusters", move || map_compare::test_inside_clusters(&input, &res.labels, &names, &groups)));
    }

    /// The comparison as text (what "Copy" puts on the clipboard).
    pub fn map_comparison_text(&self) -> Option<String> {
        match (&self.disc.cmp.result, &self.disc.cmp.values) {
            (Some(Ok(c)), Some(v)) => Some(map_compare::comparison_text(c, &v.method)),
            _ => None,
        }
    }

    /// Colour the map by how much of each event's marker-space neighbourhood comes from group B rather than A.
    pub fn disc_colour_changed_regions(&mut self, a: usize, b: usize) {
        let out = (|| {
            let labels = self.compare_labels(Partition::Group)?;
            if a >= labels.names.len() || b >= labels.names.len() || a == b {
                return Err("choose two different groups".to_string());
            }
            let input = self.disc.input.as_ref().ok_or("make a map first")?;
            let share = map_compare::changed_regions(&labels, input, a, b, 30)?;
            Ok((share, labels.names[a].clone(), labels.names[b].clone()))
        })();
        match out {
            Ok(c) => {
                self.status = format!("Map coloured by changed regions: blue = more {}, red = more {} than an even mix ({:.0} % {}).", c.1, c.2, 100.0 * c.0.expected, c.2);
                self.disc.cmp.changed = Some(c);
                self.disc.color = ColorBy::Changed;
                self.disc.tex = None;
            }
            Err(e) => self.status = format!("Changed regions: {e}"),
        }
    }

    /// Collect the comparison jobs that finished (the window and the agents' job_status both call this, so a test an
    /// agent started is collected even when the Dim. Reduction screen is not shown). True while one still runs.
    pub fn disc_poll_compare_jobs(&mut self) -> bool {
        if let Some(job) = self.disc.cmp.job.as_mut() {
            if let Some(r) = job.poll() {
                let (label, secs, by) = (job.label.clone(), job.elapsed().as_secs_f32(), job.origin);
                self.disc.cmp.job = None;
                let ok = r.is_ok();
                match r {
                    Ok(v) if self.disc.input.as_ref().is_some_and(|i| i.n() == v.ce.len()) => {
                        self.disc.cmp.values = Some(v);
                        self.compare_now();
                    }
                    Ok(_) => self.status = "The map changed while the test was running; run it again.".into(),
                    Err(e) => {
                        self.status = format!("Cross entropy test failed: {e}");
                        self.disc.cmp.result = Some(Err(e));
                    }
                }
                let st = self.status.clone();
                self.record_job(&label, secs, by, &st, ok, None, None);
            }
        }
        if let Some(job) = self.disc.cmp.inside_job.as_mut() {
            if let Some(r) = job.poll() {
                let (label, secs, by) = (job.label.clone(), job.elapsed().as_secs_f32(), job.origin);
                self.disc.cmp.inside_job = None;
                self.status = match &r {
                    Ok(t) => format!("Groups tested inside {} clusters.", t.iter().filter(|c| c.result.is_ok()).count()),
                    Err(e) => format!("Inside each cluster: {e}"),
                };
                let st = self.status.clone();
                self.record_job(&label, secs, by, &st, r.is_ok(), None, None);
                self.disc.cmp.inside = Some(r);
            }
        }
        self.disc.cmp.job.is_some() || self.disc.cmp.inside_job.is_some()
    }

    pub(super) fn map_compare_window(&mut self, ctx: &egui::Context) {
        // collect the finished job whether or not the window is open
        if self.disc_poll_compare_jobs() {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }
        if !self.disc.cmp.open {
            return;
        }
        if self.disc.emb.is_none() {
            self.disc.cmp.open = false;
            return;
        }
        let mut open = true;
        let (mut run, mut copy, mut colour, mut inside, mut copy_inside) = (false, false, None, false, false);
        let group_names: Vec<String> = self.compare_labels(Partition::Group).map(|l| l.names).unwrap_or_default();
        egui::Window::new("Compare on the map").open(&mut open).collapsible(false).resizable(true).default_width(640.0).show(ctx, |ui| {
            egui::ScrollArea::vertical().max_height(620.0).show(ui, |ui| {
                theme::section(ui, "Cross entropy test");
                theme::caption(ui, "Every cell gets one number: how well the map keeps that cell's nearest neighbours in marker space (its cross entropy). The test asks whether those numbers are distributed differently between the partitions (Roca et al., Cell Reports Methods 2023). It is a screen for a change in the map's structure, not a measure of how much a population grew or moved: on populations of similar shape a doubling or a shift can give D near 0. Cluster sizes and marker levels answer those questions directly.");
                ui.horizontal(|ui| {
                    ui.label("Compare");
                    let before = self.disc.cmp.by;
                    super::theme::combo("ce_by").width(230.0).selected_text(before.label()).show_ui(ui, |ui| {
                        for p in Partition::ALL {
                            ui.selectable_value(&mut self.disc.cmp.by, p, p.label());
                        }
                    });
                    let busy = self.disc.cmp.is_busy();
                    let stale = self.disc.cmp.result_by != Some(self.disc.cmp.by);
                    let label = if busy { "Computing…" } else if self.disc.cmp.values.is_none() { "Run the test" } else if stale { "Compare" } else { "Run again" };
                    if ui.add_enabled(!busy, egui::Button::new(label)).clicked() {
                        run = true;
                    }
                    if busy {
                        ui.spinner();
                    }
                });
                match self.disc.cmp.result.as_ref().filter(|_| self.disc.cmp.result_by == Some(self.disc.cmp.by)) {
                    None => theme::caption(ui, "Not run yet for this choice."),
                    Some(Err(e)) => {
                        ui.label(RichText::new(e).color(theme::warn()));
                    }
                    Some(Ok(c)) => {
                        let values = self.disc.cmp.values.as_ref().map(|v| v.ce.as_slice()).unwrap_or(&[]);
                        self.draw_comparison(ui, c, values);
                        if ui.button("Copy results").clicked() {
                            copy = true;
                        }
                    }
                }
                ui.add_space(8.0);
                theme::section(ui, "Groups inside each cluster");
                theme::caption(ui, format!("As the paper does for each cell type: every cluster's events are mapped again on their own (same method and settings) and the groups are tested on that map. One map per cluster, so it takes a while. Clusters with fewer than {} pooled events in grouped samples are skipped.", map_compare::MIN_CLUSTER_EVENTS));
                ui.label(RichText::new("What it can and cannot see: it responds when a cluster's inner structure changes (a sub-population appears or splits off). A whole cluster moving on a marker, or a change in how common two similar-looking populations are, can leave it almost unchanged. For those use Clusters between groups ▸ Marker levels and Cluster sizes.").size(11.0).color(theme::warn()));
                ui.horizontal(|ui| {
                    let busy = self.disc.cmp.inside_busy();
                    let can = self.disc.clus.is_some() && group_names.len() >= 2;
                    if ui.add_enabled(can && !busy, egui::Button::new(if busy { "Mapping clusters…" } else { "Test groups inside every cluster" })).on_disabled_hover_text("Needs clusters and at least two sample groups").clicked() {
                        inside = true;
                    }
                    if busy {
                        ui.spinner();
                    }
                });
                match &self.disc.cmp.inside {
                    None => {}
                    Some(Err(e)) => {
                        ui.label(RichText::new(e).color(theme::warn()));
                    }
                    Some(Ok(tests)) => {
                        let tested = tests.iter().filter(|t| t.sample_p().is_some()).count();
                        egui::Grid::new("ce_inside").striped(true).spacing([14.0, 3.0]).show(ui, |ui| {
                            for h in ["Cluster", "events", "largest D", "p cells", "p samples", "p samples × clusters"] {
                                ui.label(RichText::new(h).size(11.0).color(theme::muted()));
                            }
                            ui.end_row();
                            for t in tests {
                                ui.label(&t.name);
                                ui.label(RichText::new(t.n.to_string()).monospace());
                                match &t.result {
                                    Err(e) => {
                                        ui.label(RichText::new(e).size(11.0).color(theme::muted()));
                                    }
                                    Ok(_) => {
                                        let (d, pc) = t.largest_d().unwrap_or((f64::NAN, f64::NAN));
                                        ui.label(RichText::new(format!("{d:.3}")).monospace().strong());
                                        ui.label(RichText::new(fmt_p(pc)).monospace());
                                        let ps = t.sample_p();
                                        ui.label(RichText::new(ps.map_or("—".into(), fmt_p)).monospace());
                                        let adj = ps.map(|p| (p * tested as f64).min(1.0));
                                        ui.label(RichText::new(adj.map_or("—".into(), fmt_p)).monospace().color(if adj.is_some_and(|p| p < 0.05) { theme::good() } else { theme::text() }));
                                    }
                                }
                                ui.end_row();
                            }
                        });
                        theme::caption(ui, "Read D first (0 = same, 1 = no overlap). p cells treats cells as replicates and is almost always small with thousands of cells; p samples (PERMANOVA) counts each sample once, and × clusters corrects it for the clusters tested (Bonferroni). '—' = a group had fewer than two samples in that cluster.");
                        if ui.button("Copy these results").clicked() {
                            copy_inside = true;
                        }
                    }
                }
                ui.add_space(8.0);
                theme::section(ui, "Changed regions between two groups");
                theme::caption(ui, "Colours every pooled cell of the two groups by the share of its 30 nearest neighbours IN MARKER SPACE that come from the second group. Grey = an even mix for the numbers of cells the two groups contribute; blue = mostly the first group; red = mostly the second. It shows WHERE the groups differ; it is not a test.");
                if group_names.len() < 2 {
                    ui.label(RichText::new("This needs at least two sample groups that contain pooled samples.").color(theme::warn()));
                } else {
                    let (mut a, mut b) = (self.disc.cmp.pair.0.min(group_names.len() - 1), self.disc.cmp.pair.1.min(group_names.len() - 1));
                    ui.horizontal(|ui| {
                        super::theme::combo("cr_a").width(160.0).selected_text(&group_names[a]).show_ui(ui, |ui| {
                            for (i, g) in group_names.iter().enumerate() {
                                ui.selectable_value(&mut a, i, g);
                            }
                        });
                        ui.label("against");
                        super::theme::combo("cr_b").width(160.0).selected_text(&group_names[b]).show_ui(ui, |ui| {
                            for (i, g) in group_names.iter().enumerate() {
                                ui.selectable_value(&mut b, i, g);
                            }
                        });
                        if ui.add_enabled(a != b, egui::Button::new("Colour the map")).clicked() {
                            colour = Some((a, b));
                        }
                    });
                    self.disc.cmp.pair = (a, b);
                }
            });
        });
        self.disc.cmp.open = open;
        if run {
            self.disc_run_cross_entropy_test();
        }
        if let Some((a, b)) = colour {
            self.disc_colour_changed_regions(a, b);
        }
        if inside {
            self.disc_test_inside_clusters();
        }
        if copy_inside {
            if let Some(Ok(t)) = &self.disc.cmp.inside {
                ctx.copy_text(map_compare::cluster_tests_text(t));
                self.status = "Per-cluster results copied.".into();
            }
        }
        if copy {
            if let Some(t) = self.map_comparison_text() {
                ctx.copy_text(t);
                self.status = "Cross entropy test results copied.".into();
            }
        }
    }

    fn draw_comparison(&self, ui: &mut egui::Ui, c: &MapComparison, values: &[f64]) {
        let k = c.cells.names.len();
        egui::Grid::new("ce_parts").striped(true).spacing([14.0, 3.0]).show(ui, |ui| {
            for h in ["", "Partition", "Cells", "Median cross entropy"] {
                ui.label(RichText::new(h).size(11.0).color(theme::muted()));
            }
            ui.end_row();
            for i in 0..k {
                ui.label(RichText::new("■").color(COLOURS[i % COLOURS.len()]));
                ui.label(&c.cells.names[i]);
                ui.label(RichText::new(c.cells.n[i].to_string()).monospace());
                ui.label(RichText::new(format!("{:.4}", c.cells.median[i])).monospace());
                ui.end_row();
            }
        });
        ui.add_space(4.0);
        egui::ScrollArea::vertical().id_salt("ce_pairs_scroll").max_height(180.0).show(ui, |ui| {
            egui::Grid::new("ce_pairs").striped(true).spacing([14.0, 3.0]).show(ui, |ui| {
                for h in ["A", "B", "D", "p", "p (Holm)"] {
                    ui.label(RichText::new(h).size(11.0).color(theme::muted()));
                }
                ui.end_row();
                for p in &c.cells.pairs {
                    ui.label(&c.cells.names[p.a]);
                    ui.label(&c.cells.names[p.b]);
                    ui.label(RichText::new(format!("{:.3}", p.d)).monospace().strong());
                    ui.label(RichText::new(fmt_p(p.p)).monospace());
                    ui.label(RichText::new(fmt_p(p.p_holm)).monospace());
                    ui.end_row();
                }
            });
        });
        theme::caption(ui, "D is the largest gap between two partitions' cumulative curves below: 0 = the same distribution, 1 = no overlap. p is from the Kolmogorov-Smirnov test with the CELLS as replicates, so with thousands of cells almost any difference is \"significant\": read D, and use the line below for a claim about groups of samples.");
        match (&c.samples, c.by) {
            (Some(s), _) => {
                ui.label(RichText::new(format!("Between groups of samples: pseudo-F {:.2}, R² {:.2}, p {}  ({} samples, {} groups)", s.test.pseudo_f, s.test.r2, fmt_p(s.test.p), s.n_samples, s.n_groups)).color(theme::text()));
                theme::caption(ui, format!("PERMANOVA on the D between every pair of samples, {} permutations of the group labels. Here each SAMPLE counts once. With few samples per group the smallest possible p is large (two against two cannot go below about 0.33).", s.test.permutations));
            }
            (None, Partition::Group) => {}
            _ => {}
        }
        for n in &c.notes {
            ui.label(RichText::new(n).size(11.0).color(theme::warn()));
        }

        // cumulative curves
        let (lo, hi) = values.iter().filter(|v| v.is_finite()).fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), v| (l.min(*v), h.max(*v)));
        if hi > lo {
            if let Some(labels) = self.disc.cmp.curves.as_ref().filter(|v| v.len() == k) {
                let (resp, painter) = ui.allocate_painter(egui::vec2(ui.available_width().min(600.0), 190.0), Sense::hover());
                super::picture::here(ui, "cross entropy", "Cross entropy per cell", resp.rect);
                let r = resp.rect.shrink2(egui::vec2(34.0, 16.0));
                painter.rect_stroke(r, 0.0, Stroke::new(1.0_f32, theme::muted()));
                let to = |x: f64, f: f64| Pos2::new(r.left() + ((x - lo) / (hi - lo)) as f32 * r.width(), r.bottom() - f as f32 * r.height());
                for (g, part) in labels.iter().enumerate() {
                    let pts: Vec<Pos2> = ecdf_curve(part, lo, hi, 160).into_iter().map(|(x, f)| to(x, f)).collect();
                    painter.add(egui::Shape::line(pts, Stroke::new(1.6_f32, COLOURS[g % COLOURS.len()])));
                }
                let font = FontId::proportional(10.0);
                painter.text(Pos2::new(r.left(), r.bottom() + 2.0), Align2::LEFT_TOP, format!("{lo:.2}"), font.clone(), theme::muted());
                painter.text(Pos2::new(r.right(), r.bottom() + 2.0), Align2::RIGHT_TOP, format!("{hi:.2}"), font.clone(), theme::muted());
                painter.text(Pos2::new(r.center().x, r.bottom() + 2.0), Align2::CENTER_TOP, "cross entropy per cell", font.clone(), theme::muted());
                painter.text(Pos2::new(r.left() - 4.0, r.top()), Align2::RIGHT_TOP, "1", font.clone(), theme::muted());
                painter.text(Pos2::new(r.left() - 4.0, r.bottom()), Align2::RIGHT_BOTTOM, "0", font, theme::muted());
            }
        }

        // dendrogram of the D matrix
        if k >= 3 && c.cells.dendrogram.len() == k - 1 {
            theme::caption(ui, "Partitions joined by similarity (complete linkage on D): the lower two branches meet, the more alike they are.");
            let order = leaf_order(&c.cells.dendrogram, k);
            let (resp, painter) = ui.allocate_painter(egui::vec2(ui.available_width().min(600.0), 150.0), Sense::hover());
            super::picture::here(ui, "partitions tree", "Partitions by similarity", resp.rect);
            let r = resp.rect.shrink2(egui::vec2(30.0, 24.0));
            let top = c.cells.dendrogram.iter().map(|m| m.height).fold(0.0f64, f64::max).max(1e-9);
            let leaf_x = |leaf: usize| r.left() + (order.iter().position(|l| *l == leaf).unwrap_or(0) as f32 + 0.5) / k as f32 * r.width();
            let y_of = |h: f64| r.bottom() - (h / top) as f32 * r.height();
            // position (x, height) of every node id
            let mut pos: Vec<(f32, f64)> = (0..k).map(|l| (leaf_x(l), 0.0)).collect();
            for m in &c.cells.dendrogram {
                let (a, b) = (pos[m.a], pos[m.b]);
                let stroke = Stroke::new(1.3_f32, theme::text());
                painter.line_segment([Pos2::new(a.0, y_of(a.1)), Pos2::new(a.0, y_of(m.height))], stroke);
                painter.line_segment([Pos2::new(b.0, y_of(b.1)), Pos2::new(b.0, y_of(m.height))], stroke);
                painter.line_segment([Pos2::new(a.0, y_of(m.height)), Pos2::new(b.0, y_of(m.height))], stroke);
                pos.push(((a.0 + b.0) / 2.0, m.height));
            }
            for l in 0..k {
                let name: String = c.cells.names[l].chars().take(14).collect();
                painter.text(Pos2::new(leaf_x(l), r.bottom() + 3.0), Align2::CENTER_TOP, name, FontId::proportional(10.0), COLOURS[l % COLOURS.len()]);
            }
            painter.text(Pos2::new(r.left() - 4.0, r.top()), Align2::RIGHT_TOP, format!("{top:.2}"), FontId::proportional(10.0), theme::muted());
        }
    }
}
