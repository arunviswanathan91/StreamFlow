//! QC: which files were acquired badly, and why. Every number comes from the functions behind the agents' tools:
//! the score and its cause from `crate::fcs_diag::qc_score` (as `run_qc`), the QC pass population through
//! `put_qc_pass` (as `run_qc` with create_gate), the Instrument dock from `report_among` (as `fcs_diagnostics`), and
//! the other views from `lj_report` (`levey_jennings`), `bead_report` (`bead_qc`), `limits_report`
//! (`detection_limits`) and `library_report` (`check_spectral_library`).

use super::assistant_beadqc::{is_scatter_or_time, BeadChannel, LjReport};
use super::assistant_ep17::{pct, LimitsReport};
use super::assistant_qc::{QcTrace, CLEAN_METHODS};
use super::qc_charts;
use super::qc_rule::{rule_name, TIPS};
use super::qc_run::{self, Lane, Work, SCORE};
use super::assistant_speclib::LibraryReport;
use super::assistant_tools::fmt_val;
use super::docks::Side;
use super::{theme, App};
use crate::fcs_diag::QcScore;
use eframe::egui::{self, Align, Color32, Layout, RichText};
use sf_gating::GateTree;
use std::hash::{Hash, Hasher};

type R<T> = Result<T, String>;

/// Results by the settings and data they were worked out from, newest last: going back to earlier settings finds
/// their result again.
pub(crate) type Kept<T> = Vec<(u64, T)>;

fn keep<T>(list: &mut Kept<T>, key: u64, it: T) {
    list.retain(|k| k.0 != key);
    list.push((key, it));
    if list.len() > 12 {
        list.remove(0);
    }
}

fn kept<T: Clone>(list: &Kept<T>, key: u64) -> Option<T> {
    list.iter().find(|k| k.0 == key).map(|k| k.1.clone())
}

/// Shown when other settings have a result and these have none.
fn not_yet<T>(ui: &mut egui::Ui, list: &Kept<T>, press: &str) {
    if !list.is_empty() {
        theme::caption(ui, format!("These settings have not been worked out: press {press}. The results of your earlier settings are kept and come back with them."));
    }
}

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
    /// The rule of every file (an index into `CLEAN_METHODS`, or `SCORE`), and the files that have their own.
    pub rule: usize,
    pub own: Vec<Option<usize>>,
    /// The last message, and the file it is about (None: every file).
    pub note: Option<(Option<u64>, String)>,
    /// The Instrument dock's text: the file, the state of all files it was written from, the text.
    diag: Option<(usize, u64, String)>,
    /// Every file's `run_id` as of the last frame, to keep choices with their files when files are added or removed.
    pub(super) known: Vec<u64>,
    /// What is worked out per file: runs, cleanings, figures.
    pub(crate) runs_kept: qc_run::Runs,
    /// The population the bead, Levey-Jennings and detection-limit views read (empty: All Events).
    pub population: Vec<String>,
    /// Levey-Jennings: a tick per sample (the runs, in sample order), the metric, the baseline runs (0: all).
    pub runs: Vec<bool>,
    pub rcv: bool,
    pub baseline: usize,
    pub(crate) lj: Kept<R<LjReport>>,
    /// Bead QC: the bead file and the expected number of peaks (0: found from the data).
    pub bead_sample: usize,
    pub bead_peaks: usize,
    /// The bead lot's MEF values as written, per channel.
    pub mef: std::collections::BTreeMap<String, String>,
    /// What was fitted for a channel, with the text and the beads it belongs to.
    pub mef_fits: std::collections::BTreeMap<String, (String, Result<(sf_core::beadqc::MefFit, usize), String>)>,
    pub(crate) bead: Kept<R<Vec<BeadChannel>>>,
    /// Detection limits: each sample's role (0 not used, 1 blank, 2 low-level replicate) and the CV target in %.
    pub roles: Vec<u8>,
    pub cv: f64,
    pub(crate) limits: Kept<R<LimitsReport>>,
    /// Spectral library: the .sfl file and the tolerance.
    pub lib_path: String,
    pub tol: f64,
    pub(crate) lib: Kept<R<LibraryReport>>,
    /// Cleaning: the rule looked at (as `rule`).
    pub clean_method: usize,
    /// The two channels of the cell plots and the before-and-after figure (None: forward against side scatter).
    pub ba_axes: Option<(String, String)>,
}

impl State {
    /// StreamFLOW QC is the rule until another is chosen.
    pub fn new() -> State {
        State { rule: 4, clean_method: 4, ..Default::default() }
    }

    /// The Instrument dock's text and the sample it is for.
    #[cfg(test)]
    pub(crate) fn diag_text(&self) -> Option<(usize, &str)> {
        self.diag.as_ref().map(|d| (d.0, d.2.as_str()))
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

/// The width of the small flow-rate lines in the Files dock.
const RATE_W: f32 = 58.0;

const SCORE_TIP: &str = "100 - % margin/saturated events - % events in flow-rate slices flagged by the generalized ESD test - 5 per channel whose signal drifts 1.2-fold or more over the run (at most 20).";

impl App {
    fn qc_sync(&mut self) {
        let ids: Vec<u64> = self.session.samples().iter().map(qc_run::run_id).collect();
        let n = ids.len();
        let q = &mut self.qc;
        if q.known != ids {
            // a file keeps its ticks, roles, score and place when others come or go; a file whose events changed
            // keeps its choices but not its score
            let was = std::mem::take(&mut q.known);
            let was_new = was.is_empty();
            let old = |i: usize| was.iter().position(|w| *w == ids[i]).or((was.len() == n).then_some(i));
            q.runs = (0..n).map(|i| old(i).and_then(|k| q.runs.get(k).copied()).unwrap_or(true)).collect();
            q.own = (0..n).map(|i| old(i).and_then(|k| q.own.get(k).copied()).flatten()).collect();
            q.roles = (0..n).map(|i| old(i).and_then(|k| q.roles.get(k).copied()).unwrap_or(0)).collect();
            q.picked = q.picked.and_then(|p| (0..n).find(|&i| old(i) == Some(p)));
            q.bead_sample = (0..n).find(|&i| old(i) == Some(q.bead_sample)).unwrap_or(0);
            if !was.is_empty() {
                let scores = std::mem::take(&mut q.scores);
                q.scores = scores.into_iter().filter_map(|(s, v)| Some((ids.iter().position(|i| Some(i) == was.get(s))?, v))).collect();
            }
            q.known = ids;
            if was_new {
                self.qc_rules_from_trees();
            }
        }
        let q = &mut self.qc;
        if q.cv <= 0.0 {
            q.cv = 20.0;
        }
        if q.tol <= 0.0 || q.tol >= 1.0 {
            q.tol = 0.03;
        }
        q.bead_sample = q.bead_sample.min(n.saturating_sub(1));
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

    /// Run QC: `qc_score` of every file (as `run_qc`), lowest first. The file picked stays picked.
    pub(crate) fn run_qc_screen(&mut self) {
        self.qc_sync();
        let n = self.session.samples().len();
        let mut out = Vec::with_capacity(n);
        for si in 0..n {
            let mut q = crate::fcs_diag::qc_score(self.session.sample(si));
            q.keep = Vec::new();
            out.push((si, q));
        }
        out.sort_by(|a, b| a.1.score.total_cmp(&b.1.score).then(a.0.cmp(&b.0)));
        let q = &mut self.qc;
        q.scores = out;
        q.view = QcView::Score;
        q.note = None;
        let low = q.scores.iter().filter(|s| s.1.score < 80.0).count();
        self.status = format!("Scored {}.{}", super::glance::count_of(n, "file", "files"), if low > 0 { format!(" {low} below 80, at the top of the list.") } else { String::new() });
    }

    /// The QC screen.
    pub(super) fn qc_screen(&mut self, ui: &mut egui::Ui) {
        if self.session.samples().is_empty() {
            ui.centered_and_justified(|ui| ui.label(RichText::new("Load samples first.").color(theme::muted())));
            return;
        }
        self.qc_sync();
        self.qc_step(ui.ctx());
        if self.qc_view_reason(self.qc.view).is_some() {
            self.qc.view = QcView::Score;
        }
        let wide = if ui.ctx().screen_rect().width() < 1200.0 { 280.0 } else { 330.0 };
        self.dock(ui, Side::Left, wide, |app, ui| app.qc_files(ui));
        self.dock(ui, Side::Right, 320.0, |app, ui| app.qc_instrument(ui));
        egui::CentralPanel::default().frame(egui::Frame::none().inner_margin(egui::Margin::same(14.0))).show_inside(ui, |ui| {
            super::theme::panel_scroll(ui, |ui| {
                // the scroll bar has its own strip, beside the panels
                ui.set_max_width(ui.available_width() - 10.0);
                match self.qc.view {
                QcView::Score => self.qc_score_view(ui),
                QcView::Cleaning => self.qc_clean_view(ui),
                QcView::LeveyJennings => self.qc_lj_view(ui),
                QcView::Bead => self.qc_bead_view(ui),
                QcView::Limits => self.qc_limits_view(ui),
                QcView::Library => self.qc_library_view(ui),
            }});
        });
    }

    /// The Files dock: score bar and name, lowest score first.
    fn qc_files(&mut self, ui: &mut egui::Ui) {
        egui::Frame::none().inner_margin(egui::Margin::same(10.0)).show(ui, |ui| {
            let names: Vec<String> = self.session.samples().iter().map(|s| s.name.clone()).collect();
            let short = theme::distinct_names(&names);
            let order: Vec<(usize, Option<f64>)> = self.qc.scores.iter().map(|(s, q)| (*s, Some(q.score))).chain((0..names.len()).filter(|i| self.qc.scores.iter().all(|s| s.0 != *i)).map(|i| (i, None))).collect();
            let ids = self.qc.known.clone();
            let mut pick = None;
            let font = egui::TextStyle::Button.resolve(ui.style());
            let name_w = (ui.available_width() - 34.0 - 24.0 - RATE_W - 52.0 - 5.0 * 10.0 - 8.0).max(60.0);
            egui::Grid::new("qc_files").num_columns(4).striped(true).spacing([10.0, 3.0]).show(ui, |ui| {
                ui.label(RichText::new("Score").color(theme::muted()).size(11.5)).on_hover_text(SCORE_TIP);
                ui.label(RichText::new("Flow rate").color(theme::muted()).size(11.5)).on_hover_text("Events per slice over each file's run, from start to end: a gap is a clog, a spike a burst.");
                ui.label(RichText::new("File").color(theme::muted()).size(11.5));
                ui.label(RichText::new("Removed").color(theme::muted()).size(11.5)).on_hover_text("% of events the file's rule removes, once it is worked out (Cleaning). A dot marks a file with a rule of its own.");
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
                    let line = self.qc_rate_line(ui.ctx(), si, ids[si]);
                    qc_charts::rate_line(ui, RATE_W, line.as_deref());
                    let on = self.qc.picked == Some(si);
                    let shown = theme::elide_middle(ui, short[si].trim_end_matches(".fcs"), &font, name_w);
                    if ui.add(egui::SelectableLabel::new(on, shown)).on_hover_text(&names[si]).clicked() {
                        pick = Some(si);
                    }
                    let m = self.qc_rule_of(si);
                    let own = self.qc.own.get(si).copied().flatten().is_some();
                    let gone = self.qc_gone(si, m).map_or("–".to_string(), |v| format!("{v:.1}%"));
                    ui.label(RichText::new(if own { format!("{gone} ●") } else { gone }).monospace().size(11.5).color(if own { theme::warn() } else { theme::muted() })).on_hover_text(if own { format!("Its own rule: {}", rule_name(m)) } else { rule_name(m).to_string() });
                    ui.end_row();
                }
            });
            if let Some(si) = pick {
                self.qc.picked = Some(si);
            }
            ui.add_space(6.0);
            theme::caption(ui, if self.qc.scores.is_empty() { "Run QC to score every file." } else if self.qc.scores.len() < names.len() { "Lowest score first; press Run QC to score the files marked —." } else { "Lowest score first." });
        });
    }

    /// The Instrument dock: `fcs_diagnostics` for the picked file.
    fn qc_instrument(&mut self, ui: &mut egui::Ui) {
        let Some(si) = self.qc.picked else { return };
        let state = hash_of(&self.qc.known);
        if self.qc.diag.as_ref().map(|d| (d.0, d.1)) != Some((si, state)) {
            self.qc.diag = Some((si, state, crate::fcs_diag::report_among(self.session.samples(), si)));
        }
        let text = self.qc.diag.as_ref().unwrap().2.clone();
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
                if !source.is_empty() {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| theme::caption(ui, source));
                }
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
        let id = self.qc.known[si];
        let Some(q) = self.qc.scores.iter().find(|s| s.0 == si).map(|s| s.1.clone()) else {
            ui.label(RichText::new(name.trim_end_matches(".fcs")).strong());
            ui.add_space(6.0);
            theme::caption(ui, "Run QC (toolbar) to score every file: margin and saturated events, flow-rate slices flagged by the generalized ESD test, and signal drift over the run.");
            ui.add_space(8.0);
            self.qc_run_panel(ui, si, id, &[]);
            return;
        };
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(name.trim_end_matches(".fcs")).strong());
            ui.label(RichText::new(format!("score {:.0} · {}", q.score, q.cause)).color(theme::muted()));
        });
        ui.add_space(8.0);
        let worst = self.qc_worst(si, id);
        let mut show = None;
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
                if q.drifting.is_empty() {
                    ui.label("no channel moves 1.2-fold or more over the run");
                } else {
                    ui.horizontal_wrapped(|ui| {
                        for c in &q.drifting {
                            if ui.link(c).on_hover_text("Show this channel over the run").clicked() {
                                show = Some(c.clone());
                            }
                        }
                        ui.label("move 1.2-fold or more over the run");
                    });
                }
                ui.end_row();
                if let Some((c, share)) = worst.filter(|w| w.1 >= 0.0005) {
                    ui.label(RichText::new("Most at the top").color(theme::muted()));
                    ui.horizontal(|ui| {
                        if ui.link(&c).on_hover_text("Show this channel over the run").clicked() {
                            show = Some(c.clone());
                        }
                        ui.label(format!("{:.2}% of its events", 100.0 * share));
                    });
                    ui.end_row();
                }
            });
            if q.no_time {
                theme::caption(ui, "No Time channel or too few events: the flow rate was not judged.");
            }
            theme::caption(ui, "The score is a summary, not a verdict: look at a low one in the Instrument panel and the Time plot before excluding a sample.");
        });
        if show.is_some() {
            self.qc.runs_kept.y_chan = show;
        }
        self.qc_run_panel(ui, si, id, &q.drifting);
    }

    /// The run as acquired: the flow rate, the drifting channels, and every event of one channel, all on one time
    /// axis.
    fn qc_run_panel(&mut self, ui: &mut egui::Ui, si: usize, id: u64, drifting: &[String]) {
        Self::qc_panel(ui, "The run", "", |ui| {
            let t = match self.qc_look(id) {
                None => return theme::caption(ui, "Reading the run…"),
                Some(Err(e)) => return theme::caption(ui, e),
                Some(Ok(t)) => t,
            };
            let channels: Vec<String> = self.session.sample(si).channels.iter().filter(|c| !c.to_ascii_uppercase().contains("TIME")).cloned().collect();
            let y = self.qc.runs_kept.y_chan.clone().filter(|y| channels.contains(y)).or_else(|| first_scatter(&channels));
            let mut v = self.qc_take_view(id);
            run_hint(ui, &t, &mut v);
            if t.removed.iter().any(|r| *r > 0.0) {
                theme::caption(ui, "Shaded: the slices the flow-rate test flags.");
            }
            qc_run::chart(ui, "Flow rate", if t.seconds { "events / s" } else { "events per stretch" }, &t, &t.rate, 110.0, false, &mut v);
            for d in drifting {
                let bare = |c: &str| c.trim_start_matches(crate::sample::COMP_PREFIX).to_string();
                if let Some((name, med)) = t.channels.iter().find(|c| bare(&c.0) == bare(d)) {
                    qc_run::chart(ui, name, "median", &t, med, 44.0, false, &mut v);
                }
            }
            if let Some(mut y) = y {
                self.qc_over_time(ui, si, id, &y, &t, &mut v);
                ui.horizontal(|ui| {
                    theme::caption(ui, "Every event, on");
                    let old = y.clone();
                    let label = self.session.channel_label(&y);
                    theme::combo("qc_y").width((ui.available_width() - 12.0).clamp(60.0, 190.0)).selected_text(label).show_ui(ui, |ui| {
                        for c in &channels {
                            ui.selectable_value(&mut y, c.clone(), self.session.channel_label(c));
                        }
                    });
                    if y != old {
                        self.qc.runs_kept.y_chan = Some(y);
                    }
                });
            }
            self.qc_put_view(ui.ctx(), v);
        });
    }

    /// Opens the QC screen's Cleaning view on the first file, cleaned by `method` (by name, as `run_qc` takes it).
    pub fn show_qc_cleaning(&mut self, method: &str) {
        self.set_module(super::Module::Qc);
        self.qc_sync();
        self.qc.view = QcView::Cleaning;
        self.qc.picked = Some(0).filter(|_| !self.session.samples().is_empty());
        self.qc.clean_method = CLEAN_METHODS.iter().position(|m| m.0 == method).unwrap_or(if method == "score" { SCORE } else { self.qc.rule });
        self.qc_clean_picked();
    }

    /// Cleans the picked file with one method (the same function `run_qc` calls), here and now.
    pub(crate) fn qc_clean_picked(&mut self) {
        let Some(si) = self.qc.picked else { return };
        self.qc_clean_now(si, self.qc.clean_method.min(SCORE));
    }

    /// Cleaning: the run, each method as a row under it showing what it removes and when, and the cells it removes.
    fn qc_clean_view(&mut self, ui: &mut egui::Ui) {
        let Some(si) = self.qc.picked else { return };
        let id = self.qc.known[si];
        let m = self.qc.clean_method.min(SCORE);
        Self::qc_heading(
            ui,
            "Cleaning",
            "run_qc",
            "Finds the events acquired while the run was unstable, with StreamFLOW QC or one of four published methods (each written from its paper and checked against the authors' R package). Nothing changes until you make the QC pass population.",
        );
        // the chosen method works by itself; the others when asked for
        self.qc_only(id);
        self.qc_want(id, Work::Clean(m), true);
        self.qc_rules_panel(ui, si);
        let base = self.qc_look(id);
        let mut v = self.qc_take_view(id);
        let done = self.qc_cleaned(si, m).cloned();
        Self::qc_panel(ui, self.session.sample(si).name.trim_end_matches(".fcs").to_string().as_str(), "", |ui| {
            let base = match (&done, base) {
                (Some(Ok(c)), _) => std::rc::Rc::new(c.trace.clone()),
                (_, Some(Ok(t))) => t,
                (_, Some(Err(e))) => return theme::caption(ui, e),
                (_, None) => return theme::caption(ui, "Reading the run…"),
            };
            run_hint(ui, &base, &mut v);
            // before the method is done the chart shows no shading of another's
            let mut shown = (*base).clone();
            if !matches!(done, Some(Ok(_))) {
                shown.removed.iter_mut().for_each(|r| *r = 0.0);
            }
            qc_run::chart(ui, "Flow rate", if base.seconds { "events / s" } else { "events per stretch" }, &shown, &shown.rate, 110.0, true, &mut v);
            ui.spacing_mut().item_spacing.y = 1.0;
            for k in qc_run::ORDER {
                let what = match self.qc_cleaned(si, k) {
                    Some(r) => Lane::Done(r),
                    None if self.qc_doing(id, &Work::Clean(k)) => Lane::Working,
                    None if self.qc.runs_kept.waits(id, k) => Lane::Waiting,
                    None => Lane::Not,
                };
                if qc_run::lane(ui, rule_name(k), TIPS[k], k == m, what, &base, &mut v) {
                    self.qc.clean_method = k;
                }
            }
            ui.add_space(6.0);
            if let Some(Ok(c)) = &done {
                removed_key(ui, &c.trace);
            }
            if qc_run::ORDER.iter().any(|&k| self.qc_cleaned(si, k).is_none() && !self.qc_doing(id, &Work::Clean(k)) && !self.qc.runs_kept.waits(id, k)) {
                if ui.link(RichText::new("Run all six").size(12.0)).on_hover_text("Every rule on this file, one after another; each row fills in when its rule is done.").clicked() {
                    qc_run::ORDER.iter().for_each(|&k| self.qc_want(id, Work::Clean(k), false));
                }
            }
        });
        self.qc_result(ui, si, id, m, done.as_ref());
        if let Some(Ok(c)) = &done {
            Self::qc_panel(ui, "Signal over the run", "", |ui| {
                theme::caption(ui, "Median of each fluorescence channel per stretch (arcsinh(x/150), compensated when the sample is), before cleaning.");
                ui.add_space(4.0);
                let n = c.trace.channels.len();
                for (i, (name, med)) in c.trace.channels.iter().enumerate() {
                    qc_run::chart(ui, name, "", &c.trace, med, 44.0, i + 1 == n, &mut v);
                }
            });
            Self::qc_panel(ui, "Which cells", "qc_report", |ui| {
                let Some((x, y)) = self.qc_axes(ui, si) else { return };
                self.qc_cells(ui, si, id, m, c, &x, &y, &v);
                ui.add_space(8.0);
                self.qc_before_after(ui, si, id, m, (x, y));
            });
        }
        self.qc_put_view(ui.ctx(), v);
    }

    /// What the chosen method removed, and the QC pass population from it: in this file or in every file.
    fn qc_result(&mut self, ui: &mut egui::Ui, si: usize, id: u64, m: usize, done: Option<&R<std::rc::Rc<qc_run::Cleaned>>>) {
        use super::assistant_tools::fmt_count;
        let label = rule_name(m);
        Self::qc_panel(ui, label, "run_qc", |ui| {
            match done {
                None => theme::caption(ui, "Working on this file…"),
                Some(Err(e)) => theme::caption(ui, format!("{label} could not clean this file: {e}")),
                Some(Ok(c)) => {
                    let (n, gone) = (c.keep.len(), c.gone());
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(format!("{:.2}% removed", 100.0 * gone as f64 / n.max(1) as f64)).strong());
                        ui.label(RichText::new(format!("{} of {} events · {}", fmt_count(gone), fmt_count(n), c.detail)).color(theme::muted()));
                    });
                    if gone as f64 > 0.2 * n as f64 {
                        ui.label(RichText::new("⚠  More than 20% removed: look at the run above before trusting this acquisition.").color(theme::warn()));
                    }
                }
            }
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                if let Some(Ok(c)) = done {
                    if ui.button(if self.qc.known.len() > 1 { format!("Make '{QC_PASS}' in this file only") } else { format!("Make '{QC_PASS}' from this") }).on_hover_text("The kept events become the QC pass population under All Events (updated in place if it exists; one undo step).").clicked() {
                        let msg = match self.put_qc_pass(si, &c.keep, QC_PASS, label) {
                            Ok(()) => format!("'{QC_PASS}' holds the {} events {label} kept.", fmt_count(c.keep.len() - c.gone())),
                            Err(e) => format!("'{QC_PASS}' not made: {e}"),
                        };
                        self.status = msg.clone();
                        self.qc.note = Some((Some(id), msg));
                    }
                }
            });
            if let Some((of, note)) = &self.qc.note {
                if of.map_or(true, |o| o == id) {
                    theme::caption(ui, note.clone());
                }
            }
        });
    }

    /// The two channels of the cell plots, chosen here.
    fn qc_axes(&mut self, ui: &mut egui::Ui, si: usize) -> Option<(String, String)> {
        let channels = self.session.sample(si).channels.clone();
        let own = self.qc.ba_axes.clone().filter(|a| channels.contains(&a.0) && channels.contains(&a.1));
        let current = own.or_else(|| crate::qc_compare::default_axes(self.session.sample(si)))?;
        let (mut x, mut y) = current.clone();
        ui.horizontal(|ui| {
            for (label, id, v) in [("X", "qc_ba_x", &mut x), ("Y", "qc_ba_y", &mut y)] {
                ui.label(label);
                theme::combo(id).width(170.0).selected_text(self.session.channel_label(v)).show_ui(ui, |ui| {
                    for c in &channels {
                        ui.selectable_value(v, c.clone(), self.session.channel_label(c));
                    }
                });
            }
        });
        if (&x, &y) != (&current.0, &current.1) {
            self.qc.ba_axes = Some((x.clone(), y.clone()));
        }
        Some((x, y))
    }

    /// How far each channel's median moved, and the figure for a report (`crate::qc_compare`, the same one `qc_report`
    /// saves).
    fn qc_before_after(&mut self, ui: &mut egui::Ui, si: usize, id: u64, m: usize, axes: (String, String)) {
        let (tex, ba) = match self.qc_figure(id, Work::Figure(m, axes.0, axes.1)) {
            None => return theme::caption(ui, "Comparing every channel before and after…"),
            Some(Err(e)) => return theme::caption(ui, e),
            Some(Ok(f)) => f,
        };
        if !ba.changes.is_empty() {
            theme::caption(ui, "Each fluorescence channel on its axis scale, largest move first: median before -> after, in robust SDs of all events. Click a channel to put it on Y.");
            let mut pick = None;
            egui::Grid::new("qc_ba_changes").num_columns(5).striped(true).spacing([18.0, 2.0]).show(ui, |ui| {
                for h in ["Channel", "Median before", "Median after", "Move (SD)", "Removed events' median"] {
                    ui.label(RichText::new(h).color(theme::muted()).size(11.5));
                }
                ui.end_row();
                let mut v: Vec<&crate::qc_compare::ChannelChange> = ba.changes.iter().collect();
                v.sort_by(|a, b| b.shift_sd().abs().total_cmp(&a.shift_sd().abs()));
                for c in v.into_iter().take(12) {
                    if ui.link(c.channel.as_str()).clicked() {
                        pick = Some(c.channel.clone());
                    }
                    ui.label(fmt_val(c.median_before));
                    ui.label(fmt_val(c.median_after));
                    let t = RichText::new(format!("{:+.2}", c.shift_sd()));
                    ui.label(if c.shift_sd().abs() >= 0.2 { t.color(theme::warn()) } else { t });
                    ui.label(if c.median_removed.is_finite() { fmt_val(c.median_removed) } else { "-".into() });
                    ui.end_row();
                }
            });
            if let Some(c) = pick.filter(|c| self.session.sample(si).channels.contains(c)) {
                if let Some(x) = self.qc.ba_axes.clone().or_else(|| crate::qc_compare::default_axes(self.session.sample(si))).map(|a| a.0) {
                    self.qc.ba_axes = Some((x, c));
                }
            }
        }
        ui.add_space(4.0);
        egui::CollapsingHeader::new("Figure for a report").id_salt("qc_figure").default_open(false).show(ui, |ui| {
            let w = ui.available_width().min(900.0);
            let sz = tex.size_vec2();
            ui.add(egui::Image::new(&tex).fit_to_exact_size(egui::vec2(w, w * sz.y / sz.x.max(1.0))));
        });
        if ui.button("Save figure as PDF…").on_hover_text("All, kept and removed events, the run and every channel before and after, as a vector PDF.").clicked() {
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

    /// The settings and data a result of these samples and this population rests on. A gate's move changes it, a new
    /// gate elsewhere too; without a population only the events count.
    fn qc_key(&self, samples: &[usize], path: &[String], settings: impl Hash) -> u64 {
        let data: Vec<(usize, u64, u64)> = samples.iter().map(|&s| (s, self.qc.known[s], if path.is_empty() { 0 } else { self.session.version(s) })).collect();
        hash_of(&(data, path, settings))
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

    /// A Levey-Jennings result as the screen's Compute button keeps it.
    #[cfg(test)]
    pub(crate) fn qc_put_lj(&mut self, runs: &[usize], rcv: bool, baseline: usize, r: R<LjReport>) {
        self.qc_sync();
        let key = self.qc_key(runs, &[], (rcv, baseline));
        keep(&mut self.qc.lj, key, r);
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
        let baseline = if self.qc.baseline == 0 { runs.len() } else { self.qc.baseline.clamp(2, runs.len().max(2)) };
        let path = self.qc.population.clone();
        let key = self.qc_key(&runs, &path, (self.qc.rcv, baseline));
        ui.horizontal(|ui| {
            ui.label("Baseline runs");
            let mut b = if self.qc.baseline == 0 { runs.len() } else { self.qc.baseline };
            if ui.add(egui::DragValue::new(&mut b).range(2..=runs.len().max(2))).on_hover_text("The first runs that define the target and SD (20 or more in practice); all of them by default.").changed() {
                self.qc.baseline = if b >= runs.len() { 0 } else { b };
            }
            if ui.add_enabled(runs.len() >= 3, egui::Button::new(RichText::new("Compute").strong()).fill(theme::accent_dim())).on_disabled_hover_text("A Levey-Jennings series needs three or more runs").clicked() {
                let channels = self.qc_fluor_channels(runs[0]);
                let r = self.lj_report(&runs, &path, &channels, self.qc.rcv, baseline);
                keep(&mut self.qc.lj, key, r);
            }
        });
        ui.add_space(6.0);
        let Some(r) = kept(&self.qc.lj, key) else { return not_yet(ui, &self.qc.lj, "Compute") };
        let used = runs;
        match r {
            Err(e) => theme::caption(ui, e),
            Ok(rep) => {
                let short: Vec<String> = used.iter().map(|&s| names[s].trim_end_matches(".fcs").to_string()).collect();
                if let Some(k) = qc_charts::levey_jennings(ui, &rep, &short, baseline) {
                    self.qc.picked = Some(used[k]);
                    self.qc.view = QcView::Score;
                }
                ui.add_space(10.0);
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
        let (si, path, peaks) = (self.qc.bead_sample, self.qc.population.clone(), self.qc.bead_peaks);
        let key = self.qc_key(&[si], &path, peaks);
        ui.horizontal(|ui| {
            ui.label("Peaks");
            ui.add(egui::DragValue::new(&mut self.qc.bead_peaks).range(0..=20).custom_formatter(|v, _| if v == 0.0 { "found".into() } else { format!("{v:.0}") })).on_hover_text("The number of bead peaks expected; 'found' lets the data decide.");
            if ui.add(egui::Button::new(RichText::new("Find peaks").strong()).fill(theme::accent_dim())).clicked() {
                let key = self.qc_key(&[si], &path, self.qc.bead_peaks);
                let channels = self.qc_fluor_channels(si);
                let expected = (self.qc.bead_peaks > 0).then_some(self.qc.bead_peaks);
                self.qc.mef_fits.clear();
                let r = self.node_at(si, &path).and_then(|node| self.bead_report(si, node, &channels, expected, None));
                keep(&mut self.qc.bead, key, r);
            }
        });
        ui.add_space(6.0);
        let Some(r) = kept(&self.qc.bead, key) else { return not_yet(ui, &self.qc.bead, "Find peaks") };
        match r {
            Err(e) => theme::caption(ui, e),
            Ok(rows) => {
                if rows.iter().all(|r| r.peaks.is_err()) {
                    theme::caption(ui, "No bead peaks found on any channel: is this a multi-peak bead file?");
                }
                for r in &rows {
                    if let Ok(p) = &r.peaks {
                        let shape = self.shapes(ui.ctx(), &[si], &path, &r.channel);
                        let scale = self.session.default_scale_of(si, &r.channel);
                        qc_charts::bead_peaks(ui, &r.label, &shape, &scale, p);
                    }
                }
                ui.add_space(8.0);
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
                self.mef_rows(ui, &rows, si, &path);
            }
        }
    }

    /// Calibration to molecules: the lot's values are written beside the peaks found, and the fit is shown at once.
    fn mef_rows(&mut self, ui: &mut egui::Ui, rows: &[super::assistant_beadqc::BeadChannel], si: usize, path: &[String]) {
        ui.add_space(6.0);
        theme::section(ui, "Calibrate to MEF");
        theme::caption(ui, "Write the values from the bead lot's sheet, dimmest peak first, 0 for a blank bead.");
        let mut make = None;
        egui::Grid::new("qc_mef").num_columns(3).spacing([14.0, 4.0]).show(ui, |ui| {
            for r in rows {
                let Ok(p) = &r.peaks else { continue };
                ui.label(&r.label).on_hover_text(&r.channel);
                let t = self.qc.mef.entry(r.channel.clone()).or_default();
                let hint = format!("{} values, such as 0 646 1704", p.len());
                let writing = ui.add_sized([260.0, 22.0], egui::TextEdit::singleline(t).hint_text(RichText::new(hint).color(theme::muted()))).has_focus();
                let t = t.clone();
                let old = self.qc.mef_fits.get(&r.channel).is_none_or(|f| f.0 != t);
                if t.trim().is_empty() || (writing && old) {
                    ui.label("");
                } else {
                    let vals: Result<Vec<f64>, String> = t.split([' ', ';', ',']).filter(|x| !x.is_empty()).map(|x| x.parse::<f64>().map_err(|_| format!("{x} is not a number."))).collect();
                    if old {
                        let fit = vals.and_then(|v| {
                            let node = self.node_at(si, path)?;
                            let known = sf_core::json::Json::obj().with(&r.channel, sf_core::json::Json::Arr(v.into_iter().map(sf_core::json::Json::num).collect()));
                            let b = self.bead_report(si, node, std::slice::from_ref(&r.channel), None, Some(&known))?.remove(0);
                            let out = b.used.iter().filter(|u| !**u).count();
                            b.peaks?;
                            b.mef.ok_or("no MEF values")?.map(|f| (f, out))
                        });
                        self.qc.mef_fits.insert(r.channel.clone(), (t, fit));
                    }
                    let fit = &self.qc.mef_fits[&r.channel].1;
                    ui.horizontal(|ui| match fit {
                        Ok((f, out)) => {
                            let off = f.residual_pct.iter().filter(|x| x.is_finite()).fold(0.0f64, |m, x| m.max(x.abs()));
                            let left = match out { 0 => String::new(), 1 => "; 1 peak at the end of the range left out".into(), n => format!("; {n} peaks at the ends of the range left out") };
                            ui.label(format!("R² {:.4}, worst peak off by {off:.1}%{left}", f.r2));
                            if ui.button("Make the MEF channel").on_hover_text("In every sample. Only for files recorded at the beads' voltages.").clicked() {
                                make = Some((format!("MEF {}", r.channel), f.formula(&r.channel)));
                            }
                        }
                        Err(e) => {
                            ui.label(RichText::new(e).color(theme::warn()));
                        }
                    });
                }
                ui.end_row();
            }
        });
        if let Some((name, expr)) = make {
            let out = self.run_as_user("create_formula_channel", &sf_core::json::Json::obj().with("name", sf_core::json::Json::Str(name)).with("expression", sf_core::json::Json::Str(expr)));
            if out.is_error {
                self.fail(out.text);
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
        let path = self.qc.population.clone();
        let all: Vec<usize> = blanks.iter().chain(&low).copied().collect();
        let key = self.qc_key(&all, &path, (blanks.len(), self.qc.cv.to_bits()));
        ui.horizontal(|ui| {
            ui.label("CV target");
            ui.add(egui::DragValue::new(&mut self.qc.cv).range(1.0..=100.0).suffix("%"));
            let ok = !blanks.is_empty() && !self.qc.population.is_empty();
            if ui.add_enabled(ok, egui::Button::new(RichText::new("Compute").strong()).fill(theme::accent_dim())).on_disabled_hover_text("Mark one or more blank samples and pick a population").clicked() {
                let groups: Vec<Vec<usize>> = if low.is_empty() { vec![] } else { vec![low.clone()] };
                let r = self.limits_report(&path, &blanks, &groups, self.qc.cv);
                let key = self.qc_key(&all, &path, (blanks.len(), self.qc.cv.to_bits()));
                keep(&mut self.qc.limits, key, r);
            }
        });
        ui.add_space(6.0);
        let Some(r) = kept(&self.qc.limits, key) else { return not_yet(ui, &self.qc.limits, "Compute") };
        match r {
            Err(e) => theme::caption(ui, e),
            Ok(rep) => {
                let l = &rep.limits;
                qc_charts::limits_line(ui, &rep);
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
        let model: Vec<u64> = self.spec.model.iter().map(|m| m.qc.condition.to_bits()).collect();
        let lib_key = |path: &str, tol: f64| hash_of(&(path, tol.to_bits(), &model, std::fs::metadata(path).and_then(|m| m.modified()).ok()));
        ui.horizontal(|ui| {
            ui.label("Tolerance");
            ui.add(egui::DragValue::new(&mut self.qc.tol).range(0.001..=0.5).speed(0.005).fixed_decimals(3));
            let path = self.qc.lib_path.trim().to_string();
            if ui.add_enabled(!path.is_empty(), egui::Button::new(RichText::new("Compare").strong()).fill(theme::accent_dim())).clicked() {
                let r = self.library_report(&path, self.qc.tol);
                keep(&mut self.qc.lib, lib_key(&path, self.qc.tol), r);
            }
        });
        ui.add_space(6.0);
        let Some(r) = kept(&self.qc.lib, lib_key(self.qc.lib_path.trim(), self.qc.tol)) else { return not_yet(ui, &self.qc.lib, "Compare") };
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
pub(super) fn removed_fill(extra: f64) -> Option<Color32> {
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

fn hash_of(v: &impl Hash) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    v.hash(&mut h);
    h.finish()
}

/// Forward scatter (area first), else the first channel there is.
fn first_scatter(channels: &[String]) -> Option<String> {
    let c = |f: &dyn Fn(&String) -> bool| channels.iter().find(|c| f(c)).cloned();
    c(&|c| sf_core::paramclass::is_channel(c, "FSC-A")).or_else(|| c(&|c| sf_core::paramclass::upper_name(c).starts_with("FSC"))).or_else(|| channels.first().cloned())
}

/// What the pointer does on the charts, or the stretch shown and the way back to the whole run.
fn run_hint(ui: &mut egui::Ui, t: &QcTrace, v: &mut qc_run::View) {
    if v.span.is_none() {
        return theme::caption(ui, "Drag along a chart to look closer at a stretch; all charts follow.");
    }
    ui.horizontal_wrapped(|ui| match v.span {
        None => {}
        Some((a, b)) => {
            theme::caption(ui, format!("Showing {} to {}.", qc_run::moment(t, a), qc_run::moment(t, b)));
            if ui.link(RichText::new("Whole run").size(12.0)).on_hover_text("Also double-click or Esc").clicked() {
                v.span = None;
            }
        }
    });
}
