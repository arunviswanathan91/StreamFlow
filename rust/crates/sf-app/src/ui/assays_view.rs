//! The Assays screen: dose-response (fit_dose_response), antibody titration (analyze_titration), absolute counts
//! (absolute_counts), and in `measure_view` brightness (stain_index) and voltage (voltage_walk). The inputs dock builds each tool's input, the tool fills the report below and the screen only
//! reads it, so its numbers are the tools'.

use super::analysis_view::{plot_area, Frame};
use super::docks::Side;
use super::{theme, App};
use crate::stats_table::pop_label;
use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, RichText, Stroke};
use sf_core::dose::{predict, DoseFit, DoseModel};
use sf_core::json::Json;
use sf_gating::GateTree;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tab {
    #[default]
    Dose,
    Titration,
    Counts,
    Brightness,
    Voltage,
}

impl Tab {
    pub const ALL: [Tab; 5] = [Tab::Dose, Tab::Titration, Tab::Counts, Tab::Brightness, Tab::Voltage];
    /// The button that runs the tab's tool.
    pub fn verb(self) -> &'static str {
        match self {
            Tab::Dose | Tab::Titration => "Fit",
            Tab::Counts => "Count",
            Tab::Brightness | Tab::Voltage => "Measure",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Tab::Dose => "Dose-response",
            Tab::Titration => "Titration",
            Tab::Counts => "Absolute counts",
            Tab::Brightness => "Brightness",
            Tab::Voltage => "Voltage",
        }
    }
}

/// fit_dose_response's numbers, as it printed them.
#[derive(Clone, Debug)]
pub struct DoseReport {
    /// "% of parent of CD3+" and so on
    pub what: String,
    pub model: DoseModel,
    pub fit: DoseFit,
    /// (sample, dose, response), by dose
    pub points: Vec<(usize, f64, f64)>,
    pub left_out: Vec<String>,
    /// the positive doses tested, lowest and highest
    pub range: (f64, f64),
    /// Z' with the positive and negative controls it came from; `Err` when controls were given but too few had a value
    pub z: Option<Result<(f64, usize, usize), String>>,
}

#[derive(Clone, Debug)]
pub struct TitrRow {
    pub sample: usize,
    pub conc: f64,
    pub cut: f64,
    pub pct_pos: f64,
    pub med_pos: f64,
    pub med_neg: f64,
    pub rsd_neg: f64,
    pub si: f64,
    /// the negatives sit brighter than at the lowest concentration (non-specific binding?)
    pub nonspecific: bool,
}

/// analyze_titration's numbers.
#[derive(Clone, Debug)]
pub struct TitrReport {
    pub channel: String,
    pub population: String,
    pub rows: Vec<TitrRow>,
    pub skipped: Vec<String>,
    /// SImax, K and c90 of the saturation fit, or why there is none
    pub fit: Result<(f64, f64, f64), String>,
    /// the recommended row and the row with the highest SI (indices into `rows`)
    pub rec: usize,
    pub best: usize,
    /// no row reaches 90% of SImax, so the recommendation is the best measured
    pub none_reach: bool,
    /// c90 lies above the highest concentration tested
    pub unsaturated: bool,
}

#[derive(Clone, Debug)]
pub struct CountRow {
    pub population: String,
    pub events: usize,
    pub per_ul: f64,
    /// Poisson CV in %, infinite with no events
    pub cv: f64,
}

#[derive(Clone, Debug)]
pub struct CountSample {
    pub sample: usize,
    pub name: String,
    /// "1520 bead events" or "50.00 uL acquired"
    pub how: String,
    pub rows: Vec<CountRow>,
    /// why this sample has no count
    pub none: Option<String>,
}

/// absolute_counts' numbers.
#[derive(Clone, Debug)]
pub struct CountsReport {
    pub beads: Option<String>,
    pub dilution: f64,
    pub samples: Vec<CountSample>,
    pub low_beads: Vec<String>,
}

#[derive(Default)]
pub struct State {
    pub tab: Tab,
    pub doses: Vec<String>,
    pub dose_kw: Option<String>,
    pub five: bool,
    pub median: bool,
    pub population: Vec<String>,
    pub channel: String,
    pub pos: Vec<bool>,
    pub neg: Vec<bool>,
    pub concs: Vec<String>,
    pub conc_kw: Option<String>,
    pub t_channel: String,
    pub t_population: Vec<String>,
    pub beads: Option<Vec<String>>,
    pub beads_per_test: String,
    pub volume: String,
    pub count_pops: Vec<Vec<String>>,
    pub dose: Option<DoseReport>,
    pub titr: Option<TitrReport>,
    pub counts: Option<CountsReport>,
    pub b_population: Vec<String>,
    /// the unstained tube; None finds it by its name
    pub b_unstained: Option<usize>,
    pub same_antigen: bool,
    /// the tube whose numbers the dock shows
    pub b_pick: Option<usize>,
    pub v_channel: String,
    pub v_population: Vec<String>,
    pub bright: Option<super::measure_view::BrightReport>,
    pub volt: Option<super::measure_view::VoltReport>,
    /// the last run's error, shown above the results
    pub note: Option<String>,
}

fn num(s: &str) -> Option<f64> {
    s.trim().parse::<f64>().ok().filter(|v| v.is_finite())
}

fn path_json(p: &[String]) -> Json {
    Json::Arr(p.iter().map(|s| Json::Str(s.clone())).collect())
}

/// The number formatting the dose tools print with.
fn g(v: f64) -> String {
    super::assistant_dose::g(v)
}

impl App {
    fn assays_sync(&mut self) {
        let n = self.session.samples().len();
        let a = &mut self.assays;
        a.doses.resize(n, String::new());
        a.concs.resize(n, String::new());
        a.pos.resize(n, false);
        a.neg.resize(n, false);
        let chans = self.session.sample(0).channels.clone();
        let fl = || chans.iter().find(|c| !super::assistant_beadqc::is_scatter_or_time(c)).or(chans.first()).cloned().unwrap_or_default();
        if !chans.contains(&a.channel) {
            a.channel = fl();
        }
        if !chans.contains(&a.t_channel) {
            a.t_channel = fl();
        }
        if !chans.contains(&a.v_channel) {
            a.v_channel = fl();
        }
        a.b_unstained = a.b_unstained.filter(|&i| i < n);
    }

    /// Every population path of sample 0's tree, All Events first (as an empty path).
    fn assay_paths(&self) -> Vec<Vec<String>> {
        let t = self.session.tree(0);
        t.self_and_descendants(GateTree::ROOT).unwrap_or_default().into_iter().filter_map(|n| t.path(n).ok()).collect()
    }

    /// FCS keywords (not the $ ones) whose value is a number in every sample: the candidates for a dose or a
    /// concentration.
    pub(crate) fn numeric_keywords(&self) -> Vec<String> {
        let samples = self.session.samples();
        let Some(first) = samples.first() else { return vec![] };
        let numeric = |v: &str| v.split_whitespace().next().and_then(|t| t.parse::<f64>().ok()).is_some();
        let mut out: Vec<String> = first
            .keywords
            .iter()
            .filter(|(k, v)| !k.starts_with('$') && numeric(v))
            .map(|(k, _)| k.clone())
            .filter(|k| samples.iter().all(|s| s.keywords.iter().any(|(k2, v2)| k2.eq_ignore_ascii_case(k) && numeric(v2))))
            .collect();
        out.sort();
        out
    }

    fn has_vol(&self) -> bool {
        self.session.samples().iter().any(|s| s.keywords.iter().any(|(k, v)| k.trim_start_matches('$').eq_ignore_ascii_case("VOL") && num(v).is_some()))
    }

    /// Why the tab's Fit cannot run yet (None when it can).
    pub(crate) fn assays_reason(&self) -> Option<&'static str> {
        let a = &self.assays;
        match a.tab {
            Tab::Dose => (a.dose_kw.is_none() && !a.doses.iter().any(|d| num(d).is_some())).then_some("Give the doses first"),
            Tab::Titration => (a.conc_kw.is_none() && !a.concs.iter().any(|c| num(c).is_some())).then_some("Give one concentration per sample first"),
            Tab::Counts => {
                if a.count_pops.is_empty() {
                    Some("Tick the populations to count first")
                } else if a.beads.is_none() && !self.has_vol() {
                    Some("No counting beads and no $VOL keyword in these files")
                } else if a.beads.is_some() && (num(&a.beads_per_test).is_none() || num(&a.volume).is_none()) {
                    Some("Give the beads per test and the sample volume")
                } else {
                    None
                }
            }
            Tab::Brightness => self.brightness_reason(),
            Tab::Voltage => self.voltage_reason(),
        }
    }

    /// The input of the tab's tool, from the Inputs dock.
    pub(crate) fn assays_input(&self) -> (&'static str, Json) {
        let a = &self.assays;
        let n = self.session.samples().len();
        let samples = |f: &dyn Fn(usize) -> bool| Json::Arr((0..n).filter(|&i| f(i)).map(|i| Json::Num(i as f64)).collect());
        match a.tab {
            Tab::Dose => {
                let mut input = Json::obj().with("population", path_json(&a.population)).with("model", Json::Str(if a.five { "5pl" } else { "4pl" }.into()));
                input = if a.median { input.with("metric", Json::Str("median".into())).with("channel", Json::Str(a.channel.clone())) } else { input.with("metric", Json::Str("pct_parent".into())) };
                input = match &a.dose_kw {
                    Some(k) => input.with("dose_keyword", Json::Str(k.clone())),
                    None => {
                        let mut m = Json::obj();
                        for (i, d) in a.doses.iter().enumerate() {
                            if let Some(v) = num(d) {
                                m = m.with(&i.to_string(), Json::Num(v));
                            }
                        }
                        input.with("doses", m)
                    }
                };
                if a.pos.iter().any(|&b| b) {
                    input = input.with("positive_controls", samples(&|i| a.pos[i]));
                }
                if a.neg.iter().any(|&b| b) {
                    input = input.with("negative_controls", samples(&|i| a.neg[i]));
                }
                ("fit_dose_response", input)
            }
            Tab::Titration => {
                let mut input = Json::obj().with("channel", Json::Str(a.t_channel.clone())).with("population", path_json(&a.t_population));
                input = match &a.conc_kw {
                    Some(k) => input.with("concentration_keyword", Json::Str(k.clone())),
                    None => {
                        let mut m = Json::obj();
                        for (i, c) in a.concs.iter().enumerate() {
                            if let Some(v) = num(c) {
                                m = m.with(&i.to_string(), Json::Num(v));
                            }
                        }
                        // only the samples with a concentration: the others are not part of the titration
                        input = input.with("samples", samples(&|i| num(&a.concs[i]).is_some()));
                        input.with("concentrations", m)
                    }
                };
                ("analyze_titration", input)
            }
            Tab::Counts => {
                let mut input = Json::obj().with("populations", Json::Arr(a.count_pops.iter().map(|p| path_json(p)).collect()));
                if let Some(b) = &a.beads {
                    input = input.with("beads", path_json(b)).with("beads_per_test", Json::Num(num(&a.beads_per_test).unwrap_or(0.0))).with("sample_volume_ul", Json::Num(num(&a.volume).unwrap_or(0.0)));
                }
                ("absolute_counts", input)
            }
            Tab::Brightness => {
                let mut input = Json::obj().with("population", path_json(&a.b_population)).with("same_antigen", Json::Bool(a.same_antigen));
                if let Some(u) = a.b_unstained {
                    input = input.with("unstained", Json::Num(u as f64));
                }
                ("stain_index", input)
            }
            Tab::Voltage => ("voltage_walk", Json::obj().with("channel", Json::Str(a.v_channel.clone())).with("population", path_json(&a.v_population))),
        }
    }

    /// Fit (or Count): the tab's tool on the Inputs dock's choices.
    pub(crate) fn run_assay(&mut self) {
        if let Some(why) = self.assays_reason() {
            self.status = why.to_string();
            return;
        }
        let (tool, input) = self.assays_input();
        let label = match self.assays.tab {
            Tab::Dose => "Fitting the dose-response…",
            Tab::Titration => "Fitting the titration…",
            Tab::Counts => "Counting…",
            Tab::Brightness => "Measuring the stains…",
            Tab::Voltage => "Measuring the walk…",
        };
        self.run_busy(label, move |app| {
            let out = app.run_tool(tool, &input);
            if out.is_error {
                app.status = format!("Cannot run {tool}: {}", out.text.lines().next().unwrap_or_default());
                app.assays.note = Some(out.text);
            } else {
                app.status = out.text.lines().next().unwrap_or_default().to_string();
                app.assays.note = None;
            }
        });
    }

    /// The toolbar's part of the screen: the three tabs, Fit (or Count) and Open Kinetic.
    pub(super) fn assays_tools(&mut self, ui: &mut egui::Ui, busy: bool) {
        for t in Tab::ALL {
            if ui.add(egui::SelectableLabel::new(self.assays.tab == t, t.label())).clicked() {
                self.assays.tab = t;
            }
        }
        ui.separator();
        let reason = self.assays_reason();
        let r = ui.add_enabled(!busy && reason.is_none(), egui::Button::new(RichText::new(self.assays.tab.verb()).strong()).fill(theme::accent_dim()));
        let r = match reason {
            Some(why) => r.on_disabled_hover_text(why),
            None => r,
        };
        if r.clicked() {
            self.run_assay();
        }
        ui.separator();
        if ui.button("Open Kinetic").on_hover_text("A channel's median over acquisition time, per sample and group").clicked() {
            self.set_module(super::Module::Kinetic);
        }
    }

    pub(super) fn assays_screen(&mut self, ui: &mut egui::Ui) {
        if self.session.samples().is_empty() {
            ui.centered_and_justified(|ui| ui.label(RichText::new("Load samples first.").color(theme::muted())));
            return;
        }
        self.assays_sync();
        self.dock(ui, Side::Left, 290.0, |app, ui| app.assays_inputs(ui));
        egui::CentralPanel::default().frame(egui::Frame::none().inner_margin(egui::Margin::same(14.0))).show_inside(ui, |ui| {
            super::theme::panel_scroll(ui, |ui| {
                if let Some(n) = &self.assays.note {
                    ui.label(RichText::new(n.lines().next().unwrap_or_default()).color(theme::warn())).on_hover_text(n.as_str());
                    ui.add_space(6.0);
                }
                match self.assays.tab {
                    Tab::Dose => self.assays_dose_view(ui),
                    Tab::Titration => self.assays_titr_view(ui),
                    Tab::Counts => self.assays_counts_view(ui),
                    Tab::Brightness => self.brightness_view(ui),
                    Tab::Voltage => self.voltage_view(ui),
                }
            });
        });
    }

    // ---------------------------------------------------------------- the Inputs dock

    fn assays_inputs(&mut self, ui: &mut egui::Ui) {
        egui::Frame::none().inner_margin(egui::Margin::same(10.0)).show(ui, |ui| {
            super::theme::panel_scroll(ui, |ui| {
                match self.assays.tab {
                    Tab::Dose => self.assays_dose_inputs(ui),
                    Tab::Titration => self.assays_titr_inputs(ui),
                    Tab::Counts => self.assays_counts_inputs(ui),
                    Tab::Brightness => self.brightness_inputs(ui),
                    Tab::Voltage => self.voltage_inputs(ui),
                }
                ui.add_space(10.0);
                let reason = self.assays_reason();
                let busy = self.is_busy();
                let label = self.assays.tab.verb();
                let r = ui.add_enabled(!busy && reason.is_none(), egui::Button::new(RichText::new(label).strong()).fill(theme::accent_dim()).min_size(egui::vec2(ui.available_width(), 30.0)));
                let r = match reason {
                    Some(why) => r.on_disabled_hover_text(why),
                    None => r,
                };
                if r.clicked() {
                    self.run_assay();
                }
                ui.add_space(10.0);
                theme::section(ui, "Also");
                for w in [super::sheet::Work::Beads, super::sheet::Work::HowMany] {
                    self.sheet_button(ui, w, 0, &[]);
                }
            });
        });
    }

    pub(super) fn pop_combo(&self, ui: &mut egui::Ui, id: &str, label: &str, cur: &mut Vec<String>) {
        let paths = self.assay_paths();
        ui.horizontal(|ui| {
            ui.label(label);
            theme::combo(id).width(170.0).selected_text(pop_label(cur)).show_ui(ui, |ui| {
                for p in paths {
                    if ui.selectable_label(*cur == p, pop_label(&p)).clicked() {
                        *cur = p;
                    }
                }
            });
        });
    }

    pub(super) fn channel_combo(&self, ui: &mut egui::Ui, id: &str, cur: &mut String) {
        let chans = self.session.sample(0).channels.clone();
        ui.horizontal(|ui| {
            ui.label("Channel");
            theme::combo(id).width(170.0).selected_text(cur.clone()).show_ui(ui, |ui| {
                let q = theme::param_search(ui, id, chans.len(), true);
                for c in chans.into_iter().filter(|c| theme::param_matches(&q, &[c.as_str()])) {
                    if ui.selectable_label(*cur == c, c.as_str()).clicked() {
                        *cur = c;
                    }
                }
            });
        });
    }

    /// A box per sample, or an FCS keyword holding the number for every sample.
    fn per_sample_boxes(&mut self, ui: &mut egui::Ui, id: &str, concs: bool) {
        let names: Vec<String> = self.session.samples().iter().map(|s| s.name.trim_end_matches(".fcs").to_string()).collect();
        let short = theme::distinct_names(&names);
        let kws = self.numeric_keywords();
        let mut kw = if concs { self.assays.conc_kw.clone() } else { self.assays.dose_kw.clone() };
        let boxes = if concs { &mut self.assays.concs } else { &mut self.assays.doses };
        egui::Grid::new(id).num_columns(2).spacing([8.0, 3.0]).show(ui, |ui| {
            for (i, name) in short.iter().enumerate() {
                ui.add_enabled(kw.is_none(), egui::TextEdit::singleline(&mut boxes[i]).desired_width(70.0).hint_text(if concs { "conc." } else { "dose" }));
                ui.label(RichText::new(name.as_str()).size(12.0)).on_hover_text(&names[i]);
                ui.end_row();
            }
        });
        ui.horizontal(|ui| {
            ui.label("or keyword");
            let r = ui.add_enabled_ui(!kws.is_empty(), |ui| {
                theme::combo(format!("{id}_kw")).width(150.0).selected_text(kw.clone().unwrap_or_else(|| "—".into())).show_ui(ui, |ui| {
                    if ui.selectable_label(kw.is_none(), "—").clicked() {
                        kw = None;
                    }
                    for k in &kws {
                        if ui.selectable_label(kw.as_ref() == Some(k), k.as_str()).clicked() {
                            kw = Some(k.clone());
                        }
                    }
                });
            });
            if kws.is_empty() {
                r.response.on_hover_text("No keyword holds a number in every file");
            }
        });
        if concs {
            self.assays.conc_kw = kw;
        } else {
            self.assays.dose_kw = kw;
        }
    }

    fn assays_dose_inputs(&mut self, ui: &mut egui::Ui) {
        theme::section(ui, "Doses");
        self.per_sample_boxes(ui, "as_doses", false);
        theme::section(ui, "Model");
        ui.radio_value(&mut self.assays.five, false, "4-parameter log-logistic");
        ui.radio_value(&mut self.assays.five, true, "5-parameter log-logistic");
        ui.horizontal(|ui| {
            ui.label("Statistic");
            let cur = if self.assays.median { "Median" } else { "% of parent" };
            theme::combo("as_dose_stat").width(150.0).selected_text(cur).show_ui(ui, |ui| {
                ui.selectable_value(&mut self.assays.median, false, "% of parent");
                ui.selectable_value(&mut self.assays.median, true, "Median");
            });
        });
        let mut pop = self.assays.population.clone();
        self.pop_combo(ui, "as_dose_pop", "Population", &mut pop);
        self.assays.population = pop;
        if self.assays.median {
            let mut c = self.assays.channel.clone();
            self.channel_combo(ui, "as_dose_chan", &mut c);
            self.assays.channel = c;
        }
        ui.add_space(4.0);
        let names: Vec<String> = self.session.samples().iter().map(|s| s.name.trim_end_matches(".fcs").to_string()).collect();
        let short = theme::distinct_names(&names);
        egui::CollapsingHeader::new("Controls for Z′").id_salt("as_ctl").default_open(false).show(ui, |ui| {
            theme::caption(ui, "Tick the positive and negative control wells; they are left out of the curve.");
            egui::Grid::new("as_ctl_grid").num_columns(3).spacing([8.0, 2.0]).show(ui, |ui| {
                ui.label(RichText::new("Sample").color(theme::muted()).size(11.5));
                ui.label(RichText::new("Positive").color(theme::muted()).size(11.5));
                ui.label(RichText::new("Negative").color(theme::muted()).size(11.5));
                ui.end_row();
                for (i, name) in short.iter().enumerate() {
                    ui.label(RichText::new(name.as_str()).size(12.0)).on_hover_text(&names[i]);
                    if ui.checkbox(&mut self.assays.pos[i], "").changed() && self.assays.pos[i] {
                        self.assays.neg[i] = false;
                    }
                    if ui.checkbox(&mut self.assays.neg[i], "").changed() && self.assays.neg[i] {
                        self.assays.pos[i] = false;
                    }
                    ui.end_row();
                }
            });
        });
    }

    fn assays_titr_inputs(&mut self, ui: &mut egui::Ui) {
        theme::section(ui, "Concentrations");
        let mut c = self.assays.t_channel.clone();
        self.channel_combo(ui, "as_titr_chan", &mut c);
        self.assays.t_channel = c;
        let mut pop = self.assays.t_population.clone();
        self.pop_combo(ui, "as_titr_pop", "Population", &mut pop);
        self.assays.t_population = pop;
        ui.add_space(4.0);
        self.per_sample_boxes(ui, "as_concs", true);
        theme::caption(ui, "One concentration per sample, or an FCS keyword.");
    }

    fn assays_counts_inputs(&mut self, ui: &mut egui::Ui) {
        theme::section(ui, "Populations");
        let paths = self.assay_paths();
        for p in &paths {
            let mut on = self.assays.count_pops.contains(p);
            if ui.checkbox(&mut on, pop_label(p)).changed() {
                if on {
                    self.assays.count_pops.push(p.clone());
                } else {
                    self.assays.count_pops.retain(|q| q != p);
                }
            }
        }
        theme::section(ui, "Beads");
        ui.horizontal(|ui| {
            ui.label("Bead population");
            let cur = self.assays.beads.as_deref().map(pop_label).unwrap_or_else(|| "None".into());
            theme::combo("as_beads").width(150.0).selected_text(cur).show_ui(ui, |ui| {
                if ui.selectable_label(self.assays.beads.is_none(), "None").clicked() {
                    self.assays.beads = None;
                }
                for p in paths.iter().filter(|p| !p.is_empty()) {
                    if ui.selectable_label(self.assays.beads.as_ref() == Some(p), pop_label(p)).clicked() {
                        self.assays.beads = Some(p.clone());
                    }
                }
            });
        });
        let on = self.assays.beads.is_some();
        egui::Grid::new("as_bead_nums").num_columns(2).spacing([8.0, 3.0]).show(ui, |ui| {
            ui.label("Beads per test");
            ui.add_enabled(on, egui::TextEdit::singleline(&mut self.assays.beads_per_test).desired_width(90.0).hint_text("from the lot"));
            ui.end_row();
            ui.label("Sample volume (µL)");
            ui.add_enabled(on, egui::TextEdit::singleline(&mut self.assays.volume).desired_width(90.0));
            ui.end_row();
        });
        theme::caption(ui, "Without beads the acquired volume ($VOL) is used.");
    }

    // ---------------------------------------------------------------- results

    pub(super) fn empty_state(&self, ui: &mut egui::Ui, makes: &str) {
        let why = self.assays_reason();
        super::glance::ready(ui, makes, &[(why.is_none(), why.unwrap_or("Everything needed is given").to_string())], self.assays.tab.verb());
    }

    fn assays_dose_view(&mut self, ui: &mut egui::Ui) {
        let Some(r) = self.assays.dose.clone() else {
            return self.empty_state(ui, "The dose that gives half the effect, from one dose per sample");
        };
        let f = &r.fit;
        Self::qc_panel(ui, &format!("Dose-response of {}", r.what), "fit_dose_response", |ui| {
            ui.horizontal_wrapped(|ui| {
                theme::pill(ui, theme::Pill::Neutral, r.model.label());
                ui.label(RichText::new(format!("{} samples", r.points.len())).color(theme::muted()));
                if !f.converged {
                    theme::pill(ui, theme::Pill::Warn, "Did not converge");
                }
            });
            ui.add_space(6.0);
            dose_plot(ui, &r);
            if f.ec50 < r.range.0 || f.ec50 > r.range.1 {
                ui.label(RichText::new(format!("The EC50 lies outside the doses tested ({} to {}): it is an extrapolation.", g(r.range.0), g(r.range.1))).color(theme::warn()));
            }
        });
        ui.add_space(10.0);
        Self::qc_panel(ui, "Fit", "fit_dose_response", |ui| {
            let (c, d) = (f.params[1], f.params[2]);
            egui::Grid::new("as_fit").num_columns(6).striped(true).spacing([18.0, 4.0]).show(ui, |ui| {
                for h in ["Bottom", "Top", "EC50 (95% CI)", "Hill slope b", "R²", "Z′"] {
                    let l = ui.label(RichText::new(h).color(theme::muted()).size(11.5));
                    if h == "Hill slope b" {
                        l.on_hover_text("Ritz et al. 2015 parameterisation: b > 0 when the response falls as the dose rises");
                    }
                }
                ui.end_row();
                ui.label(g(c.min(d)));
                ui.label(g(c.max(d)));
                ui.label(format!("{} ({} to {})", g(f.ec50), g(f.ec50_ci.0), g(f.ec50_ci.1)));
                ui.label(g(f.params[0]));
                ui.label(format!("{:.4}", f.r_squared));
                match &r.z {
                    Some(Ok((z, _, _))) => ui.label(format!("{z:.3}")),
                    _ => ui.label(RichText::new("—").color(theme::muted())),
                };
                ui.end_row();
            });
            ui.add_space(4.0);
            theme::caption(ui, &format!("EC50 SE {} (delta method); on the log scale {} to {}. Residual SD {} on {} df.", g(f.ec50_se), g(f.ec50_ci_log.0), g(f.ec50_ci_log.1), g(f.residual_sd), f.df));
            match &r.z {
                Some(Ok((z, np, nn))) => {
                    let (kind, word) = if *z >= 0.5 { (theme::Pill::Ok, "Excellent window") } else if *z > 0.0 { (theme::Pill::Warn, "Marginal window") } else { (theme::Pill::Warn, "Controls overlap") };
                    ui.horizontal(|ui| {
                        theme::pill(ui, kind, word);
                        theme::caption(ui, &format!("Z′ from {np} positive and {nn} negative controls (Zhang 1999)."));
                    });
                }
                Some(Err(why)) => theme::caption(ui, why),
                None => theme::caption(ui, "Tick control wells under Controls for Z′ to get the assay window."),
            }
            if f.model == DoseModel::Ll5 {
                theme::caption(ui, &format!("Asymmetry g {}.", g(f.params[4])));
            }
        });
        ui.add_space(10.0);
        egui::CollapsingHeader::new(format!("Points ({})", r.points.len())).id_salt("as_pts").default_open(false).show(ui, |ui| {
            egui::Grid::new("as_pts_grid").num_columns(4).striped(true).spacing([18.0, 3.0]).show(ui, |ui| {
                for h in ["Sample", "Dose", "Response", "Fitted"] {
                    ui.label(RichText::new(h).color(theme::muted()).size(11.5));
                }
                ui.end_row();
                let names = self.session.samples().iter().map(|s| s.name.clone()).collect::<Vec<_>>();
                for (si, dv, v) in &r.points {
                    ui.label(names.get(*si).map(String::as_str).unwrap_or("?").trim_end_matches(".fcs"));
                    ui.label(g(*dv));
                    ui.label(g(*v));
                    ui.label(g(predict(r.model, &f.params, *dv)));
                    ui.end_row();
                }
            });
            if !r.left_out.is_empty() {
                theme::caption(ui, &format!("Left out: {}.", r.left_out.join(", ")));
            }
        });
    }

    fn assays_titr_view(&mut self, ui: &mut egui::Ui) {
        let Some(r) = self.assays.titr.clone() else {
            return self.empty_state(ui, "The antibody concentration that separates best");
        };
        Self::qc_panel(ui, &format!("Titration of {} in {}", r.channel, r.population), "analyze_titration", |ui| {
            let rec = &r.rows[r.rec];
            ui.horizontal_wrapped(|ui| {
                theme::pill(ui, theme::Pill::Ok, &format!("Use {}", g(rec.conc)));
                theme::caption(ui, if r.none_reach { "No concentration reaches 90% of SImax: this is the best measured." } else { "The lowest concentration tested whose SI reaches 90% of SImax." });
            });
            if r.unsaturated {
                ui.label(RichText::new("The fit has not saturated within the range tested: a higher concentration may still separate better.").color(theme::warn()));
            }
            ui.add_space(6.0);
            titr_plot(ui, &r);
            match &r.fit {
                Ok((smax, k, c90)) => theme::caption(ui, &format!("Saturation fit SI = SImax c / (K + c): SImax {smax:.2}, K {}, c90 {}. Highest SI {:.2} at {}.", g(*k), g(*c90), r.rows[r.best].si, g(r.rows[r.best].conc))),
                Err(e) => theme::caption(ui, &format!("No saturation fit ({e}); highest SI {:.2} at {}.", r.rows[r.best].si, g(r.rows[r.best].conc))),
            }
        });
        ui.add_space(10.0);
        Self::qc_panel(ui, "Per concentration", "analyze_titration", |ui| {
            egui::Grid::new("as_titr").num_columns(8).striped(true).spacing([16.0, 3.0]).show(ui, |ui| {
                for h in ["Concentration", "Cut", "% positive", "Median +", "Median −", "rSD −", "Stain index", ""] {
                    ui.label(RichText::new(h).color(theme::muted()).size(11.5));
                }
                ui.end_row();
                for (i, row) in r.rows.iter().enumerate() {
                    let t = |s: String| if i == r.rec { RichText::new(s).strong() } else { RichText::new(s) };
                    ui.label(t(g(row.conc)));
                    ui.label(format!("{:.0}", row.cut));
                    ui.label(format!("{:.1}", row.pct_pos));
                    ui.label(format!("{:.1}", row.med_pos));
                    ui.label(format!("{:.1}", row.med_neg));
                    ui.label(format!("{:.1}", row.rsd_neg));
                    ui.label(t(format!("{:.2}", row.si)));
                    if row.nonspecific {
                        theme::pill(ui, theme::Pill::Warn, "Negatives brighter").on_hover_text("The negatives sit brighter than at the lowest concentration: non-specific binding?");
                    } else {
                        ui.label("");
                    }
                    ui.end_row();
                }
            });
            ui.add_space(4.0);
            theme::caption(ui, "SI = (median+ − median−) / (2 rSD−), rSD = (p84.13 − p15.87) / 2 of the negatives (Maecker et al. 2004).");
            if !r.skipped.is_empty() {
                theme::caption(ui, &format!("Left out: {}.", r.skipped.join(", ")));
            }
        });
    }

    fn assays_counts_view(&mut self, ui: &mut egui::Ui) {
        let Some(r) = self.assays.counts.clone() else {
            return self.empty_state(ui, "Cells per µL, from counting beads or the measured volume ($VOL)");
        };
        let title = match &r.beads {
            Some(b) => format!("Cells per µL by counting beads ({b})"),
            None => "Cells per µL by acquired volume".to_string(),
        };
        Self::qc_panel(ui, &title, "absolute_counts", |ui| {
            if r.dilution != 1.0 {
                theme::caption(ui, &format!("Times the dilution {}.", r.dilution));
            }
            if !r.low_beads.is_empty() {
                ui.label(RichText::new(format!("Fewer than 1000 bead events in {}: acquire more beads for a precise count.", r.low_beads.join(", "))).color(theme::warn()));
            }
            egui::Grid::new("as_counts").num_columns(5).striped(true).spacing([18.0, 3.0]).show(ui, |ui| {
                for h in ["Sample", "Population", "Events", "Cells / µL", "CV"] {
                    ui.label(RichText::new(h).color(theme::muted()).size(11.5));
                }
                ui.end_row();
                for s in &r.samples {
                    let name = s.name.trim_end_matches(".fcs");
                    if let Some(why) = &s.none {
                        ui.label(name);
                        ui.label(RichText::new(why.as_str()).color(theme::muted()));
                        ui.end_row();
                        continue;
                    }
                    for (k, row) in s.rows.iter().enumerate() {
                        if k == 0 {
                            ui.label(name).on_hover_text(&s.how);
                        } else {
                            ui.label("");
                        }
                        ui.label(row.population.as_str());
                        ui.label(row.events.to_string());
                        ui.label(RichText::new(format!("{:.1}", row.per_ul)).strong());
                        if row.cv.is_finite() {
                            let l = ui.label(format!("{:.1}%", row.cv));
                            if row.cv > 10.0 {
                                l.on_hover_text("Over 10%: few events behind this count");
                            }
                        } else {
                            ui.label("—");
                        }
                        ui.end_row();
                    }
                }
            });
            ui.add_space(4.0);
            theme::caption(ui, "CV is the Poisson counting error of the events behind each number.");
        });
    }
}

/// Points, the fitted curve and the EC50 with its 95% CI, on a log dose axis; zero doses one decade below the lowest.
fn dose_plot(ui: &mut egui::Ui, r: &DoseReport) {
    let (lo, hi) = r.range;
    if !(lo.is_finite() && hi > 0.0) {
        return;
    }
    let zero_at = lo.log10() - 1.0;
    let lx = |d: f64| if d > 0.0 { d.log10() } else { zero_at };
    let has_zero = r.points.iter().any(|p| p.1 <= 0.0);
    let (x0, x1) = (if has_zero { zero_at } else { lo.log10() } - 0.3, hi.log10() + 0.3);
    let curve_x: Vec<f64> = (0..=120).map(|k| lo.log10() - 0.3 + (x1 - lo.log10() + 0.3) * k as f64 / 120.0).collect();
    let curve_y: Vec<f64> = curve_x.iter().map(|&x| predict(r.model, &r.fit.params, 10f64.powf(x))).collect();
    let ys = r.points.iter().map(|p| p.2).chain(curve_y.iter().copied()).filter(|v| v.is_finite());
    let (ymin, ymax) = ys.fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), v| (a.min(v), b.max(v)));
    let pad = ((ymax - ymin) * 0.08).max(1e-9);
    let rect = plot_area(ui, 260.0);
    let mut fr = Frame::new(rect, x0, x1, ymin - pad, ymax + pad);
    fr.x_ticks = false;
    fr.draw_axes(ui);
    let p = ui.painter_at(rect);
    // decades, and "0" where the zero doses sit
    for k in (x0.ceil() as i32)..=(x1.floor() as i32) {
        let s = fr.to_screen(k as f64, fr.y0);
        p.text(Pos2::new(s.x, fr.rect.bottom() + 3.0), Align2::CENTER_TOP, g(10f64.powi(k)), FontId::proportional(10.0), theme::muted());
    }
    if has_zero {
        let s = fr.to_screen(zero_at, fr.y0);
        p.text(Pos2::new(s.x, fr.rect.bottom() + 3.0), Align2::CENTER_TOP, "0", FontId::proportional(10.0), theme::muted());
    }
    // the EC50's 95% CI (log scale) as a band, then the EC50
    let (cl, ch) = r.fit.ec50_ci_log;
    if ch > 0.0 && r.fit.ec50 > 0.0 {
        let a = fr.to_screen(if cl > 0.0 { cl.log10() } else { x0 }.max(x0), fr.y1);
        let b = fr.to_screen(ch.log10().min(x1), fr.y0);
        if b.x > a.x {
            let c = theme::accent();
            p.rect_filled(Rect::from_min_max(a, b), 0.0, Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), 36));
        }
        fr.vline(ui, r.fit.ec50.log10(), theme::accent(), &format!("EC50 {}", g(r.fit.ec50)));
    }
    fr.line(ui, &curve_x, &curve_y, theme::accent(), 1.6);
    for (_, d, v) in &r.points {
        let s = fr.to_screen(lx(*d), *v);
        p.circle_filled(s, 3.5, theme::plot_ink());
    }
    p.text(Pos2::new(fr.rect.right(), fr.rect.bottom() + 14.0), Align2::RIGHT_TOP, "dose (log)", FontId::proportional(10.0), theme::muted());
}

/// Stain index against concentration (log axis) with the saturation curve and the recommended concentration.
fn titr_plot(ui: &mut egui::Ui, r: &TitrReport) {
    let conc: Vec<f64> = r.rows.iter().map(|x| x.conc).collect();
    let (lo, hi) = conc.iter().fold((f64::INFINITY, 0.0f64), |(a, b), &c| (a.min(c), b.max(c)));
    if !(lo > 0.0) {
        return;
    }
    let (x0, x1) = (lo.log10() - 0.3, hi.log10() + 0.3);
    let curve_x: Vec<f64> = (0..=120).map(|k| x0 + (x1 - x0) * k as f64 / 120.0).collect();
    let curve_y: Vec<f64> = match &r.fit {
        Ok((smax, k, _)) => curve_x.iter().map(|&x| {
            let c = 10f64.powf(x);
            smax * c / (k + c)
        }).collect(),
        Err(_) => vec![],
    };
    let ymax = r.rows.iter().map(|x| x.si).chain(curve_y.iter().copied()).filter(|v| v.is_finite()).fold(0.0f64, f64::max);
    let rect = plot_area(ui, 240.0);
    let mut fr = Frame::new(rect, x0, x1, 0.0, (ymax * 1.1).max(1.0));
    fr.x_ticks = false;
    fr.draw_axes(ui);
    let p = ui.painter_at(rect);
    for k in (x0.ceil() as i32)..=(x1.floor() as i32) {
        let s = fr.to_screen(k as f64, fr.y0);
        p.text(Pos2::new(s.x, fr.rect.bottom() + 3.0), Align2::CENTER_TOP, g(10f64.powi(k)), FontId::proportional(10.0), theme::muted());
    }
    if let Ok((smax, _, _)) = &r.fit {
        let y = 0.9 * smax;
        if y < fr.y1 {
            let (a, b) = (fr.to_screen(x0, y), fr.to_screen(x1, y));
            p.add(egui::Shape::dashed_line(&[a, b], Stroke::new(1.0f32, theme::plot_ink_soft()), 4.0, 4.0));
            p.text(Pos2::new(fr.rect.left() + 4.0, a.y - 2.0), Align2::LEFT_BOTTOM, "90% of SImax", FontId::proportional(10.0), theme::muted());
        }
    }
    if !curve_y.is_empty() {
        fr.line(ui, &curve_x, &curve_y, theme::accent(), 1.6);
    }
    let rec = &r.rows[r.rec];
    fr.vline(ui, rec.conc.log10(), theme::good(), &format!("Use {}", g(rec.conc)));
    for row in &r.rows {
        let s = fr.to_screen(row.conc.log10(), row.si);
        p.circle_filled(s, 3.5, theme::plot_ink());
    }
    p.text(Pos2::new(fr.rect.right(), fr.rect.bottom() + 14.0), Align2::RIGHT_TOP, "concentration (log)", FontId::proportional(10.0), theme::muted());
    p.text(Pos2::new(fr.rect.left() + 4.0, fr.rect.top() + 2.0), Align2::LEFT_TOP, "stain index", FontId::proportional(10.0), theme::muted());
}
