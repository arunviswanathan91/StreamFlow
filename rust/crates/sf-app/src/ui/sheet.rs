//! Sheets: one piece of work on what the user is pointing at (a population, an axis, an image, the clusters, a
//! plate). A sheet opens from that thing with its sample, population and markers filled in, runs one command, and
//! keeps the answer beside the settings it came from. The commands are the ones agents run (`run_tool`), so the
//! numbers are the same whoever asks. What a sheet asks and shows is in [`super::sheet_forms`].

use super::{theme, App};
use crate::assist::ToolOutput;
use eframe::egui::{self, RichText};
use sf_core::json::Json;
use sf_gating::NodeId;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Work {
    Formula,
    ImageFeatures,
    TrainImages,
    ClassifyImages,
    SimilarCells,
    NameCells,
    ClusterTree,
    Refine,
    MoveEdges,
    Candidates,
    Sorter,
    Rare,
    Together,
    MatchSamples,
    MarkerPaths,
    EveryPopulation,
    Trajectory,
    Beads,
    Wells,
    Certificate,
    CheckCertificate,
    Replay,
    VirtualFmo,
    AgainstControl,
    PooledCut,
    HowMany,
    FromFile,
    Spill,
    References,
    Edges,
    Scales,
    Channels,
    /// A command of a screen, with every setting it takes: its place in [`super::sheet_full::FULL`].
    Full(usize),
}

/// What a sheet is called, the one line under its title, the word on its button and the command it runs.
pub struct About {
    pub title: &'static str,
    pub why: &'static str,
    pub verb: &'static str,
    pub tool: &'static str,
}

impl Work {
    pub const ALL: [Work; 32] = [
        Work::Formula,
        Work::ImageFeatures,
        Work::TrainImages,
        Work::ClassifyImages,
        Work::SimilarCells,
        Work::NameCells,
        Work::ClusterTree,
        Work::Refine,
        Work::MoveEdges,
        Work::Candidates,
        Work::Sorter,
        Work::Rare,
        Work::Together,
        Work::MatchSamples,
        Work::MarkerPaths,
        Work::EveryPopulation,
        Work::Trajectory,
        Work::Beads,
        Work::Wells,
        Work::Certificate,
        Work::CheckCertificate,
        Work::Replay,
        Work::VirtualFmo,
        Work::AgainstControl,
        Work::PooledCut,
        Work::HowMany,
        Work::FromFile,
        Work::Spill,
        Work::References,
        Work::Edges,
        Work::Scales,
        Work::Channels,
    ];

    pub fn about(self) -> About {
        let (title, why, verb, tool) = match self {
            Work::Full(i) => {
                let f = &super::sheet_full::FULL[i];
                (f.title, f.why, f.verb, f.tool)
            }
            Work::Formula => ("Channel from a formula", "A new channel worked out per event from others, in every sample. Click a channel to put it in the formula.", "Make the channel", "create_formula_channel"),
            Work::ImageFeatures => ("Measure the images", "Area, intensity, shape and overlap of every cell image, as channels to plot and gate.", "Measure", "compute_image_features"),
            Work::TrainImages => ("Train an image classifier", "Learns from cells you have already gated: tick the populations to tell apart.", "Train", "train_image_classifier"),
            Work::ClassifyImages => ("Sort cells by their images", "Every cell with an image goes to the class it looks most like, as one population per class.", "Sort the cells", "classify_images"),
            Work::SimilarCells => ("Cells that look like this one", "The nearest cells by their image features.", "Find them", "find_similar_images"),
            Work::NameCells => ("Name cells from a marker table", "Write what each cell type carries, as you would say it: CD4+ CD25+ CD127-. Each marker is split where the data split.", "Name the cells", "annotate_cells"),
            Work::ClusterTree => ("Cluster phenotype tree", "Every cluster read as + and - per marker, then placed in the tree you write.", "Read the clusters", "phenotype_tree"),
            Work::Refine => ("Let the cells settle the gate", "The gate says where to look; whole groups of cells whose centre is inside are kept, on every ticked marker at once (DAFi).", "Settle", "dafi_refine_gate"),
            Work::MoveEdges => ("Move the edges with the data", "The gate's edges follow each sample's own density instead of being copied (flowLearn).", "Work out the edges", "transfer_thresholds"),
            Work::Candidates => ("Which of these gates is safer?", "Gates drawn for the same cells: how much each count moves when its edge moves, and how far they agree.", "Compare", "compare_gate_candidates"),
            Work::Sorter => ("Gates a sorter can use", "A short chain of rectangles that finds this population again, scored on cells it was not fitted on.", "Find the gates", "hyperfinder"),
            Work::Rare => ("Is a rare group hidden here?", "Looks for small, separate groups of cells in this population (X-Shift).", "Look", "detect_rare_populations"),
            Work::Together => ("Which markers go together?", "For each pair of markers, the cells with both, one or none, against what chance would give.", "Count the pairs", "inspect_marker_coexpression"),
            Work::MatchSamples => ("Match cell groups across samples", "Each sample is clustered alone, then the same group is found again in the others.", "Match", "meta_cluster_samples"),
            Work::MarkerPaths => ("Which marker combination separates the groups?", "Tries combinations of + and - markers inside a population and keeps those whose share differs between two groups of samples (Gating Tree).", "Search", "gating_tree"),
            Work::EveryPopulation => ("Test every population", "The same test on every gated population, with p-values corrected for the number of tests.", "Test them all", "screen_populations"),
            Work::Trajectory => ("Order cells along a change", "Places each cell between a start you choose and the far end (diffusion pseudotime).", "Order the cells", "run_pseudotime"),
            Work::Beads => ("Bead array", "Reads concentrations off each analyte's standard curve.", "Read the samples", "analyze_bead_array"),
            Work::Wells => ("Where did each sorted cell go?", "The well of every index-sorted cell, with its marker values.", "Show the plate", "index_sort"),
            Work::Certificate => ("Certificate of this analysis", "The fingerprint of every file, the gates and every count. Anyone with the files can check that the counts follow.", "Save the certificate…", "save_certificate"),
            Work::CheckCertificate => ("Check a certificate", "Applies the recorded gates to the files again and compares every count. The open analysis is not touched.", "Check", "verify_certificate"),
            Work::Replay => ("Run an earlier analysis again", "Repeats the recorded steps on the samples open now, and shows each answer beside the earlier one.", "Run the steps", "replay_analysis"),
            Work::VirtualFmo => ("Virtual FMO", "Where the negative cells should end in a fully stained tube, from the spreading of the other dyes.", "Work it out", "virtual_fmo"),
            Work::AgainstControl => ("How many are positive against a control?", "Subtracts the control tube's curve from the sample's; no gate is drawn.", "Compare", "compare_to_control"),
            Work::PooledCut => ("One cut from a group of control tubes", "Pools the control tubes and takes a high percentile as the cut.", "Work out the cut", "threshold_from_group"),
            Work::HowMany => ("How many events to record?", "Enough events for a rare population to be counted as precisely as you need.", "Work it out", "plan_acquisition"),
            Work::FromFile => ("Unmix with the file's own matrix", "Applies the spectra stored in the file again, as Unmix- channels beside the instrument's.", "Unmix", "reunmix_from_file"),
            Work::Spill => ("Spillover without single stains", "From pairs of tubes with the same cells, with and without one dye.", "Estimate", "estimate_spillover"),
            Work::References => ("Are the single stains good references?", "Cuts each control's positives from dim to bright and checks that the spillover stays the same.", "Check the controls", "check_compensation_references"),
            Work::Edges => ("Cells on the edge of the plot", "How many cells sit off scale or piled up on an axis, in every ticked sample.", "Count", "edge_events"),
            Work::Scales => ("Scales for new workspaces", "Rules that choose each channel's axis when files are opened. The first rule that fits is used.", "Show what would change", "scale_rules"),
            Work::Channels => ("What each channel is", "Scatter, detector, unmixed, imaging: how StreamFLOW reads this file's channels.", "Read again", "parameter_classes"),
        };
        About { title, why, verb, tool }
    }
}

impl Work {
    /// The window of a command that has a screen.
    pub(super) fn full(tool: &str) -> Option<Work> {
        super::sheet_full::FULL.iter().position(|f| f.tool == tool).map(Work::Full)
    }

    /// It has something to do before any sample is open.
    pub(super) fn works_empty(self) -> bool {
        matches!(self, Work::HowMany | Work::CheckCertificate | Work::Scales) || matches!(self.about().tool, "find_dyes" | "assign_panel" | "open_images" | "read_analysis_steps")
    }
}

/// An answer, with the input it came from (an answer to other settings says so).
pub struct Answer {
    pub input: Json,
    pub out: ToolOutput,
    pub tex: Option<egui::TextureHandle>,
}

/// One pair of tubes: the same cells with and without a dye.
pub type Pair = (usize, usize);

#[derive(Default)]
pub struct Sheet {
    pub sample: usize,
    pub pop: Vec<String>,
    /// A second population: the start of a trajectory, a control's.
    pub pop2: Vec<String>,
    pub pops: Vec<Vec<String>>,
    pub chan: String,
    pub marks: Vec<(String, bool)>,
    pub samples: Vec<bool>,
    pub groups: [String; 2],
    /// Free text and numbers by field.
    pub txt: BTreeMap<&'static str, String>,
    pub num: BTreeMap<&'static str, f64>,
    pub on: BTreeSet<&'static str>,
    /// (name, inside, markers) of a cell type or a tree node.
    pub rows: Vec<[String; 3]>,
    /// Per sample: the standard's concentration and the dilution.
    pub tubes: Vec<[String; 2]>,
    pub pairs: Vec<Pair>,
    pub rules: Vec<Json>,
    pub event: Option<(usize, usize)>,
    /// Changed under "More settings", by the command's own name for it; its rows where it has several.
    pub extra: BTreeMap<&'static str, Json>,
    pub extra_rows: BTreeMap<&'static str, Vec<(String, String, f64)>>,
    /// Rows of cells written by hand, by the same names.
    pub cells: BTreeMap<&'static str, Vec<[String; 4]>>,
    pub answer: Option<Answer>,
}

impl Sheet {
    pub fn n(&self, k: &str) -> f64 {
        self.num.get(k).copied().unwrap_or(0.0)
    }
    pub fn t(&self, k: &str) -> &str {
        self.txt.get(k).map_or("", |s| s.trim())
    }
}

/// An earlier analysis being run again on a worker thread: it asks the window for each step, as an agent does.
pub struct Replaying {
    from: mpsc::Receiver<Told>,
    stop: Arc<AtomicBool>,
    pub at: String,
}

enum Told {
    Step(usize, usize, String),
    Done(ToolOutput),
}

#[derive(Default)]
pub struct State {
    pub open: Option<Work>,
    pub kept: HashMap<Work, Sheet>,
    pub replaying: Option<Replaying>,
}

const ASK: &str = "sheet_asked_for";

/// Ask for a sheet from a place that has no `App` at hand (the channel list of an axis).
pub(super) fn ask(ui: &egui::Ui, w: Work) {
    ui.ctx().data_mut(|d| d.insert_temp(egui::Id::new(ASK), Some(w)));
}

pub(super) fn strs(v: &[String]) -> Json {
    Json::Arr(v.iter().map(|s| Json::Str(s.clone())).collect())
}

impl App {
    /// Open a sheet on a sample's population. Its last answer is still there when it was about the same cells.
    pub fn open_sheet(&mut self, w: Work, si: usize, path: Vec<String>) {
        if self.session.samples().is_empty() && !w.works_empty() {
            self.fail("Load samples first (File ▸ Load FCS files…).");
            return;
        }
        let same = self.sheets.kept.get(&w).is_some_and(|s| s.sample == si && s.pop == path && s.samples.len() == self.session.samples().len());
        if !same {
            let s = self.new_sheet(w, si, path);
            self.sheets.kept.insert(w, s);
        }
        self.sheets.open = Some(w);
    }

    pub fn open_sheet_node(&mut self, w: Work, si: usize, node: NodeId) {
        let path = self.session.tree(si).path(node).unwrap_or_default();
        self.open_sheet(w, si, path);
    }

    /// Open a sheet on the selected population, else the graph in front.
    pub fn open_sheet_here(&mut self, w: Work) {
        let w0 = self.active_graph().and_then(|id| self.session.window(id)).map(|g| (g.sample, g.node));
        let Some((si, n)) = self.session.selected.filter(|(s, n)| *s < self.session.samples().len() && self.session.tree(*s).is_alive(*n)).or(w0).or((!self.session.samples().is_empty()).then_some((0, sf_gating::GateTree::ROOT))) else {
            self.open_sheet(w, 0, vec![]);
            return;
        };
        self.open_sheet_node(w, si, n);
    }

    /// A menu row that opens a sheet, with its one-line explanation on pointing.
    pub(super) fn sheet_item(&mut self, ui: &mut egui::Ui, w: Work, on: bool, si: usize, node: NodeId) {
        let a = w.about();
        if ui.add_enabled(on, egui::Button::new(format!("{}…", a.title.trim_end_matches('?')))).on_hover_text(a.why).clicked() {
            ui.close_menu();
            self.open_sheet_node(w, si, node);
        }
    }

    /// The same as a button in a panel.
    pub(super) fn sheet_button(&mut self, ui: &mut egui::Ui, w: Work, si: usize, path: &[String]) {
        let a = w.about();
        if ui.button(format!("{}…", a.title.trim_end_matches('?'))).on_hover_text(a.why).clicked() {
            self.open_sheet(w, si, path.to_vec());
        }
    }

    /// Run a command for the user: the same command an agent runs, on any file the user chose, and written in the
    /// Analysis Log as theirs.
    pub fn run_as_user(&mut self, tool: &str, input: &Json) -> ToolOutput {
        self.end_looks();
        let before = self.status.clone();
        let run = std::panic::AssertUnwindSafe(|| match self.normalize_input(tool, input) {
            Ok(v) => self.dispatch_tool(tool, &v),
            Err(e) => ToolOutput::err(e),
        });
        let mut out = std::panic::catch_unwind(run).unwrap_or_else(|_| ToolOutput::err("This stopped with an internal error. Some of its changes may already have been made: look at the populations before trying again, or undo."));
        self.record_step(tool, input, &out);
        out.text = self.for_reader(&out.text, out.is_error);
        if self.status != before {
            self.status = own_words(&self.status);
        } else if let Some(l) = out.text.lines().find(|l| !l.trim().is_empty()).filter(|_| !out.is_error) {
            self.status = l.trim().trim_end_matches(':').chars().take(160).collect();
        }
        out
    }

    /// Run the open sheet's command. `more` is what a button under the answer adds ("make it a population").
    pub fn run_sheet(&mut self, w: Work, more: &[(&str, Json)]) {
        let Some(s) = self.sheets.kept.get(&w) else { return };
        let input = if more.is_empty() { self.sheet_input(w, s) } else { s.answer.as_ref().map(|a| a.input.clone()).ok_or_else(|| "Run it first.".to_string()) };
        let base = match input {
            Ok(i) => i,
            Err(e) => return self.fail(e),
        };
        let mut input = base.clone();
        for (k, v) in more {
            input = input.with(k, v.clone());
        }
        let a = w.about();
        self.run_busy(format!("{}…", a.title.trim_end_matches('?')), move |app| {
            let out = app.run_as_user(a.tool, &input);
            let started = !out.is_error && matches!(a.tool, "run_dim_reduction" | "run_clustering" | "compare_on_map") && (app.disc.is_busy() || app.disc.cmp.job_label().is_some());
            app.sheet_answer(w, base, out);
            if let Some(s) = app.sheets.kept.get_mut(&w).filter(|_| started) {
                s.on.insert("job");
            }
        });
    }

    /// The maps, clusterings and map tests a window started go on beside it; their answer comes when they are done.
    fn sheet_waits(&mut self) -> bool {
        self.poll_jobs();
        self.disc_poll_compare_jobs();
        self.disc.is_busy() || self.disc.cmp.job_label().is_some()
    }

    fn sheet_job_done(&mut self) {
        let Some((&w, tool)) = self.sheets.kept.iter().find(|(_, s)| s.on.contains("job")).map(|(w, _)| (w, w.about().tool)) else { return };
        if self.sheet_waits() {
            return;
        }
        let input = self.sheets.kept.get_mut(&w).and_then(|s| {
            s.on.remove("job");
            s.answer.as_ref().map(|a| a.input.clone())
        });
        let said = self.status.clone();
        let out = match tool {
            // asked once more, it reads what was worked out
            "compare_on_map" => {
                let mut i = input.clone().unwrap_or_else(Json::obj);
                if let Json::Obj(m) = &mut i {
                    m.remove("rerun");
                }
                self.run_as_user(tool, &i)
            }
            "run_clustering" if self.disc.clus.is_some() => {
                let mut o = self.run_as_user("describe_clusters", &Json::obj());
                o.text = format!("{said}\n\n{}", o.text);
                o
            }
            _ => ToolOutput::ok(said.clone()),
        };
        self.status = said;
        self.sheet_answer(w, input.unwrap_or(Json::Null), out);
    }

    pub(super) fn sheet_answer(&mut self, w: Work, input: Json, out: ToolOutput) {
        if out.is_error {
            self.fail(out.text.lines().next().unwrap_or_default().to_string());
        }
        if let Some(s) = self.sheets.kept.get_mut(&w) {
            s.answer = Some(Answer { input, out, tex: None });
            s.on.insert("new answer");
        }
    }

    /// Run the steps of a saved log or workspace again, one after another through the window.
    pub fn start_replay(&mut self, path: &str, keep_going: bool, include_reads: bool) {
        if self.sheets.replaying.is_some() {
            return;
        }
        let steps = match std::fs::read_to_string(path).map_err(|e| format!("Could not read {path}: {e}")).and_then(|t| crate::assist::replay::steps_from_text(&t)) {
            Ok(s) => s,
            Err(e) => {
                let e = self.for_reader(&e, true);
                return self.sheet_answer(Work::Replay, Json::Null, ToolOutput::err(e));
            }
        };
        let (tx, from) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let (hub, halt, path) = (self.ai.hub(), stop.clone(), path.to_string());
        std::thread::spawn(move || {
            let o = crate::assist::replay::Options { include_reads, keep_going, mode: Default::default() };
            let rep = crate::assist::replay::run(
                &path,
                &steps,
                &o,
                &mut |t, a| {
                    let r = hub.call(t, a.clone());
                    Ok(crate::assist::bridge::Reply { text: r.text, png_b64: None, is_error: r.is_error, data: r.data })
                },
                &mut |i, n, t| tx.send(Told::Step(i, n, t.to_string())).is_ok() && !halt.load(Ordering::Relaxed),
                &mut || {
                    std::thread::sleep(std::time::Duration::from_millis(250));
                    !halt.load(Ordering::Relaxed)
                },
            );
            let _ = tx.send(Told::Done(ToolOutput { text: steps_named(&rep.text(), &path), png: None, is_error: false, data: Some(rep.data()) }));
        });
        self.sheets.replaying = Some(Replaying { from, stop, at: "Starting".into() });
    }

    pub fn stop_replay(&mut self) {
        if let Some(r) = &self.sheets.replaying {
            r.stop.store(true, Ordering::Relaxed);
        }
    }

    /// What runs beside the window: an earlier analysis being repeated, an image classifier being trained.
    pub(super) fn sheet_jobs(&mut self, ctx: &egui::Context) {
        let mut done = None;
        if let Some(r) = self.sheets.replaying.as_mut() {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
            loop {
                match r.from.try_recv() {
                    Ok(Told::Step(i, n, t)) => r.at = format!("Step {i} of {n}: {}", t.replace('_', " ")),
                    Ok(Told::Done(o)) => done = Some(o),
                    Err(mpsc::TryRecvError::Disconnected) => {
                        done = done.or_else(|| Some(ToolOutput::err("Running the steps again stopped with an internal error.")));
                        break;
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                }
                if done.is_some() {
                    break;
                }
            }
        }
        if let Some(mut o) = done {
            self.sheets.replaying = None;
            o.text = self.for_reader(&o.text, false);
            self.status = "The earlier analysis was run again.".into();
            self.sheet_answer(Work::Replay, Json::Null, o);
        }
        // an agent that started the training collects it itself; here only a training started from a sheet
        if self.sheets.kept.get(&Work::TrainImages).is_some_and(|s| s.on.contains("training")) {
            ctx.request_repaint_after(std::time::Duration::from_millis(300));
            if let Some(t) = self.deep_poll() {
                let text = self.for_reader(&t, false);
                if let Some(s) = self.sheets.kept.get_mut(&Work::TrainImages) {
                    s.on.remove("training");
                    if let Some(a) = s.answer.as_mut() {
                        a.out = ToolOutput::ok(text);
                    }
                }
            } else if self.session.images.deep_job.is_none() {
                if let Some(s) = self.sheets.kept.get_mut(&Work::TrainImages) {
                    s.on.remove("training");
                }
            }
        }
    }

    /// The open sheet: beside the work, not over all of it, so the graphs stay in reach.
    pub(crate) fn sheet_window(&mut self, ctx: &egui::Context) {
        self.sheet_jobs(ctx);
        self.sheet_job_done();
        if let Some(w) = ctx.data_mut(|d| d.remove_temp::<Option<Work>>(egui::Id::new(ASK))).flatten() {
            self.open_sheet_here(w);
        }
        let Some(w) = self.sheets.open else { return };
        let Some(mut s) = self.sheets.kept.remove(&w) else {
            self.sheets.open = None;
            return;
        };
        // the samples changed under it: start again from what is open now
        let n = self.session.samples().len();
        if matches!(w, Work::Full(_)) && s.samples.len() < n {
            // samples were added after the others, whose numbers stay: keep what is chosen and answered
            s.samples.resize(n, true);
            s.tubes.resize(n, Default::default());
        } else if s.samples.len() != n {
            s = self.new_sheet(w, 0, vec![]);
        }
        self.tells.pop = s.pop.clone();
        let a = w.about();
        let (mut open, mut run, mut more) = (true, false, Vec::new());
        let screen = ctx.screen_rect();
        let own = self.own_on();
        let shape = super::windows::shaped(|win| win
            .id(egui::Id::new(("sheet", w)))
            .collapsible(true)
            .resizable([true, false])
            .default_width(520.0)
            .default_height(screen.height() - 130.0)
            .default_pos(egui::pos2((screen.right() - 900.0).max(60.0), 96.0))
            .max_height(screen.height() - 130.0));
        super::windows::dialog(ctx, own, a.title, a.title, [600.0, 720.0], &mut open, shape, |ui| {
                ui.set_max_width(ui.available_width().min(860.0));
                theme::caption(ui, a.why);
                ui.add_space(6.0);
                let room = if own { ui.available_height() } else { screen.height() - 190.0 }.max(240.0);
                egui::ScrollArea::vertical().id_salt(("sheet_body", w)).max_height(room).auto_shrink([false, true]).show(ui, |ui| {
                    self.sheet_form(ui, w, &mut s);
                    self.sheet_more(ui, w, &mut s);
                    ui.add_space(8.0);
                    let input = self.sheet_input(w, &s);
                    let busy = self.is_busy() || self.sheets.replaying.is_some() || s.on.contains("training") || s.on.contains("job");
                    ui.horizontal_wrapped(|ui| {
                        let b = egui::Button::new(RichText::new(a.verb).strong()).fill(theme::accent_dim()).min_size(egui::vec2(120.0, 28.0));
                        let r = ui.add_enabled(!busy && input.is_ok(), b);
                        if let Err(why) = &input {
                            ui.label(RichText::new(why).size(12.0).color(theme::muted()));
                        }
                        run = r.clicked();
                        self.sheet_beside_run(ui, w, &mut s);
                    });
                    if s.answer.is_some() {
                        ui.add_space(8.0);
                        if s.on.remove("new answer") {
                            // a long form pushes its answer out of sight
                            let top = egui::Rect::from_min_size(ui.cursor().min, egui::vec2(1.0, 160.0));
                            ui.scroll_to_rect(top, None);
                        }
                        theme::rule(ui);
                        let old = input.as_ref().is_ok_and(|i| s.answer.as_ref().is_some_and(|a| a.input != Json::Null && a.input != *i));
                        if old {
                            theme::caption(ui, "The settings have changed since this answer.");
                        }
                        self.sheet_shows(ui, w, &mut s, !busy, &mut more);
                    }
                });
            });
        if s.on.contains("job") {
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }
        self.sheets.kept.insert(w, s);
        if !open {
            self.sheets.open = None;
            self.tells.forget();
        }
        if run {
            self.press_sheet(w);
        } else if !more.is_empty() {
            self.run_sheet(w, &more);
        }
    }

    /// A command's answer as the reader of a window needs it: samples by name, places in the app instead of command
    /// names, and without the advice about which command to call next.
    pub fn for_reader(&self, text: &str, error: bool) -> String {
        let tools = crate::assist::tools::names();
        let mut out = String::new();
        for line in text.lines() {
            let l = plain(&tidy(&self.name_samples(line)), &tools, error);
            if l.trim().is_empty() && !line.trim().is_empty() {
                continue;
            }
            out.push_str(l.trim_end());
            out.push('\n');
        }
        let out = out.trim_end().to_string();
        if out.is_empty() { "Done.".into() } else { out }
    }

    /// "sample 3" as that sample's name.
    fn name_samples(&self, line: &str) -> String {
        let short = |i: usize| self.session.samples()[i].name.trim_end_matches(".fcs").to_string();
        let lead = line.len() - line.trim_start().len();
        let digits = line[lead..].chars().take_while(char::is_ascii_digit).count();
        if let Some(i) = line[lead..lead + digits].parse::<usize>().ok().filter(|&i| i < self.session.samples().len()) {
            // a list line that starts with the sample's number and its name
            let after = line[lead + digits..].trim_start();
            if after.starts_with(self.session.samples()[i].name.as_str()) {
                return format!("{}{after}", &line[..lead]);
            }
        }
        if let Some((head, list)) = line.split_once("of each sample's analysed events: ") {
            let named = list.split(", ").map(|p| match p.split_once(": ").and_then(|(n, v)| Some((n.parse::<usize>().ok()?, v))) {
                Some((i, v)) if i < self.session.samples().len() => format!("{} {v}", short(i)),
                _ => p.to_string(),
            });
            return format!("{head}of each sample's analysed events: {}", named.collect::<Vec<_>>().join(", "));
        }
        let mut out = String::new();
        let mut rest = line;
        while let Some(p) = rest.find("ample ") {
            let (head, tail) = rest.split_at(p + 6);
            let digits: String = tail.chars().take_while(char::is_ascii_digit).collect();
            let after = &tail[digits.len()..];
            let whole = !after.starts_with(|c: char| c == ',' && after[1..].starts_with(|d: char| d.is_ascii_digit()) || c == '.' && after[1..].starts_with(|d: char| d.is_ascii_digit()) || c == '%');
            let word = head.ends_with("sample ") || head.ends_with("Sample ");
            match digits.parse::<usize>().ok().filter(|&i| word && whole && i < self.session.samples().len()) {
                Some(i) => {
                    let full = &self.session.sample(i).name;
                    let short = full.trim_end_matches(".fcs");
                    let bare = after.trim_start_matches([' ', '(']);
                    out.push_str(&head[..head.len() - 7]);
                    if bare.starts_with(full.as_str()) || bare.starts_with(short) {
                        // "Sample 0 x.fcs", "Sample 0 (x.fcs)": the name is already there
                        rest = after.trim_start();
                        if let Some(t) = rest.strip_prefix('(') {
                            let cut = if t.starts_with(full.as_str()) { full.len() } else { short.len() };
                            out.push_str(short);
                            // "(x.fcs, control, 500 events)" keeps what else it says
                            rest = match t[cut..].strip_prefix(')') {
                                Some(t) => t,
                                None => {
                                    out.push_str(" (");
                                    t[cut..].trim_start_matches([',', ' '])
                                }
                            };
                        }
                    } else {
                        out.push_str(short);
                        rest = after;
                    }
                }
                None => {
                    out.push_str(head);
                    out.push_str(&digits);
                    rest = after;
                }
            }
        }
        out.push_str(rest);
        out
    }
}

/// The status line without "AI agent …": the user did it.
fn own_words(s: &str) -> String {
    let t = s.trim_start_matches("An AI agent ").trim_start_matches("AI agent ");
    let mut c = t.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

/// The report of a repeated analysis with each step in words ("3. create gate") and the file by its name.
fn steps_named(text: &str, path: &str) -> String {
    let file = std::path::Path::new(path).file_name().map_or(path.to_string(), |f| f.to_string_lossy().into_owned());
    let step = |l: &str| {
        let (n, rest) = l.trim_start().split_once(". ")?;
        n.parse::<usize>().ok()?;
        let tool = rest.split([' ', '{']).next()?;
        Some(format!("{n}. {}", tool.replace('_', " ")))
    };
    text.replace(path, &file).lines().map(|l| step(l).unwrap_or_else(|| l.replace("  now:  ", "  now: "))).collect::<Vec<_>>().join("\n")
}

/// "3 sample(s)" as "3 samples", "->" as an arrow, a scale without its inner numbers.
fn tidy(line: &str) -> String {
    let mut l = line.replace(" -> ", " → ");
    while let Some(p) = l.find("(s)") {
        let words: Vec<&str> = l[..p].split_whitespace().rev().take(4).collect();
        let one = words.iter().find_map(|w| w.trim_start_matches('(').replace(',', "").parse::<f64>().ok()) == Some(1.0);
        l.replace_range(p..p + 3, if one { "" } else { "s" });
    }
    while let Some(p) = l.find("logicle:").or_else(|| l.find("arcsinh:")) {
        let end = l[p + 8..].find(|c: char| !(c.is_ascii_digit() || c == '.' || c == ',')).map_or(l.len(), |e| p + 8 + e);
        let tail = l[p + 8..end].to_string();
        let named = if l[p..].starts_with("logicle") { "logicle".to_string() } else { format!("arcsinh, cofactor {tail}") };
        l.replace_range(p..end, &named);
    }
    l
}

/// Where in the app a command's work is done.
fn place(tool: &str) -> String {
    match tool {
        "compute_compensation" | "find_single_stain_controls" => "Compensation (Compute from controls)".into(),
        "apply_compensation" | "set_spillover" | "get_compensation" | "check_compensation" => "Compensation".into(),
        "run_clustering" => "Clustering".into(),
        "run_dim_reduction" => "Dim. Reduction".into(),
        "spectral_unmix" => "Spectral Unmixing".into(),
        "link_images" => "File ▸ Link images".into(),
        "create_sample_group" => "Samples ▸ Groups".into(),
        "set_panel" | "set_marker" => "Samples ▸ Channel markers".into(),
        "set_fmo_threshold" => "Gate ▸ Set FMO reference".into(),
        "create_gate" => "a gate".into(),
        "save_workspace" => "File ▸ Save workspace".into(),
        "train_image_classifier" => "Train an image classifier".into(),
        "compute_image_features" => "Measure the images".into(),
        "wait_for_job" => "wait until it has finished".into(),
        t => t.replace('_', " "),
    }
}

/// One line without command names. Advice about commands goes; an error keeps its advice, in the app's words.
fn plain(line: &str, tools: &[String], error: bool) -> String {
    let names = |s: &str| tools.iter().any(|t| t.contains('_') && s.contains(t.as_str())) || s.split(' ').zip(s.split(' ').skip(1)).any(|(a, b)| a.contains('_') && b == "true") || ["true to", "channel_map", "pass apply", "apply true", "apply: true", "agent"].iter().any(|k| s.contains(k));
    let mut l = line.to_string();
    // brackets that hold a command
    while let Some((a, b)) = brackets(&l, &names) {
        let a = if l[..a].ends_with(' ') { a - 1 } else { a };
        l.replace_range(a..b, "");
    }
    if !names(&l) {
        return l;
    }
    if !error {
        let lead: String = l.chars().take_while(|c| c.is_whitespace()).collect();
        let kept: Vec<&str> = sentences(l.trim_start()).into_iter().filter(|s| !names(s)).collect();
        if !kept.is_empty() || line.trim().len() > 12 {
            let mut t = kept.join(" ");
            if t.ends_with(';') || t.ends_with(',') {
                t.pop();
                t.push('.');
            }
            return if t.is_empty() { t } else { lead + &t };
        }
    }
    let mut by_len: Vec<&String> = tools.iter().filter(|t| t.contains('_')).collect();
    by_len.sort_by_key(|t| std::cmp::Reverse(t.len()));
    for t in by_len {
        if l.contains(t.as_str()) {
            l = l.replace(t.as_str(), &place(t));
        }
    }
    l
}

/// The first innermost bracket whose words match.
fn brackets(s: &str, hit: &dyn Fn(&str) -> bool) -> Option<(usize, usize)> {
    let mut open = Vec::new();
    for (i, c) in s.char_indices() {
        match c {
            '(' => open.push(i),
            ')' => {
                if let Some(a) = open.pop() {
                    if hit(&s[a..i]) {
                        return Some((a, i + 1));
                    }
                }
            }
            _ => {}
        }
    }
    None
}

/// A line cut after ". ", "; " and ": " where a sentence or a clause ends.
fn sentences(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut from = 0;
    let b = s.as_bytes();
    for i in 0..b.len().saturating_sub(1) {
        let ends = b[i] == b';' || b[i] == b'.' && i > 0 && !b[i - 1].is_ascii_digit() && !s[..i].ends_with("al") && !s[..i].ends_with("e.g") && !s[..i].ends_with("vs");
        if b[i + 1] == b' ' && ends {
            out.push(s[from..=i].trim());
            from = i + 2;
        }
    }
    out.push(s[from.min(s.len())..].trim());
    out.retain(|x| !x.is_empty());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_reads_without_command_names() {
        let tools = crate::assist::tools::names();
        let p = |s: &str| plain(s, &tools, false);
        assert_eq!(p("Made Fx-a = [A] / [B] on 2 of 2 sample(s). Use it like any channel (create_gate, population_stats); it is saved."), "Made Fx-a = [A] / [B] on 2 of 2 sample(s). Use it like any channel; it is saved.");
        assert_eq!(p("Nothing was changed: pass apply true to add these gates."), "");
        assert_eq!(p("  3.5 % of CD4+ (Overton et al. 1988)"), "  3.5 % of CD4+ (Overton et al. 1988)");
        assert!(plain("no clusters yet: run_clustering first", &tools, true).contains("Clustering first"));
        assert_eq!(own_words("AI agent added HyperFinder gates HyFi-x."), "Added HyperFinder gates HyFi-x.");
    }

    #[test]
    fn every_sheet_runs_a_command_that_exists() {
        let tools = crate::assist::tools::names();
        for w in Work::ALL {
            let a = w.about();
            assert!(tools.iter().any(|t| t == a.tool), "{}", a.tool);
            assert!(!a.why.contains('_') && a.why.len() < 170, "{}", a.why);
        }
    }
}
