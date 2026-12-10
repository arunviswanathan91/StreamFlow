//! QC: which files were acquired badly, and why. Every number comes from the functions behind the agents' tools:
//! the score and its cause from `crate::fcs_diag::qc_score` (as `run_qc`), the QC pass population through
//! `put_qc_pass` (as `run_qc` with create_gate), the Instrument dock from `report_among` (as `fcs_diagnostics`), and
//! the other views from `lj_report` (`levey_jennings`), `bead_report` (`bead_qc`), `limits_report`
//! (`detection_limits`) and `library_report` (`check_spectral_library`).

use super::assistant_beadqc::{is_scatter_or_time, BeadChannel, LjReport};
use super::assistant_ep17::{pct, LimitsReport};
use super::assistant_qc::{clean_sample, qc_trace, QcTrace, CLEAN_METHODS};
use super::assistant_speclib::LibraryReport;
use super::assistant_tools::fmt_val;
use super::docks::Side;
use super::{theme, App};
use crate::density::{PlotKind, PlotStyle};
use crate::fcs_diag::QcScore;
use crate::layout::{collect, BatchRequest, View};
use crate::plot_figure::{plot_figure, PlotSpec};
use eframe::egui::{self, Align, Color32, Layout, RichText, TextureHandle, TextureOptions};
use sf_gating::GateTree;

type R<T> = Result<T, String>;

/// The population `run_qc` makes from the passing events.
pub const QC_PASS: &str = "QC pass";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum QcView {
    #[default]
    Score,
    Cleaning,
    LeveyJennings,
    Bead,
    Limits,
    Library,
}

impl QcView {
    pub const ALL: [QcView; 6] = [QcView::Score, QcView::Cleaning, QcView::LeveyJennings, QcView::Bead, QcView::Limits, QcView::Library];

    pub fn label(self) -> &'static str {
        match self {
            QcView::Score => "Score",
            QcView::Cleaning => "Cleaning",
            QcView::LeveyJennings => "Levey-Jennings",
            QcView::Bead => "Bead QC",
            QcView::Limits => "Detection limits",
            QcView::Library => "Spectral library",
        }
    }
}

/// What the QC screen holds between frames.
#[derive(Default)]
pub struct State {
    pub view: QcView,
    /// `qc_score` of every file, lowest first (the passing-event masks are dropped once used).
    pub scores: Vec<(usize, QcScore)>,
    /// The file shown in the centre and the Instrument dock.
    pub picked: Option<usize>,
    /// Run QC also makes the QC pass population (`run_qc` with create_gate).
    pub make_gate: bool,
    pub note: Option<String>,
    pic: Option<(usize, R<TextureHandle>)>,
    diag: Option<(usize, String)>,
    /// The population the bead, Levey-Jennings and detection-limit views read (empty: All Events).
    pub population: Vec<String>,
    /// Levey-Jennings: a tick per sample (the runs, in sample order), the metric, the baseline runs (0: all).
    pub runs: Vec<bool>,
    pub rcv: bool,
    pub baseline: usize,
    pub(crate) lj: Option<(Vec<usize>, R<LjReport>)>,
    /// Bead QC: the bead file and the expected number of peaks (0: found from the data).
    pub bead_sample: usize,
    pub bead_peaks: usize,
    pub(crate) bead: Option<(usize, R<Vec<BeadChannel>>)>,
    /// Detection limits: each sample's role (0 not used, 1 blank, 2 low-level replicate) and the CV target in %.
    pub roles: Vec<u8>,
    pub cv: f64,
    pub(crate) limits: Option<R<LimitsReport>>,
    /// Spectral library: the .sfl file and the tolerance.
    pub lib_path: String,
    pub tol: f64,
    pub(crate) lib: Option<R<LibraryReport>>,
    /// Cleaning: the method (index into `CLEAN_METHODS`) and the last result as (sample, method, keep mask, what each
    /// part removed, the run's trace).
    pub clean_method: usize,
    pub(crate) cleaned: Option<(usize, usize, R<(Vec<bool>, String, QcTrace)>)>,
    /// Before and after cleaning: the two channels of the paired plots (empty: forward against side scatter) and the
    /// last figure as (sample, method, axes, picture and the channels' changes).
    pub ba_axes: Option<(String, String)>,
    pub(crate) ba: Option<(usize, usize, Option<(String, String)>, R<(TextureHandle, crate::qc_compare::BeforeAfter)>)>,
}

impl State {
    /// The Instrument dock's text and the sample it is for.
    #[cfg(test)]
    pub(crate) fn diag_text(&self) -> Option<(usize, &str)> {
        self.diag.as_ref().map(|d| (d.0, d.1.as_str()))
    }
}

/// The score bar's colour: below 80 bad, below 95 a warning, else good.
fn score_colour(v: f64) -> Color32 {
    if v < 80.0 {
        if theme::is_dark() {
            Color32::from_rgb(0xE0, 0x6C, 0x75)
        } else {
            Color32::from_rgb(0xB4, 0x23, 0x2F)
        }
    } else if v < 95.0 {
        theme::warn()
    } else {
        theme::good()
    }
}

const SCORE_TIP: &str = "100 - % margin/saturated events - % events in flow-rate slices flagged by the generalized ESD test - 5 per channel whose signal drifts 1.2-fold or more over the run (at most 20).";

impl App {
    fn qc_sync(&mut self) {
        let n = self.session.samples().len();
        let q = &mut self.qc;
        if q.runs.len() != n {
            q.runs = vec![true; n];
        }
        if q.roles.len() != n {
            q.roles = vec![0; n];
        }
        if q.cv <= 0.0 {
            q.cv = 20.0;
        }
        if q.tol <= 0.0 || q.tol >= 1.0 {
            q.tol = 0.03;
        }
        q.bead_sample = q.bead_sample.min(n.saturating_sub(1));
        if q.scores.iter().any(|(s, _)| *s >= n) {
            q.scores.clear();
            q.picked = None;
        }
        if q.picked.is_some_and(|p| p >= n) {
            q.picked = None;
        }
        if q.picked.is_none() && n > 0 {
            q.picked = Some(q.scores.first().map_or(0, |s| s.0));
        }
    }

    /// Why a view cannot run on this workspace (None when it can).
    pub(crate) fn qc_view_reason(&self, v: QcView) -> Option<&'static str> {
        let n = self.session.samples().len();
        match v {
            _ if n == 0 => Some("Load samples first"),
            QcView::LeveyJennings if n < 3 => Some("Needs one bead tube per run, three runs or more"),
            QcView::Limits if n < 2 => Some("Needs blank samples and low-level replicates (CLSI EP17)"),
            QcView::Library if self.spec.model.is_none() => Some("Needs an unmixing model (Spectral Unmixing) to compare with a saved library"),
            _ => None,
        }
    }

    /// The toolbar's view selector; a view that cannot run is greyed with its reason.
    pub(super) fn qc_view_tabs(&mut self, ui: &mut egui::Ui) {
        // the tabs that fit before the panel buttons; the rest fold into More (the picked one always shows)
        let font = egui::TextStyle::Button.resolve(ui.style());
        let pad = 2.0 * ui.spacing().button_padding.x + ui.spacing().item_spacing.x;
        let width = |v: QcView| ui.fonts(|f| f.layout_no_wrap(v.label().to_string(), font.clone(), Color32::WHITE).size().x) + pad;
        let more_w = width(QcView::Score).max(70.0);
        let total: f32 = QcView::ALL.iter().map(|&v| width(v)).sum();
        let room = ui.available_width();
        let (mut shown, mut folded) = (Vec::new(), Vec::new());
        if total <= room {
            shown = QcView::ALL.to_vec();
        } else {
            let mut used = more_w + width(self.qc.view);
            for v in QcView::ALL {
                if v == self.qc.view || (folded.is_empty() && used + width(v) <= room) {
                    if v != self.qc.view {
                        used += width(v);
                    }
                    shown.push(v);
                } else {
                    folded.push(v);
                }
            }
        }
        for v in shown {
            let reason = self.qc_view_reason(v);
            let r = ui.add_enabled(reason.is_none(), egui::SelectableLabel::new(self.qc.view == v, v.label()));
            let r = match reason {
                Some(why) => r.on_disabled_hover_text(why),
                None => r,
            };
            if r.clicked() {
                self.qc.view = v;
            }
        }
        if !folded.is_empty() {
            ui.menu_button("More", |ui| {
                for v in folded {
                    let reason = self.qc_view_reason(v);
                    let r = ui.add_enabled(reason.is_none(), egui::Button::new(v.label()));
                    let r = match reason {
                        Some(why) => r.on_disabled_hover_text(why),
                        None => r,
                    };
                    if r.clicked() {
                        self.qc.view = v;
                        ui.close_menu();
                    }
                }
            });
        }
    }

    /// Run QC: `qc_score` of every file (as `run_qc`), lowest first; with the QC pass gate ticked the passing events
    /// become a 'QC pass' population under All Events on every sample, one undo step each.
    pub(crate) fn run_qc_screen(&mut self) {
        let n = self.session.samples().len();
        let mut out = Vec::with_capacity(n);
        let (mut made, mut errs) = (0, Vec::new());
        for si in 0..n {
            let mut q = crate::fcs_diag::qc_score(self.session.sample(si));
            if self.qc.make_gate {
                match self.put_qc_pass(si, &q.keep, QC_PASS) {
                    Ok(()) => made += 1,
                    Err(e) => errs.push(format!("sample {si}: {e}")),
                }
            }
            q.keep = Vec::new();
            out.push((si, q));
        }
        out.sort_by(|a, b| a.1.score.total_cmp(&b.1.score).then(a.0.cmp(&b.0)));
        let q = &mut self.qc;
        q.picked = out.first().map(|s| s.0);
        q.scores = out;
        q.pic = None;
        q.diag = None;
        q.view = QcView::Score;
        let mut msg = format!("Scored {n} file(s).");
        if self.qc.make_gate {
            msg.push_str(&format!(" '{QC_PASS}' made (or updated in place) in {made} sample(s), one undo step each."));
        }
        if !errs.is_empty() {
            msg.push_str(&format!(" Not made: {}.", errs.join("; ")));
        }
        self.status = msg.clone();
        self.qc.note = Some(msg);
    }

    /// The QC screen.
    pub(super) fn qc_screen(&mut self, ui: &mut egui::Ui) {
        if self.session.samples().is_empty() {
            ui.centered_and_justified(|ui| ui.label(RichText::new("Load samples first.").color(theme::muted())));
            return;
        }
        self.qc_sync();
        if self.qc_view_reason(self.qc.view).is_some() {
            self.qc.view = QcView::Score;
        }
        self.dock(ui, Side::Left, 280.0, |app, ui| app.qc_files(ui));
        self.dock(ui, Side::Right, 320.0, |app, ui| app.qc_instrument(ui));
        egui::CentralPanel::default().frame(egui::Frame::none().inner_margin(egui::Margin::same(14.0))).show_inside(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| match self.qc.view {
                QcView::Score => self.qc_score_view(ui),
                QcView::Cleaning => self.qc_clean_view(ui),
                QcView::LeveyJennings => self.qc_lj_view(ui),
                QcView::Bead => self.qc_bead_view(ui),
                QcView::Limits => self.qc_limits_view(ui),
                QcView::Library => self.qc_library_view(ui),
            });
        });
    }

    /// The Files dock: score bar and name, lowest score first.
    fn qc_files(&mut self, ui: &mut egui::Ui) {
        egui::Frame::none().inner_margin(egui::Margin::same(10.0)).show(ui, |ui| {
            let names: Vec<String> = self.session.samples().iter().map(|s| s.name.clone()).collect();
            let short = theme::distinct_names(&names);
            let order: Vec<(usize, Option<f64>)> = if self.qc.scores.is_empty() { (0..names.len()).map(|i| (i, None)).collect() } else { self.qc.scores.iter().map(|(s, q)| (*s, Some(q.score))).collect() };
            let mut pick = None;
            egui::Grid::new("qc_files").num_columns(2).striped(true).spacing([10.0, 3.0]).show(ui, |ui| {
                ui.label(RichText::new("Score").color(theme::muted()).size(11.5)).on_hover_text(SCORE_TIP);
                ui.label(RichText::new("File").color(theme::muted()).size(11.5));
                ui.end_row();
                for (si, score) in order {
                    ui.horizontal(|ui| {
                        let (rect, _) = ui.allocate_exact_size(egui::vec2(34.0, 6.0), egui::Sense::hover());
                        ui.painter().rect_filled(rect, 2.0, theme::line());
                        if let Some(v) = score {
                            let mut r = rect;
                            r.set_width(rect.width() * (v.clamp(0.0, 100.0) / 100.0) as f32);
                            ui.painter().rect_filled(r, 2.0, score_colour(v));
                            ui.label(format!("{v:.0}"));
                        } else {
                            ui.label(RichText::new("—").color(theme::muted()));
                        }
                    });
                    let on = self.qc.picked == Some(si);
                    if ui.add(egui::SelectableLabel::new(on, short[si].trim_end_matches(".fcs"))).on_hover_text(&names[si]).clicked() {
                        pick = Some(si);
                    }
                    ui.end_row();
                }
            });
            if let Some(si) = pick {
                self.qc.picked = Some(si);
            }
            ui.add_space(6.0);
            theme::caption(ui, if self.qc.scores.is_empty() { "Run QC to score every file." } else { "Lowest score first." });
        });
    }

    /// The Instrument dock: `fcs_diagnostics` for the picked file.
    fn qc_instrument(&mut self, ui: &mut egui::Ui) {
        let Some(si) = self.qc.picked else { return };
        if self.qc.diag.as_ref().map(|d| d.0) != Some(si) {
            self.qc.diag = Some((si, crate::fcs_diag::report_among(self.session.samples(), si)));
        }
        let text = self.qc.diag.as_ref().unwrap().1.clone();
        egui::Frame::none().inner_margin(egui::Margin::same(10.0)).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(self.session.sample(si).name.trim_end_matches(".fcs")).strong());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| theme::caption(ui, "fcs_diagnostics"));
            });
            ui.add_space(4.0);
            for line in text.lines() {
                ui.add(egui::Label::new(RichText::new(line).size(12.0)).wrap());
            }
        });
    }

    /// A bordered panel with a title and the tool it comes from on the right.
    pub(super) fn qc_panel(ui: &mut egui::Ui, title: &str, source: &str, body: impl FnOnce(&mut egui::Ui)) {
        egui::Frame::none().fill(theme::panel()).stroke(egui::Stroke::new(1.0f32, theme::line())).rounding(6.0).inner_margin(egui::Margin::same(10.0)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new(title).strong());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| theme::caption(ui, source));
            });
            ui.add_space(6.0);
            body(ui);
        });
        ui.add_space(10.0);
    }

    /// One number tile: a title, the value large, a line below.
    pub(super) fn qc_tile(ui: &mut egui::Ui, w: f32, title: &str, value: &str, sub: &str) {
        egui::Frame::none().stroke(egui::Stroke::new(1.0f32, theme::line())).rounding(4.0).inner_margin(egui::Margin::same(8.0)).show(ui, |ui| {
            ui.set_width(w);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.label(RichText::new(title).size(11.5).color(theme::muted()));
                ui.label(RichText::new(value).size(20.0).strong());
                ui.label(RichText::new(sub).size(11.0).color(theme::muted()));
            });
        });
    }

    fn qc_score_view(&mut self, ui: &mut egui::Ui) {
        let Some(si) = self.qc.picked else { return };
        let name = self.session.sample(si).name.clone();
        let Some(q) = self.qc.scores.iter().find(|s| s.0 == si).map(|s| s.1.clone()) else {
            ui.label(RichText::new(name.trim_end_matches(".fcs")).strong());
            ui.add_space(6.0);
            theme::caption(ui, "Run QC (toolbar) to score every file: margin and saturated events, flow-rate slices flagged by the generalized ESD test, and signal drift over the run.");
            return;
        };
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(name.trim_end_matches(".fcs")).strong());
            ui.label(RichText::new(format!("score {:.0} · {}", q.score, q.cause)).color(theme::muted()));
        });
        ui.add_space(8.0);
        Self::qc_panel(ui, "Score and cause", "run_qc", |ui| {
            let w = ((ui.available_width() - 2.0 * ui.spacing().item_spacing.x - 3.0 * 18.0) / 3.0).floor().max(110.0);
            ui.horizontal(|ui| {
                Self::qc_tile(ui, w, "Score", &format!("{:.0}", q.score), "of 100");
                Self::qc_tile(ui, w, "Margin / saturated", &format!("{:.2}%", 100.0 * q.margin), "events at a channel's top");
                let slices = if q.no_time { "flow rate not judged".to_string() } else { format!("{} slow · {} fast", q.slow, q.fast) };
                Self::qc_tile(ui, w, "Flagged flow-rate slices", &format!("{:.2}%", 100.0 * q.flow), &slices);
            })
            .response
            .on_hover_text(SCORE_TIP);
            if q.score < 80.0 {
                ui.add_space(6.0);
                egui::Frame::none().fill(theme::warn_bg()).rounding(4.0).inner_margin(egui::Margin::symmetric(8.0, 5.0)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new(format!("⚠  Main cause: {}. Look at the Time plot before you exclude events.", q.cause)).color(theme::warn()));
                });
            }
            ui.add_space(6.0);
            egui::Grid::new("qc_drift").num_columns(2).spacing([24.0, 3.0]).show(ui, |ui| {
                ui.label(RichText::new("Signal drift").color(theme::muted()));
                ui.label(if q.drifting.is_empty() { "no channel moves 1.2-fold or more over the run".to_string() } else { format!("{} move 1.2-fold or more over the run", q.drifting.join(", ")) });
                ui.end_row();
            });
            if q.no_time {
                theme::caption(ui, "No Time channel or too few events: the flow rate was not judged.");
            }
            theme::caption(ui, "The score is a summary, not a verdict: look at a low one in the Instrument panel and the Time plot before excluding a sample.");
        });
        Self::qc_panel(ui, "Flow rate: events over time", "export_plot", |ui| {
            if self.qc.pic.as_ref().map(|p| p.0) != Some(si) {
                let tex = self.qc_time_picture(si).map(|r| ui.ctx().load_texture(format!("qc-time-{si}"), egui::ColorImage::from_rgba_unmultiplied([r.width as usize, r.height as usize], &r.rgba), TextureOptions::LINEAR));
                self.qc.pic = Some((si, tex));
            }
            match &self.qc.pic.as_ref().unwrap().1 {
                Ok(tex) => {
                    let w = ui.available_width().min(760.0);
                    let s = tex.size_vec2();
                    ui.add(egui::Image::new(tex).fit_to_exact_size(egui::vec2(w, w * s.y / s.x.max(1.0))));
                }
                Err(e) => theme::caption(ui, e.clone()),
            }
        });
    }

    /// Time against forward scatter for all of one file's events: the same figure as `export_plot`.
    fn qc_time_picture(&mut self, si: usize) -> R<crate::raster::Raster> {
        let s = self.session.sample(si);
        let time = s.channels.iter().find(|c| c.to_ascii_uppercase().contains("TIME")).cloned().ok_or("this file has no Time channel")?;
        let y = s
            .channels
            .iter()
            .find(|c| c.eq_ignore_ascii_case("FSC-A"))
            .or_else(|| s.channels.iter().find(|c| c.to_ascii_uppercase().starts_with("FSC")))
            .or_else(|| s.channels.iter().find(|c| **c != time))
            .cloned()
            .ok_or("this file has no channel to plot against Time")?;
        let req = BatchRequest {
            population: vec![],
            x_chan: time.clone(),
            y_chan: y.clone(),
            x_scale: crate::session::default_scale(&time, 0.0),
            y_scale: crate::session::default_scale(&y, 0.0),
            kind: PlotKind::Pseudocolor,
            style: PlotStyle::default(),
            samples: vec![si],
            view: View::FitAll,
            show_gates: false,
            show_fmo: false,
        };
        let (common, cells) = collect(&mut self.session, &req)?;
        let cell = &cells[0];
        let pts = cell.points.as_ref().ok_or_else(|| cell.note.clone().unwrap_or_else(|| "nothing to plot".into()))?;
        let fig = plot_figure(&PlotSpec {
            width: 640.0,
            height: 400.0,
            captions: vec![cell.sample.trim_end_matches(".fcs").to_string(), "All Events".into()],
            points: pts,
            layers: vec![],
            legend: false,
            style: common.style.clone(),
            range: common.range,
            kind: common.kind,
            x_chan: common.x_title.clone(),
            y_chan: common.y_title.clone(),
            x_scale: common.x_scale.clone(),
            y_scale: common.y_scale.clone(),
            gates: vec![],
            fmo: common.fmo.clone(),
            footer: Some(format!("{} events", super::assistant_tools::fmt_count(cell.events))),
            text_scale: 1.0,
        });
        crate::raster::rasterize(&fig, 110.0, false)
    }

    /// Opens the QC screen's Cleaning view on the first file, cleaned by `method` (by name, as `run_qc` takes it).
    pub fn show_qc_cleaning(&mut self, method: &str) {
        self.set_module(super::Module::Qc);
        self.qc_sync();
        self.qc.view = QcView::Cleaning;
        self.qc.picked = Some(0).filter(|_| !self.session.samples().is_empty());
        self.qc.clean_method = CLEAN_METHODS.iter().position(|m| m.0 == method).unwrap_or(0);
        self.qc_clean_picked();
    }

    /// Cleans the picked file with one method (the same function `run_qc` calls) and keeps the result for the charts.
    pub(crate) fn qc_clean_picked(&mut self) {
        let Some(si) = self.qc.picked else { return };
        let m = self.qc.clean_method.min(CLEAN_METHODS.len() - 1);
        let s = self.session.sample(si);
        let r = clean_sample(s, CLEAN_METHODS[m].0, false).map(|(keep, detail)| {
            let trace = qc_trace(s, &keep, 300);
            (keep, detail, trace)
        });
        self.qc.cleaned = Some((si, m, r));
    }

    /// Cleaning: one file cleaned by a published method, and the run drawn with the stretches it removed.
    fn qc_clean_view(&mut self, ui: &mut egui::Ui) {
        let Some(si) = self.qc.picked else { return };
        Self::qc_heading(
            ui,
            "Cleaning",
            "run_qc",
            "Removes the events acquired while the run was unstable, with StreamFLOW QC or one of four published methods (each written from its paper and checked against the authors' R package). The charts show the whole run; shaded stretches are where events were removed.",
        );
        const TIPS: [&str; 5] = [
            "PeacoQC (Emmaneel 2022): per channel, the density peaks of each stretch of events traced over the run; an isolation tree and a MAD test remove stretches that move.",
            "flowAI (Monaco 2016): flow rate (clogs, bursts), signal (keeps the longest stretch with no shift in any channel) and dynamic range.",
            "flowCut (Meskas 2023): short, sharp disturbances in segments of 500 events; cleans only when the file fails its tests.",
            "flowClean (Fletez-Brant 2016): stretches where the mix of marker-high and marker-low cells shifts.",
            "StreamFLOW QC (StreamFLOW's own): short faults (clogs, bubbles, bursts, laser dips) and lasting ones (a detector's gain changed, an unsteady start) from the rate, the cells' populations, the stream's steadiness and each channel's gain; slow drift is reported, not removed.",
        ];
        ui.horizontal(|ui| {
            ui.label("Method");
            for (i, (_, label)) in CLEAN_METHODS.iter().enumerate() {
                ui.selectable_value(&mut self.qc.clean_method, i, *label).on_hover_text(TIPS[i]);
            }
            ui.add_space(8.0);
            if ui.add(egui::Button::new(RichText::new("Clean this file").strong()).fill(theme::accent_dim())).clicked() {
                self.qc_clean_picked();
            }
        });
        ui.add_space(6.0);
        let current = self.qc.cleaned.as_ref().filter(|c| c.0 == si && c.1 == self.qc.clean_method);
        let Some((_, m, r)) = current else {
            theme::caption(ui, "Pick a method and clean this file; nothing changes until you make the QC pass population from the result.");
            return;
        };
        let (m, r) = (*m, r.clone());
        let (keep, detail, trace) = match r {
            Ok(v) => v,
            Err(e) => {
                theme::caption(ui, format!("{} could not clean this file: {e}", CLEAN_METHODS[m].1));
                return;
            }
        };
        let n = keep.len();
        let gone = keep.iter().filter(|k| !**k).count();
        Self::qc_panel(ui, &format!("{} result", CLEAN_METHODS[m].1), "run_qc", |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(format!("{:.2}% removed", 100.0 * gone as f64 / n.max(1) as f64)).strong());
                ui.label(RichText::new(format!("{} of {} events · {detail}", super::assistant_tools::fmt_count(gone), super::assistant_tools::fmt_count(n))).color(theme::muted()));
            });
            if gone as f64 > 0.2 * n as f64 {
                ui.label(RichText::new("⚠  More than 20% removed: look at the run below before trusting this acquisition.").color(theme::warn()));
            }
            ui.add_space(4.0);
            if ui.button(format!("Make '{QC_PASS}' from this")).on_hover_text("The kept events become the QC pass population under All Events (updated in place if it exists; one undo step).").clicked() {
                let msg = match self.put_qc_pass(si, &keep, QC_PASS) {
                    Ok(()) => format!("'{QC_PASS}' holds the {} events {} kept.", super::assistant_tools::fmt_count(n - gone), CLEAN_METHODS[m].1),
                    Err(e) => format!("'{QC_PASS}' not made: {e}"),
                };
                self.status = msg.clone();
                self.qc.note = Some(msg);
            }
            if let Some(note) = &self.qc.note {
                theme::caption(ui, note.clone());
            }
        });
        let unit = if trace.seconds { "events / s" } else { "events per stretch" };
        Self::qc_panel(ui, "Flow rate", "run_qc", |ui| {
            removed_key(ui, &trace);
            line_chart(ui, "qc_rate", unit, &trace, &trace.rate, 120.0, 2.0);
        });
        Self::qc_panel(ui, "Signal over the run", "run_qc", |ui| {
            theme::caption(ui, "Median of each fluorescence channel per stretch (arcsinh(x/150), compensated when the sample is), before cleaning.");
            removed_key(ui, &trace);
            let cols = if ui.available_width() > 720.0 { 2 } else { 1 };
            let gap = 16.0;
            let cw = ((ui.available_width() - gap * (cols as f32 - 1.0)) / cols as f32).floor();
            for row in trace.channels.chunks(cols) {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    for (name, med) in row {
                        ui.allocate_ui(egui::vec2(cw, 96.0), |ui| {
                            ui.set_width(cw);
                            ui.label(RichText::new(name.as_str()).size(11.5));
                            line_chart(ui, &format!("qc_sig_{name}"), "", &trace, med, 64.0, 1.5);
                        });
                    }
                });
            }
        });
        Self::qc_panel(ui, "Before and after cleaning", "qc_report", |ui| {
            self.qc_before_after(ui, si, m, &keep);
        });
    }

    /// Before and after cleaning: all, kept and removed events on shared axes, the run with the removed events marked,
    /// each fluorescence channel's histogram before and after, and how far each channel's median moved
    /// (`crate::qc_compare`, the same figure `qc_report` saves).
    fn qc_before_after(&mut self, ui: &mut egui::Ui, si: usize, m: usize, keep: &[bool]) {
        let channels = self.session.sample(si).channels.clone();
        let current = self.qc.ba_axes.clone().or_else(|| crate::qc_compare::default_axes(self.session.sample(si)));
        let Some((mut cx, mut cy)) = current.clone() else { return };
        ui.horizontal(|ui| {
            for (label, id, v) in [("X", "qc_ba_x", &mut cx), ("Y", "qc_ba_y", &mut cy)] {
                ui.label(label);
                theme::combo(id).width(170.0).selected_text(v.clone()).show_ui(ui, |ui| {
                    for c in &channels {
                        ui.selectable_value(v, c.clone(), c.as_str());
                    }
                });
            }
        });
        if Some((cx.clone(), cy.clone())) != current {
            self.qc.ba_axes = Some((cx.clone(), cy.clone()));
        }
        let want = self.qc.ba_axes.clone();
        let stale = !matches!(&self.qc.ba, Some((a, b, ax, _)) if *a == si && *b == m && *ax == want);
        if stale {
            let s = self.session.sample(si);
            let title = format!("{} · {} · before and after cleaning", s.name.trim_end_matches(".fcs"), CLEAN_METHODS[m].1);
            let r = crate::qc_compare::before_after(s, keep, Some((cx.as_str(), cy.as_str())), &title, 12).and_then(|ba| {
                let pic = crate::raster::rasterize(&ba.figure, 110.0, false)?;
                let tex = ui.ctx().load_texture(format!("qc-ba-{si}"), egui::ColorImage::from_rgba_unmultiplied([pic.width as usize, pic.height as usize], &pic.rgba), TextureOptions::LINEAR);
                Ok((tex, ba))
            });
            self.qc.ba = Some((si, m, want, r));
        }
        match &self.qc.ba.as_ref().unwrap().3 {
            Ok((tex, ba)) => {
                let w = ui.available_width().min(900.0);
                let sz = tex.size_vec2();
                ui.add(egui::Image::new(tex).fit_to_exact_size(egui::vec2(w, w * sz.y / sz.x.max(1.0))));
                ui.add_space(4.0);
                if !ba.changes.is_empty() {
                    theme::caption(ui, "Each fluorescence channel on its axis scale, largest move first: median before -> after, in robust SDs of all events.");
                    egui::Grid::new("qc_ba_changes").num_columns(5).striped(true).spacing([18.0, 2.0]).show(ui, |ui| {
                        for h in ["Channel", "Median before", "Median after", "Move (SD)", "Removed events' median"] {
                            ui.label(RichText::new(h).color(theme::muted()).size(11.5));
                        }
                        ui.end_row();
                        let mut v: Vec<&crate::qc_compare::ChannelChange> = ba.changes.iter().collect();
                        v.sort_by(|a, b| b.shift_sd().abs().total_cmp(&a.shift_sd().abs()));
                        for c in v.into_iter().take(12) {
                            ui.label(c.channel.as_str());
                            ui.label(fmt_val(c.median_before));
                            ui.label(fmt_val(c.median_after));
                            let t = RichText::new(format!("{:+.2}", c.shift_sd()));
                            ui.label(if c.shift_sd().abs() >= 0.2 { t.color(theme::warn()) } else { t });
                            ui.label(if c.median_removed.is_finite() { fmt_val(c.median_removed) } else { "-".into() });
                            ui.end_row();
                        }
                    });
                }
                ui.add_space(4.0);
                if ui.button("Save as PDF…").on_hover_text("The figure above as a vector PDF (qc_report saves the same).").clicked() {
                    let name = format!("{} QC before-after.pdf", self.session.sample(si).name.trim_end_matches(".fcs"));
                    if let Some(p) = rfd::FileDialog::new().add_filter("PDF", &["pdf"]).set_file_name(name).save_file() {
                        let bytes = crate::figure::to_pdf(std::slice::from_ref(&ba.figure), "QC before and after");
                        self.status = match std::fs::write(&p, bytes) {
                            Ok(()) => format!("Saved {}", p.display()),
                            Err(e) => format!("Could not save {}: {e}", p.display()),
                        };
                    }
                }
            }
            Err(e) => theme::caption(ui, e.clone()),
        }
    }

    /// The population picker the bead, Levey-Jennings and detection-limit views share (sample 0's tree).
    fn qc_population(&mut self, ui: &mut egui::Ui, id: &str, allow_all: bool) {
        let tree = self.session.tree(0);
        let paths: Vec<Vec<String>> = tree.self_and_descendants(GateTree::ROOT).unwrap_or_default().into_iter().skip(1).filter_map(|n| tree.path(n).ok()).collect();
        if !allow_all && self.qc.population.is_empty() {
            if let Some(p) = paths.first() {
                self.qc.population = p.clone();
            }
        }
        let cur = if self.qc.population.is_empty() { "All Events".to_string() } else { self.qc.population.join(" ▸ ") };
        ui.horizontal(|ui| {
            ui.label("Population");
            theme::combo(id.to_string()).width(260.0).selected_text(cur).show_ui(ui, |ui| {
                if allow_all && ui.selectable_label(self.qc.population.is_empty(), "All Events").clicked() {
                    self.qc.population.clear();
                }
                for p in paths {
                    if ui.selectable_label(self.qc.population == p, p.join(" ▸ ")).clicked() {
                        self.qc.population = p;
                    }
                }
            });
        });
    }

    fn qc_fluor_channels(&self, si: usize) -> Vec<String> {
        self.session.sample(si).channels.iter().filter(|c| !is_scatter_or_time(c)).cloned().collect()
    }

    fn qc_heading(ui: &mut egui::Ui, title: &str, source: &str, blurb: &str) {
        ui.horizontal(|ui| {
            ui.label(RichText::new(title).strong().size(15.0));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| theme::caption(ui, source));
        });
        theme::caption(ui, blurb);
        ui.add_space(6.0);
    }

    /// Levey-Jennings: one QC bead followed run by run (`levey_jennings`).
    fn qc_lj_view(&mut self, ui: &mut egui::Ui) {
        Self::qc_heading(ui, "Levey-Jennings", "levey_jennings", "One QC bead tube per run, followed run by run: the target and SD from the baseline runs, each run's z, and the Westgard rules it breaks (1-2s warns; 1-3s, 2-2s, R-4s, 4-1s and 10x reject).");
        self.qc_population(ui, "qc_lj_pop", true);
        ui.horizontal(|ui| {
            ui.label("Metric");
            ui.selectable_value(&mut self.qc.rcv, false, "Median");
            ui.selectable_value(&mut self.qc.rcv, true, "Robust CV");
        });
        let names = theme::distinct_names(&self.session.samples().iter().map(|s| s.name.clone()).collect::<Vec<_>>());
        theme::section(ui, "Runs, in order");
        ui.horizontal_wrapped(|ui| {
            for (i, t) in self.qc.runs.iter_mut().enumerate() {
                ui.checkbox(t, names[i].trim_end_matches(".fcs"));
            }
        });
        let runs: Vec<usize> = self.qc.runs.iter().enumerate().filter(|(_, t)| **t).map(|(i, _)| i).collect();
        ui.horizontal(|ui| {
            ui.label("Baseline runs");
            let mut b = if self.qc.baseline == 0 { runs.len() } else { self.qc.baseline };
            if ui.add(egui::DragValue::new(&mut b).range(2..=runs.len().max(2))).on_hover_text("The first runs that define the target and SD (20 or more in practice); all of them by default.").changed() {
                self.qc.baseline = if b >= runs.len() { 0 } else { b };
            }
            if ui.add_enabled(runs.len() >= 3, egui::Button::new(RichText::new("Compute").strong()).fill(theme::accent_dim())).on_disabled_hover_text("A Levey-Jennings series needs three or more runs").clicked() {
                let baseline = if self.qc.baseline == 0 { runs.len() } else { self.qc.baseline.clamp(2, runs.len()) };
                let path = self.qc.population.clone();
                let channels = self.qc_fluor_channels(runs[0]);
                let r = self.lj_report(&runs, &path, &channels, self.qc.rcv, baseline);
                self.qc.lj = Some((runs.clone(), r));
            }
        });
        ui.add_space(6.0);
        let Some((used, r)) = self.qc.lj.clone() else { return };
        match r {
            Err(e) => theme::caption(ui, e),
            Ok(rep) => {
                egui::Grid::new("qc_lj").num_columns(4).striped(true).spacing([14.0, 3.0]).show(ui, |ui| {
                    for h in ["Channel", "Target ± SD", "CV", "Runs out of control"] {
                        ui.label(RichText::new(h).color(theme::muted()).size(11.5));
                    }
                    ui.end_row();
                    for c in &rep.channels {
                        ui.label(&c.label).on_hover_text(&c.channel);
                        ui.label(format!("{} ± {}", fmt_val(c.mean), fmt_val(c.sd)));
                        if c.sd <= 0.0 {
                            ui.label("—");
                            ui.label(RichText::new("no spread in the baseline to judge against").color(theme::muted()));
                        } else {
                            ui.label(format!("{:.1}%", 100.0 * c.sd / c.mean.abs().max(1e-12)));
                            let flagged: Vec<String> = (0..used.len()).filter(|&i| !c.rules[i].is_empty()).map(|i| format!("{} (z {:+.1}: {}{})", names[used[i]].trim_end_matches(".fcs"), c.z[i], c.rules[i].join(", "), if sf_core::beadqc::rejects(&c.rules[i]) { ", reject" } else { "" })).collect();
                            if flagged.is_empty() {
                                ui.label("in control");
                            } else {
                                ui.label(RichText::new(flagged.join("; ")).color(theme::warn()));
                            }
                        }
                        ui.end_row();
                    }
                });
                ui.add_space(6.0);
                if rep.rejected.is_empty() {
                    theme::pill(ui, theme::Pill::Ok, "No run is rejected");
                } else {
                    let r: Vec<&str> = rep.rejected.iter().map(|&s| names[s].trim_end_matches(".fcs")).collect();
                    ui.label(RichText::new(format!("Rejected: {}. Check the instrument (lasers, fluidics, bead lot) before using data acquired with them.", r.join(", "))).color(theme::warn()));
                }
            }
        }
    }

    /// Bead QC: the peaks of a multi-intensity bead and the detector noise model (`bead_qc`).
    fn qc_bead_view(&mut self, ui: &mut egui::Ui) {
        Self::qc_heading(ui, "Bead QC", "bead_qc", "The peaks of a multi-intensity bead on every fluorescence channel, and the noise model variance = c0 + S/Q + (CV floor x S)^2 fitted to them (Wood 1998). A higher Q and a lower background resolve dimmer cells.");
        let names = theme::distinct_names(&self.session.samples().iter().map(|s| s.name.clone()).collect::<Vec<_>>());
        ui.horizontal(|ui| {
            ui.label("Bead file");
            let mut b = self.qc.bead_sample;
            theme::combo("qc_bead_sample").width(220.0).selected_text(names[b].clone()).show_ui(ui, |ui| {
                for (i, n) in names.iter().enumerate() {
                    ui.selectable_value(&mut b, i, n);
                }
            });
            self.qc.bead_sample = b;
        });
        self.qc_population(ui, "qc_bead_pop", true);
        ui.horizontal(|ui| {
            ui.label("Peaks");
            ui.add(egui::DragValue::new(&mut self.qc.bead_peaks).range(0..=20).custom_formatter(|v, _| if v == 0.0 { "found".into() } else { format!("{v:.0}") })).on_hover_text("The number of bead peaks expected; 'found' lets the data decide.");
            if ui.add(egui::Button::new(RichText::new("Find peaks").strong()).fill(theme::accent_dim())).clicked() {
                let si = self.qc.bead_sample;
                let path = self.qc.population.clone();
                let channels = self.qc_fluor_channels(si);
                let expected = (self.qc.bead_peaks > 0).then_some(self.qc.bead_peaks);
                let r = self.node_at(si, &path).and_then(|node| self.bead_report(si, node, &channels, expected, None));
                self.qc.bead = Some((si, r));
            }
        });
        ui.add_space(6.0);
        let Some((_, r)) = self.qc.bead.clone() else { return };
        match r {
            Err(e) => theme::caption(ui, e),
            Ok(rows) => {
                if rows.iter().all(|r| r.peaks.is_err()) {
                    theme::caption(ui, "No bead peaks found on any channel: is this a multi-peak bead file?");
                }
                egui::Grid::new("qc_bead").num_columns(6).striped(true).spacing([14.0, 3.0]).show(ui, |ui| {
                    for h in ["Channel", "Peaks (median, robust CV)", "Q", "Background", "Noise SD", "CV floor"] {
                        ui.label(RichText::new(h).color(theme::muted()).size(11.5));
                    }
                    ui.end_row();
                    for r in &rows {
                        ui.label(&r.label).on_hover_text(&r.channel);
                        match &r.peaks {
                            Err(e) => {
                                ui.label(RichText::new(e).color(theme::muted()));
                                for _ in 0..4 {
                                    ui.label("");
                                }
                            }
                            Ok(p) => {
                                let t = p.iter().map(|p| if p.median.abs() > 3.0 * p.rsd { format!("{} ({:.1}%)", fmt_val(p.median), 100.0 * p.rcv) } else { format!("{} (SD {})", fmt_val(p.median), fmt_val(p.rsd)) }).collect::<Vec<_>>().join(", ");
                                ui.add(egui::Label::new(format!("{}: {t}", p.len())).wrap());
                                match r.model.as_ref() {
                                    Some(Ok(m)) => {
                                        ui.label(m.q.map_or("not measurable".to_string(), |q| format!("{q:.3}")));
                                        ui.label(m.b.map_or("not measurable".to_string(), fmt_val));
                                        ui.label(fmt_val(m.noise_sd));
                                        ui.label(format!("{:.1}%", 100.0 * m.cv_floor));
                                    }
                                    Some(Err(e)) => {
                                        ui.label(RichText::new(e).color(theme::muted()));
                                        for _ in 0..3 {
                                            ui.label("");
                                        }
                                    }
                                    None => {
                                        for _ in 0..4 {
                                            ui.label("");
                                        }
                                    }
                                }
                            }
                        }
                        ui.end_row();
                    }
                });
                theme::caption(ui, "MEF calibration needs the bead lot's MEF values per channel: give them to the bead_qc tool.");
            }
        }
    }

    /// Detection limits after CLSI EP17 (`detection_limits`).
    fn qc_limits_view(&mut self, ui: &mut egui::Ui) {
        Self::qc_heading(ui, "Detection limits", "detection_limits", "LoB from blank samples (without the population), LoD from low-level replicates, LoQ at the CV target, after CLSI EP17 (Armbruster & Pry 2008), for a rare population's % of parent.");
        self.qc_population(ui, "qc_lim_pop", false);
        let names = theme::distinct_names(&self.session.samples().iter().map(|s| s.name.clone()).collect::<Vec<_>>());
        theme::section(ui, "Samples");
        egui::Grid::new("qc_roles").num_columns(2).spacing([14.0, 2.0]).show(ui, |ui| {
            for (i, role) in self.qc.roles.iter_mut().enumerate() {
                ui.label(names[i].trim_end_matches(".fcs"));
                ui.horizontal(|ui| {
                    ui.selectable_value(role, 0, "—");
                    ui.selectable_value(role, 1, "Blank");
                    ui.selectable_value(role, 2, "Low level");
                });
                ui.end_row();
            }
        });
        let blanks: Vec<usize> = self.qc.roles.iter().enumerate().filter(|(_, r)| **r == 1).map(|(i, _)| i).collect();
        let low: Vec<usize> = self.qc.roles.iter().enumerate().filter(|(_, r)| **r == 2).map(|(i, _)| i).collect();
        ui.horizontal(|ui| {
            ui.label("CV target");
            ui.add(egui::DragValue::new(&mut self.qc.cv).range(1.0..=100.0).suffix("%"));
            let ok = !blanks.is_empty() && !self.qc.population.is_empty();
            if ui.add_enabled(ok, egui::Button::new(RichText::new("Compute").strong()).fill(theme::accent_dim())).on_disabled_hover_text("Mark one or more blank samples and pick a population").clicked() {
                let path = self.qc.population.clone();
                let groups: Vec<Vec<usize>> = if low.is_empty() { vec![] } else { vec![low.clone()] };
                let r = self.limits_report(&path, &blanks, &groups, self.qc.cv);
                self.qc.limits = Some(r);
            }
        });
        ui.add_space(6.0);
        let Some(r) = self.qc.limits.clone() else { return };
        match r {
            Err(e) => theme::caption(ui, e),
            Ok(rep) => {
                let l = &rep.limits;
                egui::Grid::new("qc_limits").num_columns(2).striped(true).spacing([18.0, 3.0]).show(ui, |ui| {
                    ui.label(RichText::new("Blanks").color(theme::muted()));
                    ui.label(format!("{}: {}", rep.blanks.len(), rep.blanks.iter().map(|&v| pct(v)).collect::<Vec<_>>().join(", ")));
                    ui.end_row();
                    ui.label(RichText::new("LoB").color(theme::muted()));
                    ui.label(format!("{} ({})", pct(l.lob), l.lob_method));
                    ui.end_row();
                    ui.label(RichText::new("LoD").color(theme::muted()));
                    ui.label(l.lod.map_or("not computed: mark low-level replicates (2 or more)".to_string(), pct));
                    ui.end_row();
                    ui.label(RichText::new("LoQ").color(theme::muted()));
                    ui.label(l.loq.map_or("not computed".to_string(), |q| format!("{} at CV ≤ {}%", pct(q), self.qc.cv)));
                    ui.end_row();
                });
                theme::caption(ui, "Below the LoB: not detected. Between LoB and LoD: detected, below the limit of detection. Between LoD and LoQ: detected, not quantifiable. At or above the LoQ: report the number.");
            }
        }
    }

    /// The spectra now against a saved spectral library (`check_spectral_library`).
    fn qc_library_view(&mut self, ui: &mut egui::Ui) {
        Self::qc_heading(ui, "Spectral library", "check_spectral_library", "Each dye's spectrum from this unmixing model against a saved library (peak-scaled): a dye that changed by more than the tolerance in any detector needs checking before old settings are reused.");
        ui.horizontal(|ui| {
            ui.label("Library");
            ui.add(egui::TextEdit::singleline(&mut self.qc.lib_path).desired_width(320.0).hint_text("a .sfl file"));
            if ui.button("Choose…").clicked() {
                if let Some(p) = rfd::FileDialog::new().add_filter("StreamFLOW spectral library", &["sfl"]).pick_file() {
                    self.qc.lib_path = p.display().to_string();
                }
            }
        });
        ui.horizontal(|ui| {
            ui.label("Tolerance");
            ui.add(egui::DragValue::new(&mut self.qc.tol).range(0.001..=0.5).speed(0.005).fixed_decimals(3));
            let path = self.qc.lib_path.trim().to_string();
            if ui.add_enabled(!path.is_empty(), egui::Button::new(RichText::new("Compare").strong()).fill(theme::accent_dim())).clicked() {
                let r = self.library_report(&path, self.qc.tol);
                self.qc.lib = Some(r);
            }
        });
        ui.add_space(6.0);
        let Some(r) = self.qc.lib.clone() else { return };
        match r {
            Err(e) => theme::caption(ui, e),
            Ok(rep) => {
                if !rep.lib_inst.is_empty() && !rep.inst.is_empty() && rep.lib_inst != rep.inst {
                    ui.label(RichText::new(format!("The library was made on {}, these controls on {}: differences may be the instrument, not the dyes.", rep.lib_inst, rep.inst)).color(theme::warn()));
                }
                egui::Grid::new("qc_lib").num_columns(3).striped(true).spacing([14.0, 3.0]).show(ui, |ui| {
                    for h in ["Dye", "Largest difference", ""] {
                        ui.label(RichText::new(h).color(theme::muted()).size(11.5));
                    }
                    ui.end_row();
                    for x in &rep.diffs {
                        ui.label(&x.dye);
                        ui.label(format!("{:.3} in {}", x.max_diff, x.at));
                        if x.changed {
                            theme::pill(ui, theme::Pill::Warn, "Changed").on_hover_text("A new lot of a tandem, a laser or filter change, or a different control: check before reusing old settings.");
                        } else {
                            theme::pill(ui, theme::Pill::Ok, "Same");
                        }
                        ui.end_row();
                    }
                });
                if !rep.not_in.is_empty() {
                    theme::caption(ui, format!("Not in the library: {}.", rep.not_in.join(", ")));
                }
                if !rep.only_lib.is_empty() {
                    theme::caption(ui, format!("In the library but without a control this time: {}.", rep.only_lib.join(", ")));
                }
            }
        }
    }
}

/// The key for the shaded stretches: what the colour means, in words, and what is removed evenly (not shaded).
fn removed_key(ui: &mut egui::Ui, t: &QcTrace) {
    let evenly = t.evenly;
    if !t.removed.iter().any(|r| removed_fill(r - evenly).is_some()) {
        theme::caption(ui, if evenly >= 0.005 { format!("{:.1}% of every stretch's events removed evenly across the run; no stretch lost more.", 100.0 * evenly) } else { "No stretch of the run lost events.".to_string() });
        return;
    }
    ui.horizontal_wrapped(|ui| {
        let (r, _) = ui.allocate_exact_size(egui::vec2(14.0, 10.0), egui::Sense::hover());
        ui.painter().rect_filled(r, 2.0, removed_fill(1.0).unwrap_or_default());
        ui.label(RichText::new("most of the stretch removed").size(11.0).color(theme::muted()));
        let (r, _) = ui.allocate_exact_size(egui::vec2(14.0, 10.0), egui::Sense::hover());
        ui.painter().rect_filled(r, 2.0, removed_fill(0.2).unwrap_or_default());
        ui.label(RichText::new("10-50% removed").size(11.0).color(theme::muted()));
        if evenly >= 0.005 {
            ui.label(RichText::new(format!("· {:.1}% of every stretch's events removed evenly across the run (not shaded)", 100.0 * evenly)).size(11.0).color(theme::muted()));
        }
    });
}

/// The fill of a stretch that lost `extra` of its events beyond the even share; none below 10 %.
fn removed_fill(extra: f64) -> Option<Color32> {
    let w = theme::warn();
    let a = if extra > 0.5 {
        if theme::is_dark() { 90 } else { 80 }
    } else if extra >= 0.1 {
        if theme::is_dark() { 45 } else { 36 }
    } else {
        return None;
    };
    Some(Color32::from_rgba_unmultiplied(w.r(), w.g(), w.b(), a))
}

/// One series over the run: a line on the trace's stretches, removed stretches shaded behind it, the range at the
/// left, the run's start and end below, and on hover the stretch's time, value and share removed.
fn line_chart(ui: &mut egui::Ui, id: &str, unit: &str, t: &QcTrace, y: &[f64], h: f32, stroke: f32) {
    let w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, h + 14.0), egui::Sense::hover());
    let p = ui.painter_at(rect);
    let plot = egui::Rect::from_min_max(egui::pos2(rect.left() + 46.0, rect.top() + 4.0), egui::pos2(rect.right() - 4.0, rect.bottom() - 14.0));
    let fin: Vec<f64> = y.iter().copied().filter(|v| v.is_finite()).collect();
    if fin.is_empty() || t.x.len() < 2 {
        return;
    }
    let (mut lo, mut hi) = fin.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |a, &v| (a.0.min(v), a.1.max(v)));
    if hi - lo < 1e-9 {
        lo -= 1.0;
        hi += 1.0;
    }
    let pad = 0.06 * (hi - lo);
    let (lo, hi) = (lo - pad, hi + pad);
    let (x0, x1) = (t.x[0], t.x[t.x.len() - 1]);
    let bw = (x1 - x0) / (t.x.len() - 1) as f64;
    let sx = |x: f64| plot.left() + ((x - x0 + 0.5 * bw) / (x1 - x0 + bw)) as f32 * plot.width();
    let sy = |v: f64| plot.bottom() - ((v - lo) / (hi - lo)) as f32 * plot.height();
    for (i, &share) in t.removed.iter().enumerate() {
        if let Some(fill) = removed_fill(share - t.evenly) {
            let (a, b) = (sx(t.x[i] - 0.5 * bw), sx(t.x[i] + 0.5 * bw));
            p.rect_filled(egui::Rect::from_min_max(egui::pos2(a, plot.top()), egui::pos2(b.max(a + 1.0), plot.bottom())), 0.0, fill);
        }
    }
    let axis = egui::Stroke::new(1.0f32, theme::plot_axis());
    p.line_segment([plot.left_bottom(), plot.right_bottom()], axis);
    p.line_segment([plot.left_top(), plot.left_bottom()], axis);
    let small = egui::FontId::proportional(10.0);
    let fmt = |v: f64| super::assistant_tools::fmt_val(v);
    p.text(egui::pos2(plot.left() - 4.0, plot.top()), egui::Align2::RIGHT_TOP, fmt(hi), small.clone(), theme::muted());
    p.text(egui::pos2(plot.left() - 4.0, plot.bottom()), egui::Align2::RIGHT_BOTTOM, fmt(lo), small.clone(), theme::muted());
    let xl = |x: f64| if t.seconds { format!("{x:.0} s") } else { format!("{x:.0}") };
    p.text(egui::pos2(plot.left(), plot.bottom() + 2.0), egui::Align2::LEFT_TOP, xl(x0 - 0.5 * bw), small.clone(), theme::muted());
    p.text(egui::pos2(plot.right(), plot.bottom() + 2.0), egui::Align2::RIGHT_TOP, xl(x1 + 0.5 * bw), small.clone(), theme::muted());
    if !unit.is_empty() {
        p.text(egui::pos2(plot.left() + 4.0, plot.top()), egui::Align2::LEFT_TOP, unit, small, theme::muted());
    }
    // the line, broken where a stretch has no events
    let ink = egui::Stroke::new(stroke, theme::plot_ink());
    let mut run: Vec<egui::Pos2> = Vec::new();
    for (i, &v) in y.iter().enumerate() {
        if v.is_finite() {
            run.push(egui::pos2(sx(t.x[i]), sy(v)));
        } else if !run.is_empty() {
            p.add(egui::Shape::line(std::mem::take(&mut run), ink));
        }
    }
    if !run.is_empty() {
        p.add(egui::Shape::line(run, ink));
    }
    if let Some(pos) = resp.hover_pos().filter(|q| plot.contains(*q)) {
        let f = ((pos.x - plot.left()) / plot.width()) as f64;
        let i = ((f * t.x.len() as f64) as usize).min(t.x.len() - 1);
        p.line_segment([egui::pos2(sx(t.x[i]), plot.top()), egui::pos2(sx(t.x[i]), plot.bottom())], egui::Stroke::new(1.0f32, theme::plot_axis()));
        let at = if t.seconds { format!("{:.1} s", t.x[i]) } else { format!("event {:.0}", t.x[i]) };
        let removed = if t.removed[i] > 0.0 { format!(" · {:.0}% removed", 100.0 * t.removed[i]) } else { String::new() };
        let value = if y[i].is_finite() { fmt(y[i]) } else { "no events".into() };
        egui::show_tooltip_at_pointer(ui.ctx(), ui.layer_id(), egui::Id::new(id), |ui| {
            ui.label(format!("{at}: {value}{}{removed}", if unit.is_empty() { String::new() } else { format!(" {unit}") }));
        });
    }
}
