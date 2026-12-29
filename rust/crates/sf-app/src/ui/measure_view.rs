//! Cytometer measurements drawn on their own natural scale (the approved demo of 2026-12-24): Assays ▸ Brightness,
//! where each tube lies on a ruler marked in widths of its own negatives, so the positive peak stands on its stain
//! index; Assays ▸ Voltage, where the dim cells climb out of the electronic noise; and, for the Panel Designer and
//! the Panel Builder, how wide each dye's negatives get in the panel. Every number is the tool's (`stain_index`,
//! `voltage_walk`) or `sf_core::panel::hotspots`.

use super::assistant_stain::StainRow;
use super::shell::thousands;
use super::{theme, App};
use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Stroke, Vec2};
use sf_core::panel::{Hotspots, SIF_MODERATE};
use sf_core::stain::ElectronicNoise;
use sf_core::voltwalk::Walk;

/// The last `stain_index` on single-stain controls, brightest first.
#[derive(Debug, Clone)]
pub struct BrightReport {
    pub(crate) rows: Vec<StainRow>,
    pub left: Vec<String>,
    /// every tube stains the same marker, so the dyes may be graded
    pub same: bool,
    pub population: String,
}

#[derive(Debug, Clone)]
pub struct VoltStep {
    pub voltage: f64,
    pub rcv: f64,
    pub saturated: f64,
    /// Share of the spread's variance that is electronic noise, percent.
    pub noise_pct: Option<f64>,
    pub hist: Vec<f32>,
}

/// The last `voltage_walk`.
#[derive(Debug, Clone)]
pub struct VoltReport {
    pub channel: String,
    pub population: String,
    pub steps: Vec<VoltStep>,
    pub noise: Result<ElectronicNoise, String>,
    /// Where the robust SD reaches 2.5 x the noise, the median 10 x the noise, and the CV its plateau.
    pub by_spread: Option<f64>,
    pub by_median: Option<f64>,
    pub by_cv: Option<f64>,
    /// The axis runs over asinh(value / unit) from .0 to .1.
    axis: (f64, f64),
    unit: f64,
    pub notes: Vec<String>,
}

const BINS: usize = 240;
/// The ruler's ends in widths of the negatives, before it is cut to what the tubes need.
const RULER: (f64, f64) = (-6.0, 20_000.0);

/// Counts of `u` over equal steps of asinh between `lo` and `hi` (already asinh), lightly smoothed, highest = 1.
fn hist(u: impl Iterator<Item = f64>, lo: f64, hi: f64) -> Vec<f32> {
    let mut h = vec![0f32; BINS];
    for x in u {
        let k = (x.asinh() - lo) / (hi - lo) * BINS as f64;
        if k >= 0.0 && k < BINS as f64 {
            h[k as usize] += 1.0;
        }
    }
    for _ in 0..6 {
        h = (0..BINS).map(|i| 0.25 * h[i.saturating_sub(1)] + 0.5 * h[i] + 0.25 * h[(i + 1).min(BINS - 1)]).collect();
    }
    let top = h.iter().copied().fold(0f32, f32::max).max(1e-9);
    h.iter().map(|v| v / top).collect()
}

/// A tube's histogram in widths (`width` = 2 rSD) above its negatives' median.
pub(super) fn ruler_hist(v: &[f64], neg: f64, width: f64) -> Vec<f32> {
    hist(v.iter().map(|x| (x - neg) / width), RULER.0.asinh(), RULER.1.asinh())
}

impl VoltReport {
    /// `shown`: some of the population's values per file, in the order the files were read.
    pub(super) fn new(channel: &str, population: String, w: &Walk, shown: &[(f64, Vec<f32>)], noise: &Result<ElectronicNoise, String>, skipped: Vec<String>) -> VoltReport {
        let sd = noise.as_ref().ok().map(|n| n.sd);
        let unit = sd.map(|s| 1.5 * s).unwrap_or_else(|| w.steps.iter().map(|s| s.rsd).filter(|s| *s > 0.0).fold(f64::INFINITY, f64::min)).clamp(1e-6, 1e9);
        // `walk` sorts by voltage and keeps the order of files at one voltage: so does this
        let mut shown: Vec<&(f64, Vec<f32>)> = shown.iter().collect();
        shown.sort_by(|a, b| a.0.total_cmp(&b.0));
        let vals: Vec<Vec<f64>> = shown.iter().map(|s| s.1.iter().map(|&x| x as f64).filter(|x| x.is_finite()).collect()).collect();
        let end = |p: f64| vals.iter().map(move |v| sf_core::stats::percentile(v, p));
        let band = sd.map_or(0.0, |s| 2.5 * s);
        let lo = (end(0.5).fold(f64::INFINITY, f64::min).min(-1.3 * band) / unit).asinh();
        let hi = (end(99.5).fold(f64::NEG_INFINITY, f64::max).max(1.3 * band) / unit).asinh().max(lo + 1.0);
        // room for the brightest step's far side
        let hi = hi + 0.04 * (hi - lo);
        let on: Vec<_> = w.steps.iter().filter(|s| s.saturated <= 0.01).collect();
        let at = |y: &dyn Fn(&sf_core::voltwalk::WalkStep) -> f64, t: f64| sf_core::stain::voltage_reaching(&on.iter().map(|s| (s.voltage, y(s))).collect::<Vec<_>>(), t);
        VoltReport {
            channel: channel.to_string(),
            population,
            steps: w
                .steps
                .iter()
                .zip(&vals)
                .map(|(s, v)| VoltStep { voltage: s.voltage, rcv: s.rcv, saturated: s.saturated, noise_pct: sd.map(|n| (100.0 * n * n / (s.rsd * s.rsd)).min(100.0)), hist: hist(v.iter().map(|x| x / unit), lo, hi) })
                .collect(),
            noise: noise.clone(),
            by_spread: sd.and_then(|n| at(&|s| s.rsd, 2.5 * n)),
            by_median: sd.and_then(|n| at(&|s| s.median, 10.0 * n)),
            by_cv: w.recommended,
            axis: (lo, hi),
            unit,
            notes: w.notes.iter().cloned().chain((!skipped.is_empty()).then(|| format!("Not used: {}", skipped.join("; ")))).collect(),
        }
    }
}

/// 1,234 / 57 / 4.2
pub(super) fn nice(v: f64) -> String {
    if !v.is_finite() {
        "-".into()
    } else if v.abs() >= 100.0 {
        format!("{}{}", if v < 0.0 { "-" } else { "" }, thousands(v.abs().round() as usize))
    } else if v.abs() >= 10.0 {
        format!("{v:.0}")
    } else {
        format!("{v:.1}")
    }
}

fn ink() -> Color32 {
    theme::plot_ink()
}

/// A histogram standing on `base`, `tall` high, from x0 to x1; quads rather than one polygon, which must be convex.
fn ridge(p: &egui::Painter, h: &[f32], x0: f32, x1: f32, base: f32, tall: f32, fill: Color32, line: Color32) {
    let x = |i: usize| x0 + (x1 - x0) * (i as f32 + 0.5) / h.len() as f32;
    let mut mesh = egui::Mesh::default();
    for (i, v) in h.iter().enumerate() {
        mesh.colored_vertex(Pos2::new(x(i), base), fill);
        mesh.colored_vertex(Pos2::new(x(i), base - v * tall), fill);
        if i > 0 {
            let k = 2 * i as u32;
            mesh.add_triangle(k - 2, k - 1, k);
            mesh.add_triangle(k - 1, k, k + 1);
        }
    }
    p.add(egui::Shape::mesh(mesh));
    p.add(egui::Shape::line(h.iter().enumerate().map(|(i, v)| Pos2::new(x(i), base - v * tall)).collect(), Stroke::new(1.0_f32, line)));
}

fn body() -> Color32 {
    ink().gamma_multiply(0.28)
}
fn faint() -> Color32 {
    ink().gamma_multiply(0.12)
}
fn small(s: f32) -> FontId {
    FontId::proportional(s)
}

/// One row that can be chosen: its background, and whether it was clicked (or Enter / Space pressed on it).
fn row_hit(ui: &mut egui::Ui, id: egui::Id, rect: Rect, on: bool, says: &str) -> bool {
    let r = ui.interact(rect, id, Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
    r.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, on, says));
    if on || r.hovered() || r.has_focus() {
        ui.painter().rect_filled(rect, 3.0_f32, if on { theme::accent().gamma_multiply(0.16) } else { theme::hover() });
    }
    if r.has_focus() {
        ui.painter().rect_stroke(rect, 3.0_f32, Stroke::new(1.0_f32, theme::accent()));
    }
    r.clicked()
}

fn facts(ui: &mut egui::Ui, id: &str, rows: &[(&str, String)]) {
    egui::Grid::new(id).num_columns(2).spacing([10.0, 3.0]).show(ui, |ui| {
        for (k, v) in rows {
            ui.label(RichText::new(*k).color(theme::muted()).size(12.0));
            ui.add(egui::Label::new(RichText::new(v.as_str()).size(12.0)).wrap());
            ui.end_row();
        }
    });
}

/// "FITC single.fcs" -> what tells it from the others, without the extension.
fn tube_name(r: &StainRow) -> &str {
    r.name.strip_suffix(".fcs").unwrap_or(&r.name)
}

impl App {
    // ---------------------------------------------------------------- Brightness

    pub(super) fn brightness_reason(&self) -> Option<&'static str> {
        let any = (0..self.session.samples().len()).any(|i| {
            let s = self.session.sample(i);
            crate::comp_auto::detector_from_name(&s.name, &super::comp_view::fluor_detectors(s.base_channels())).is_some()
        });
        (!any).then_some("Load single-stain tubes named after their dye first")
    }

    pub(super) fn brightness_inputs(&mut self, ui: &mut egui::Ui) {
        theme::section(ui, "Tubes");
        let mut pop = self.assays.b_population.clone();
        self.pop_combo(ui, "as_br_pop", "Cells", &mut pop);
        self.assays.b_population = pop;
        let names: Vec<String> = self.session.samples().iter().map(|s| s.name.trim_end_matches(".fcs").to_string()).collect();
        ui.horizontal(|ui| {
            ui.label("Unstained");
            let cur = self.assays.b_unstained.map_or("Found by its name".to_string(), |i| names[i].clone());
            theme::combo("as_br_un").width(170.0).selected_text(cur).show_ui(ui, |ui| {
                ui.selectable_value(&mut self.assays.b_unstained, None, "Found by its name");
                for (i, n) in names.iter().enumerate() {
                    ui.selectable_value(&mut self.assays.b_unstained, Some(i), n.as_str());
                }
            });
        });
        let mut same = self.assays.same_antigen;
        if ui.checkbox(&mut same, "Every tube stains the same marker").changed() {
            self.assays.same_antigen = same;
            if let Some(b) = &mut self.assays.bright {
                b.regrade(same);
            }
        }
        theme::caption(ui, "Tick it only if that is true: a denser marker looks like a brighter dye.");
        theme::section(ui, "Tube");
        let row = self.assays.bright.as_ref().and_then(|b| b.rows.get(self.assays.b_pick?));
        let Some(r) = row else {
            theme::caption(ui, "Click a tube to read its numbers.");
            return;
        };
        let mut f = vec![
            ("Tube", format!("{}, {}", tube_name(r), r.channel)),
            ("Positive median", nice(r.sep.median_pos)),
            ("Negative median", nice(r.sep.median_neg)),
            ("Negatives, robust SD", nice(r.sep.rsd_neg)),
            ("Stain index", nice(r.sep.stain_index)),
            ("Separation index", r.sep.separation_index.map_or("-".into(), nice)),
            ("Events + / −", format!("{} / {}", thousands(r.sep.n_pos), thousands(r.sep.n_neg))),
        ];
        if let Some(c) = r.cut {
            f.push(("Positive from", format!("{} ({})", nice(c), if r.from_unstained { "unstained tube" } else { "automatic cut" })));
        }
        if let Some(w) = r.neg_width {
            f.push(("Width against unstained", format!("{w:.1}×")));
        }
        facts(ui, "as_br_facts", &f);
    }

    pub(super) fn brightness_view(&mut self, ui: &mut egui::Ui) {
        let Some(r) = self.assays.bright.clone() else {
            return self.empty_state(ui, "How far each dye stands off its own negatives, from the single-stain tubes");
        };
        let mut pick = self.assays.b_pick;
        Self::qc_panel(ui, &format!("Brightness of {} dyes in {}", r.rows.len(), r.population), "stain_index", |ui| {
            if ui.button("Copy table").clicked() {
                ui.ctx().copy_text(r.tsv());
            }
            ui.add_space(4.0);
            ruler(ui, &r, &mut pick);
        });
        self.assays.b_pick = pick;
        for x in r.rows.iter().filter(|x| x.unclean()) {
            ui.add(egui::Label::new(RichText::new(format!("{}: its negatives spread {:.1} times as wide as the unstained tube. Stained cells are probably among them, which makes its stain index read too low. Gate the clean cells first.", tube_name(x), x.neg_width.unwrap_or(0.0))).color(theme::warn()).size(12.0)).wrap());
        }
        if r.same && r.rows.iter().all(|x| x.grade.is_none()) {
            theme::caption(ui, "No 1 to 5 brightness: it needs five or more dyes whose stain indexes differ at least twofold.");
        }
        if !r.left.is_empty() {
            theme::caption(ui, format!("Left out: {}.", r.left.join("; ")));
        }
    }

    // ---------------------------------------------------------------- Voltage

    pub(super) fn voltage_reason(&self) -> Option<&'static str> {
        let det = self.assays.v_channel.strip_prefix(crate::sample::COMP_PREFIX).unwrap_or(&self.assays.v_channel);
        let mut v: Vec<f64> = self
            .session
            .samples()
            .iter()
            .filter_map(|s| {
                let kw = |k: &str| s.keywords.iter().find(|(key, _)| key.trim().eq_ignore_ascii_case(k)).map(|(_, v)| v.trim());
                let j = (1..=s.n_base).find(|j| kw(&format!("$P{j}N")) == Some(det))?;
                kw(&format!("$P{j}V"))?.parse().ok()
            })
            .collect();
        v.sort_by(f64::total_cmp);
        v.dedup();
        (v.len() < 3).then_some("Load the same dim cells or beads at three or more voltages first")
    }

    pub(super) fn voltage_inputs(&mut self, ui: &mut egui::Ui) {
        theme::section(ui, "Walk");
        let mut c = self.assays.v_channel.clone();
        self.channel_combo(ui, "as_v_chan", &mut c);
        self.assays.v_channel = c;
        let mut pop = self.assays.v_population.clone();
        self.pop_combo(ui, "as_v_pop", "Dim cells", &mut pop);
        self.assays.v_population = pop;
        theme::caption(ui, "Dim cells or beads, the same at every voltage. The voltages are read from the files.");
        if let Some(r) = &self.assays.volt {
            theme::section(ui, "Lowest voltage by");
            let v = |x: Option<f64>| x.map_or("not in this walk".to_string(), |v| format!("{v:.0} V"));
            facts(ui, "as_v_facts", &[("Spread 2.5 × noise", v(r.by_spread)), ("Median 10 × noise", v(r.by_median)), ("CV levels off", v(r.by_cv))]);
        }
    }

    pub(super) fn voltage_view(&mut self, ui: &mut egui::Ui) {
        let Some(r) = self.assays.volt.clone() else {
            return self.empty_state(ui, "The lowest voltage at which dim cells are clear of the detector's own noise");
        };
        Self::qc_panel(ui, &format!("Voltage walk of {} on {}", r.channel, r.population), "voltage_walk", |ui| walk_plot(ui, &r));
        match (&r.noise, r.by_spread) {
            (Ok(_), Some(v)) => theme::caption(ui, format!("Above {v:.0} V electronic noise is under 16 % of the spread of the dim cells. Set the detector there or higher, as long as the brightest cells stay on scale.")),
            (Ok(_), None) if r.steps.first().and_then(|s| s.noise_pct).is_some_and(|p| p <= 16.0) => theme::caption(ui, "The dim cells are clear of the electronic noise at every voltage of this walk."),
            (Ok(_), None) => theme::caption(ui, "The dim cells stay in the electronic noise at every voltage of this walk: walk higher."),
            (Err(e), _) => theme::caption(ui, format!("Electronic noise: {e}.")),
        }
        if r.noise.as_ref().is_ok_and(|n| n.worst > 0.25) {
            ui.label(RichText::new("The walk does not follow the noise model well, so take these voltages as rough.").color(theme::warn()).size(12.0));
        }
        for n in &r.notes {
            theme::caption(ui, format!("{n}."));
        }
    }
}

impl BrightReport {
    fn regrade(&mut self, same: bool) {
        self.same = same;
        let g = sf_core::stain::grades(&self.rows.iter().map(|r| if same && !r.unclean() { r.sep.stain_index } else { f64::NAN }).collect::<Vec<_>>());
        self.rows.iter_mut().zip(g).for_each(|(r, g)| r.grade = g);
    }

    pub(super) fn tsv(&self) -> String {
        let mut t = "Tube\tDetector\tStain index\tSeparation index\tPositive median\tNegative median\tNegatives robust SD\tPositive events\tNegative events\tWidth against unstained\tBrightness 1-5\n".to_string();
        for r in &self.rows {
            let o = |v: Option<f64>| v.map_or(String::new(), |v| format!("{v:.3}"));
            t.push_str(&format!("{}\t{}\t{:.3}\t{}\t{:.3}\t{:.3}\t{:.3}\t{}\t{}\t{}\t{}\n", tube_name(r), r.channel, r.sep.stain_index, o(r.sep.separation_index), r.sep.median_pos, r.sep.median_neg, r.sep.rsd_neg, r.sep.n_pos, r.sep.n_neg, o(r.neg_width), r.grade.map_or(String::new(), |g| g.to_string())));
        }
        t
    }
}

/// Every tube on one ruler: 0 is its negatives' median, 1 is one width of them (2 robust SD).
fn ruler(ui: &mut egui::Ui, r: &BrightReport, pick: &mut Option<usize>) {
    const RH: f32 = 34.0;
    let (l, rt) = (150.0_f32, 118.0_f32);
    let top = if r.same { 28.0 } else { 6.0 };
    let w = ui.available_width().clamp(420.0, 1080.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, top + r.rows.len() as f32 * RH + 40.0), Sense::hover());
    super::picture::here(ui, "stain ruler", "Stain index of every tube", rect);
    let (x0, x1, bot) = (rect.left() + l, rect.right() - rt, rect.top() + top + r.rows.len() as f32 * RH + 4.0);
    let (a0, a1) = (RULER.0.asinh(), RULER.1.asinh());
    // cut the ruler where the brightest tube's cells end
    let last = r.rows.iter().filter_map(|t| t.hist.iter().rposition(|v| *v > 0.004)).max().unwrap_or(BINS - 1).max(BINS / 3);
    let shown = (last + 4).min(BINS);
    let hi = a0 + (a1 - a0) * shown as f64 / BINS as f64;
    let x = |u: f64| x0 + (x1 - x0) * ((u.asinh() - a0) / (hi - a0)) as f32;
    let p = ui.painter_at(rect.expand(1.0));
    let ok: Vec<f64> = r.rows.iter().filter(|t| t.grade.is_some()).map(|t| t.sep.stain_index.log10()).collect();
    if let (Some(lo), Some(up)) = (ok.iter().copied().reduce(f64::min), ok.iter().copied().reduce(f64::max)) {
        let edge = |k: usize| x(10f64.powf(lo + (up - lo) * k as f64 / 5.0));
        for k in 0..5 {
            let band = Rect::from_min_max(Pos2::new(edge(k), rect.top() + top - 4.0), Pos2::new(edge(k + 1), bot));
            p.rect_filled(band, 0.0_f32, theme::accent().gamma_multiply(if k % 2 == 0 { 0.10 } else { 0.05 }));
            p.text(Pos2::new(band.center().x, rect.top() + top - 8.0), Align2::CENTER_BOTTOM, k + 1, small(12.0), ink());
        }
        p.text(Pos2::new(edge(0) - 8.0, rect.top() + top - 8.0), Align2::RIGHT_BOTTOM, "brightness", small(11.0), theme::muted());
    }
    p.extend(egui::Shape::dashed_line(&[Pos2::new(x(0.0), rect.top() + top), Pos2::new(x(0.0), bot)], Stroke::new(1.0_f32, theme::plot_axis()), 3.0, 3.0));
    for (i, t) in r.rows.iter().enumerate() {
        let base = rect.top() + top + (i + 1) as f32 * RH;
        let (bad, on) = (t.unclean(), *pick == Some(i));
        let hit = Rect::from_min_max(Pos2::new(rect.left(), base - RH + 2.0), Pos2::new(rect.right(), base + 1.0));
        if row_hit(ui, ui.id().with(("ruler", i)), hit, on, &format!("{}, stain index {}", tube_name(t), nice(t.sep.stain_index))) {
            *pick = if on { None } else { Some(i) };
        }
        let name = ui.painter().layout(tube_name(t).to_string(), small(12.0), ink(), l - 16.0);
        let name = if name.rows.len() > 1 { ui.painter().layout_no_wrap(format!("{}…", tube_name(t).chars().take(18).collect::<String>()), small(12.0), ink()) } else { name };
        p.galley(Pos2::new(x0 - 12.0 - name.size().x, base - 25.0), name, ink());
        p.text(Pos2::new(x0 - 12.0, base + 1.0), Align2::RIGHT_BOTTOM, &t.channel, small(10.5), theme::muted());
        ridge(&p, &t.hist[..shown], x0, x1, base, RH - 7.0, if bad { faint() } else { body() }, if bad { ink().gamma_multiply(0.4) } else { ink() });
        p.vline(x(t.sep.stain_index), base - RH + 4.0..=base, Stroke::new(1.6_f32, if bad { theme::muted() } else { theme::accent() }));
        let tx = x1 + 12.0;
        if bad {
            p.text(Pos2::new(tx, base - 11.0), Align2::LEFT_BOTTOM, "too low", small(12.0), theme::warn());
            p.text(Pos2::new(tx, base + 1.0), Align2::LEFT_BOTTOM, format!("negatives {:.1}× wide", t.neg_width.unwrap_or(0.0)), small(10.5), theme::muted());
        } else {
            p.text(Pos2::new(tx, base - 4.0), Align2::LEFT_BOTTOM, nice(t.sep.stain_index), small(13.0), ink());
            if let Some(g) = t.grade {
                p.text(Pos2::new(rect.right() - 4.0, base - 4.0), Align2::RIGHT_BOTTOM, format!("{g} of 5"), small(12.0), ink());
            }
        }
    }
    p.hline(x0..=x1, bot, Stroke::new(1.0_f32, ink()));
    for u in [0.0, 1.0, 10.0, 100.0, 1000.0, 10_000.0].into_iter().filter(|u| x(*u) <= x1) {
        p.vline(x(u), bot..=bot + 4.0, Stroke::new(1.0_f32, ink()));
        p.text(Pos2::new(x(u), bot + 5.0), Align2::CENTER_TOP, thousands(u as usize), small(11.0), ink());
    }
    p.text(Pos2::new((x0 + x1) / 2.0, bot + 19.0), Align2::CENTER_TOP, "Widths of the negatives above the negatives (stain index)", small(11.5), theme::muted());
}

/// The dim cells at each voltage, lowest first, over the band of electronic noise (2.5 SD each side).
fn walk_plot(ui: &mut egui::Ui, r: &VoltReport) {
    const RH: f32 = 36.0;
    let w = ui.available_width().clamp(420.0, 1080.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 20.0 + r.steps.len() as f32 * RH + 40.0), Sense::hover());
    super::picture::here(ui, "voltage walk", "Dim cells at each voltage", rect);
    let (x0, x1, top) = (rect.left() + 72.0, rect.right() - 170.0, rect.top() + 20.0);
    let bot = top + r.steps.len() as f32 * RH;
    let x = |v: f64| x0 + (x1 - x0) * (((v / r.unit).asinh() - r.axis.0) / (r.axis.1 - r.axis.0)) as f32;
    let p = ui.painter_at(rect);
    if let Ok(n) = &r.noise {
        let band = Rect::from_min_max(Pos2::new(x(-2.5 * n.sd), top - 14.0), Pos2::new(x(2.5 * n.sd), bot));
        p.rect_filled(band, 0.0_f32, theme::warn().gamma_multiply(0.14));
        p.text(Pos2::new(band.center().x, top - 13.0), Align2::CENTER_TOP, "electronic noise", small(10.5), theme::muted());
    }
    for (t, at) in [("noise share", rect.right() - 86.0), ("robust CV", rect.right() - 6.0)] {
        p.text(Pos2::new(at, top - 13.0), Align2::RIGHT_TOP, t, small(10.5), theme::muted());
    }
    for (i, s) in r.steps.iter().enumerate() {
        let base = top + (i + 1) as f32 * RH;
        let dim = s.noise_pct.is_some_and(|n| n > 16.0) || s.saturated > 0.01;
        ridge(&p, &s.hist, x0, x1, base, RH - 8.0, if dim { faint() } else { body() }, if dim { ink().gamma_multiply(0.45) } else { ink() });
        p.text(Pos2::new(x0 - 10.0, base - 3.0), Align2::RIGHT_BOTTOM, format!("{} V", s.voltage), small(12.0), ink());
        let share = if s.saturated > 0.01 { "off scale".into() } else { s.noise_pct.map_or("-".into(), |n| if n < 1.0 { "<1 %".into() } else { format!("{n:.0} %") }) };
        p.text(Pos2::new(rect.right() - 86.0, base - 3.0), Align2::RIGHT_BOTTOM, share, small(12.0), if s.saturated > 0.01 { theme::warn() } else { ink() });
        p.text(Pos2::new(rect.right() - 6.0, base - 3.0), Align2::RIGHT_BOTTOM, if s.rcv.is_finite() { format!("{:.1} %", s.rcv) } else { "-".into() }, small(12.0), ink());
    }
    // the crossing lies between two rows, as far along as the voltage is between theirs
    if let Some(v) = r.by_spread {
        if let Some(i) = r.steps.windows(2).position(|w| w[0].voltage <= v && v <= w[1].voltage && w[1].voltage > w[0].voltage) {
            let f = (v - r.steps[i].voltage) / (r.steps[i + 1].voltage - r.steps[i].voltage);
            let y = top + RH * (i as f32 + 1.0 + f as f32);
            p.hline(x0..=rect.right(), y, Stroke::new(1.6_f32, theme::accent()));
            // over the noise, where the cells have left
            p.text(Pos2::new(x0 + 4.0, y - 3.0), Align2::LEFT_BOTTOM, format!("{v:.0} V: clear of the noise"), small(12.0), theme::accent());
        }
    }
    p.hline(x0..=x1, bot, Stroke::new(1.0_f32, ink()));
    let mut taken = f32::NEG_INFINITY;
    for v in [-1000.0, 0.0, 100.0, 1000.0, 10_000.0, 100_000.0, 1_000_000.0] {
        let at = x(v);
        if at < x0 || at > x1 || at - taken < 44.0 {
            continue;
        }
        taken = at;
        p.vline(at, bot..=bot + 4.0, Stroke::new(1.0_f32, ink()));
        p.text(Pos2::new(at, bot + 5.0), Align2::CENTER_TOP, nice(v).replace("0.0", "0"), small(11.0), ink());
    }
    p.text(Pos2::new((x0 + x1) / 2.0, bot + 19.0), Align2::CENTER_TOP, &r.channel, small(11.5), theme::muted());
}

// -------------------------------------------------------------------- the negatives alone and in the panel

/// Dyes whose negatives stay under this many times their own width are only counted.
const SHOW_FROM: f64 = 1.5;

/// The removal that helps dye `j` most: (its factor then, the dye removed).
pub(super) fn best_removal(h: &Hotspots, j: usize) -> Option<(f64, usize)> {
    (0..h.sif.len()).filter(|&q| q != j).map(|q| (h.without(j, q), q)).filter(|x| x.0.is_finite()).min_by(|a, b| a.0.total_cmp(&b.0))
}

/// How many times wider each dye's negatives get in the panel: the dye alone filled, in the panel outlined, both at
/// their true relative width and equal area. `m` is detectors x dyes. A click shows which removal helps most.
pub(super) fn spread_widths(ui: &mut egui::Ui, salt: &str, names: &[String], m: &[f64], d: usize) {
    let f = names.len();
    // solved once per panel, not once per frame
    let key = {
        use std::hash::{Hash, Hasher};
        let mut s = std::collections::hash_map::DefaultHasher::new();
        (names, d).hash(&mut s);
        m.iter().for_each(|v| v.to_bits().hash(&mut s));
        s.finish()
    };
    let id = ui.id().with(("spread_widths", salt));
    let kept: Option<(u64, std::sync::Arc<Result<Hotspots, String>>)> = ui.data(|x| x.get_temp(id));
    let h = match kept {
        Some((k, h)) if k == key => h,
        _ => {
            let h = std::sync::Arc::new(sf_core::panel::hotspots(m, d, f).map_err(|e| e.0));
            ui.data_mut(|x| x.insert_temp(id, (key, h.clone())));
            h
        }
    };
    let h = match h.as_ref() {
        Ok(h) => h,
        Err(e) => return theme::caption(ui, format!("Not possible for this panel: {e}.")),
    };
    if h.sif.iter().any(|s| !s.is_finite()) {
        ui.label(RichText::new("These dyes cannot be told apart together: two or more look the same to the detectors, or there are more dyes than detectors.").color(theme::warn()).size(12.0));
        return;
    }
    let mut hot: Vec<usize> = (0..f).filter(|&j| h.sif[j] >= SHOW_FROM).collect();
    hot.sort_by(|&a, &b| h.sif[b].total_cmp(&h.sif[a]));
    if hot.is_empty() {
        return theme::caption(ui, format!("All {f} dyes keep their negatives under {SHOW_FROM} times the width they have alone."));
    }
    let pid = id.with("pick");
    let mut pick: Option<String> = ui.data(|x| x.get_temp(pid)).unwrap_or_default();
    const RH: f32 = 38.0;
    let w = ui.available_width().clamp(420.0, 1080.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, hot.len() as f32 * RH + 4.0), Sense::hover());
    super::picture::here(ui, "spread by dye", "Spread by dye", rect);
    let left = rect.left() + (0.2 * w).clamp(110.0, 170.0);
    let widest = h.sif[hot[0]].min(12.0);
    // 3 SD of the widest outline fill the field; a dye alone never shrinks below 3 px of SD
    let field = 0.38 * w;
    let sd = (field / (6.0 * widest as f32)).clamp(3.0, 12.0);
    let cx = left + 12.0 + field / 2.0;
    let p = ui.painter_at(rect);
    for (k, &j) in hot.iter().enumerate() {
        let (s, base) = (h.sif[j], rect.top() + (k + 1) as f32 * RH - 4.0);
        let on = pick.as_deref() == Some(names[j].as_str());
        let hit = Rect::from_min_max(Pos2::new(rect.left(), base - RH + 6.0), Pos2::new(rect.right(), base + 3.0));
        if row_hit(ui, id.with(j), hit, on, &format!("{} spreads {s:.1} times", names[j])) {
            pick = if on { None } else { Some(names[j].clone()) };
            ui.data_mut(|x| x.insert_temp(pid, pick.clone()));
        }
        p.text(Pos2::new(left, base - 8.0), Align2::RIGHT_BOTTOM, &names[j], small(12.0), ink());
        let bell = |sd: f32, tall: f32| (0..=80).map(|i| (i as f32 - 40.0) / 40.0 * 3.0).map(|z| (z * sd, tall * (-0.5 * z * z).exp())).collect::<Vec<_>>();
        let tall = RH - 12.0;
        let alone: Vec<f32> = bell(sd, 1.0).iter().map(|q| q.1).collect();
        ridge(&p, &alone, cx - 3.0 * sd, cx + 3.0 * sd, base, tall, body(), ink());
        let k = s.min(12.0) as f32;
        let clip = p.with_clip_rect(Rect::from_x_y_ranges(left + 8.0..=left + 16.0 + field, rect.y_range()));
        clip.add(egui::Shape::line(bell(sd * k, tall / k).into_iter().map(|(x, y)| Pos2::new(cx + x, base - y)).collect(), Stroke::new(1.8_f32, if s >= SIF_MODERATE { theme::warn() } else { theme::accent() })));
        let tx = left + field + 30.0;
        p.text(Pos2::new(tx, base - 8.0), Align2::LEFT_BOTTOM, format!("{s:.1}×"), small(13.0), if s >= SIF_MODERATE { theme::warn() } else { ink() });
        let says = match best_removal(h, j).filter(|_| on) {
            Some((left, q)) => format!("without {}: {left:.1}×", names[q]),
            None if h.with[j].is_empty() => "from several dyes together".to_string(),
            None => format!("with {}", h.with[j].iter().take(2).map(|&q| names[q].as_str()).collect::<Vec<_>>().join(" and ")),
        };
        p.text(Pos2::new(tx + 52.0, base - 8.0), Align2::LEFT_BOTTOM, says, small(12.0), if on { ink() } else { theme::muted() });
    }
    let rest = f - hot.len();
    theme::caption(
        ui,
        format!("Filled: the dye alone. Outline: the same cells in a panel of {f} dyes.{} Click a dye to see which change helps it most. Predicted from the signatures; often up to twice what is measured.", if rest > 0 { format!(" The other {rest} stay under {SHOW_FROM}×.") } else { String::new() }),
    );
}
