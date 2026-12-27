//! What the agent did, on every screen: the Activity and Jobs tabs of the bottom dock, the agent badge in the menu
//! bar and the agent line in the status bar.
//!
//! Activity lists every command an agent ran over the link, with its inputs, its answer and the undo steps it made.
//! Undoing a step takes back every later step built on the same samples first (the dialog lists them), because a
//! sample's undo history is one stack; Restore redoes exactly those steps while nothing has changed since. Jobs lists
//! the long computations with their time, who started them, and the backend asked for beside the one that ran.
//!
//! Shared pieces for the panels to come: [`App::prov_tag`] (which step made a block) and [`block_state`] (loading,
//! empty, no result, error with Retry).

use super::docks::Side;
use super::{theme, App, Module};
use crate::assist::modes::{Kind, Mode};
use eframe::egui::{self, Align, Layout, RichText, Vec2};
use std::collections::HashMap;

/// The tabs of the bottom dock. `Own` is the screen's own bottom panel (Statistics table, Check this matrix).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Own,
    Activity,
    Jobs,
}

/// One finished long computation.
#[derive(Debug, Clone, PartialEq)]
pub struct JobRow {
    pub time: String,
    pub label: String,
    /// The agent step that started it; `None` when the user did.
    pub by: Option<usize>,
    pub secs: f32,
    pub result: String,
    pub ok: bool,
    /// The backend asked for and the one that ran, when the computation reports them.
    pub requested: Option<String>,
    pub actual: Option<String>,
}

impl JobRow {
    /// A different backend ran than the one asked for.
    pub fn fell_back(&self) -> bool {
        matches!((&self.requested, &self.actual), (Some(r), Some(a)) if r != a)
    }
}

/// What undoing a step takes back: the step, every later step on the same samples, and the changes made by hand
/// in between (they share the samples' undo history).
#[derive(Debug, Clone, PartialEq)]
pub struct UndoPlan {
    /// Step numbers, oldest first; the step asked for is the first.
    pub steps: Vec<usize>,
    /// `(sample, undo steps)` to take back.
    pub pops: Vec<(usize, usize)>,
    /// Undo steps among `pops` that no agent step made.
    pub by_hand: usize,
}

/// An undo done from the Activity tab, kept so Restore can redo it.
#[derive(Debug, Clone)]
struct Undone {
    plan: UndoPlan,
    /// Each sample's redo history length right after the undo: Restore is possible while it is unchanged.
    redo_after: Vec<(usize, usize)>,
}

#[derive(Default)]
pub struct State {
    tab: HashMap<Module, Tab>,
    /// The step shown in the detail pane.
    pub selected: Option<usize>,
    /// Show only steps of this kind.
    pub filter: Option<Kind>,
    pub jobs: Vec<JobRow>,
    undone: Vec<Undone>,
    /// The step whose Undo dialog is open.
    pub confirm: Option<usize>,
    /// Steps numbered so far.
    steps: usize,
    /// The session mode the agent's MCP server enforces, once it has said.
    pub mode: Option<Mode>,
}

impl State {
    /// The number the next step will get.
    pub fn next_step(&self) -> usize {
        self.steps + 1
    }

    pub(crate) fn take_step(&mut self) -> usize {
        self.steps += 1;
        self.steps
    }
}

/// "HH:MM:SS", the clock the analysis log uses.
pub fn clock() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()) % 86_400;
    format!("{:02}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
}

pub fn kind_label(k: Kind) -> &'static str {
    match k {
        Kind::Read => "read",
        Kind::Compute => "compute",
        Kind::Edit => "edit",
        Kind::Destructive => "remove",
        Kind::Files => "file",
    }
}

const KINDS: [Kind; 5] = [Kind::Read, Kind::Compute, Kind::Edit, Kind::Destructive, Kind::Files];

fn mode_tip(m: Mode) -> &'static str {
    match m {
        Mode::Exploratory => "Exploratory: the agent may use every command.",
        Mode::Targeted => "Targeted: the agent may gate, compute and save, but never remove work or start over.",
        Mode::Reproducible => "Reproducible: the agent may open data, apply saved templates, read results and export them. No new gates or edits.",
        Mode::Audit => "Audit: the agent may look, recompute, test and write reports, but change nothing.",
        Mode::Propose => "Propose: every change the agent asks for waits for you to accept or reject it.",
    }
}

/// The states every result block can be in besides showing its result.
// The new result blocks of steps 2-8 (QC, Differential, Batches, Assays) draw these; tests cover them now.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Block<'a> {
    /// Running: grey bars where the result will be, and what is running.
    Loading(&'a str),
    /// Nothing to compute on yet: what to do first.
    Empty(&'a str),
    /// Computed, and the answer is nothing (no events, no differences).
    Zero(&'a str),
    /// Failed, with the real message.
    Error(&'a str),
}

/// Draw a block's state; `true` when Retry was clicked (errors only).
pub fn block_state(ui: &mut egui::Ui, state: Block) -> bool {
    match state {
        Block::Loading(what) => {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(12.0));
                ui.label(RichText::new(what).size(11.5).color(theme::muted()));
            });
            let w = ui.available_width().min(360.0);
            for f in [1.0, 0.8, 0.9] {
                let (r, _) = ui.allocate_exact_size(Vec2::new(w * f, 9.0), egui::Sense::hover());
                ui.painter().rect_filled(r, 3.0, theme::raised());
                ui.add_space(4.0);
            }
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
            false
        }
        Block::Empty(t) | Block::Zero(t) => {
            ui.label(RichText::new(t).size(11.5).color(theme::muted()));
            false
        }
        Block::Error(e) => {
            let mut retry = false;
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(e).size(11.5).color(theme::warn()));
                retry = ui.small_button("Retry").clicked();
            });
            retry
        }
    }
}

impl App {
    // ---- the bottom dock's tabs ------------------------------------------------------------------

    /// The screen's own bottom panel title, if it has one (Activity and Jobs are on every screen).
    pub(crate) fn own_bottom(&self) -> Option<&'static str> {
        super::docks::sides(self.module)[2].1
    }

    pub fn bottom_tab(&self) -> Tab {
        let t = self.agent.tab.get(&self.module).copied();
        match (self.own_bottom(), t) {
            (Some(_), None) => Tab::Own,
            (None, None | Some(Tab::Own)) => Tab::Activity,
            (_, Some(t)) => t,
        }
    }

    pub fn set_bottom_tab(&mut self, t: Tab) {
        self.agent.tab.insert(self.module, t);
    }

    /// Show the Activity tab (View ▸ Agent activity, the badge, a provenance tag), with `step` in the detail pane.
    pub fn open_activity(&mut self, step: Option<usize>) {
        self.set_bottom_tab(Tab::Activity);
        self.set_dock(Side::Bottom, true);
        if step.is_some() {
            self.agent.selected = step;
            self.agent.filter = None;
        }
    }

    /// Draw the bottom dock's tab row (left of the fold button) and the chosen tab; `own` draws the screen's own
    /// bottom panel.
    pub(crate) fn bottom_tabs(&mut self, ui: &mut egui::Ui, own: Option<&mut dyn FnMut(&mut App, &mut egui::Ui)>) -> bool {
        let mut fold = false;
        let own_title = self.own_bottom();
        // The panel can be laid out wider than the part of it that shows (a narrow centre between both side panels):
        // lay the tabs, the fold button and the Activity rows out in the visible width, so nothing sits under an edge
        let visible = ui.clip_rect().right() - ui.max_rect().left();
        if visible > 0.0 && visible < ui.max_rect().width() {
            ui.set_max_width(visible);
        }
        egui::Frame::none().inner_margin(egui::Margin { left: 6.0, right: 4.0, top: 3.0, bottom: 3.0 }).show(ui, |ui| {
            ui.horizontal(|ui| {
                let cur = self.bottom_tab();
                let n = self.ai.activity.len();
                let mut tabs: Vec<(Tab, String)> = Vec::new();
                if let Some(t) = own_title {
                    tabs.push((Tab::Own, t.to_string()));
                }
                tabs.push((Tab::Activity, if n > 0 { format!("Activity ({n})") } else { "Activity".into() }));
                tabs.push((Tab::Jobs, if self.agent.jobs.is_empty() { "Jobs".into() } else { format!("Jobs ({})", self.agent.jobs.len()) }));
                for (t, label) in tabs {
                    let on = cur == t;
                    let r = ui.add(egui::SelectableLabel::new(on, RichText::new(label).size(12.5).strong()));
                    if r.clicked() && !on {
                        self.set_bottom_tab(t);
                    }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    fold = super::icons::button(ui, super::icons::Icon::ChevronDown, 22.0, false, &format!("Fold this panel ({})", Side::Bottom.key())).clicked();
                });
            });
        });
        theme::rule(ui);
        let id = egui::Id::new(("dock", self.module, Side::Bottom, "tab", self.bottom_tab() as u8));
        match (self.bottom_tab(), own) {
            (Tab::Own, Some(f)) => {
                super::theme::keep_scroll(ui, egui::ScrollArea::both().id_salt(id).auto_shrink([false, false]), |ui| f(self, ui));
            }
            (Tab::Jobs, _) => self.jobs_tab(ui),
            _ => self.activity_tab(ui),
        }
        self.undo_dialog(ui.ctx());
        fold
    }

    /// Modules with no bottom panel of their own get one for Activity and Jobs, drawn after the screen's last side
    /// dock so it sits under the results, between the side panels.
    pub(crate) fn agent_bottom_dock(&mut self, ui: &mut egui::Ui) {
        if self.own_bottom().is_none() {
            self.dock(ui, Side::Bottom, 200.0, |_, _| {});
        }
    }

    // ---- Activity --------------------------------------------------------------------------------

    fn activity_tab(&mut self, ui: &mut egui::Ui) {
        // wraps: under a narrow centre (960 px window, both side panels open) the filter and the switch take two lines
        ui.horizontal_wrapped(|ui| {
            ui.add_space(6.0);
            let label = self.agent.filter.map_or("Every kind", kind_label);
            theme::combo("activity_filter").selected_text(label).width(110.0).show_ui(ui, |ui| {
                if ui.selectable_label(self.agent.filter.is_none(), "Every kind").clicked() {
                    self.agent.filter = None;
                }
                for k in KINDS {
                    if ui.selectable_label(self.agent.filter == Some(k), kind_label(k)).clicked() {
                        self.agent.filter = Some(k);
                    }
                }
            });
            if let Some(m) = self.agent.mode {
                ui.label(RichText::new(format!("Session mode: {}", m.label())).size(11.5).color(theme::muted()))
                    .on_hover_text(format!("{} Set when the agent's MCP session starts; it cannot be changed here.", mode_tip(m)));
            }
            ui.add_space(8.0);
            // a combo box is a group, and a wrapping row never breaks inside or before a group: the label and its
            // 120 px combo go to the next line themselves when they would run past the edge
            // (in a wrapping row available_width() is the whole row; the space left on this line is before_wrap)
            if ui.available_size_before_wrap().x < 210.0 {
                ui.end_row();
                ui.add_space(6.0);
            }
            self.ask_first_switch(ui);
            let waiting = self.pending_proposals();
            if waiting > 0 {
                theme::pill(ui, theme::Pill::Warn, &format!("{waiting} waiting for you"));
            }
            // the hint goes when the row is too narrow for it (the switch and the pill come first)
            if ui.available_size_before_wrap().x > 160.0 {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add_space(6.0);
                    ui.label(RichText::new("Ctrl+Z undoes the last change").size(11.0).color(theme::muted()));
                });
            }
        });
        if self.pending_proposals() > 0 {
            egui::Frame::group(ui.style()).fill(theme::warn_bg()).show(ui, |ui| {
                ui.label(RichText::new("Waiting for you").strong());
                self.proposal_cards(ui, false);
            });
        }
        if self.ai.activity.is_empty() {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.add_space(8.0);
                let text = if self.ai.enabled {
                    "No agent has run a command in this session yet."
                } else {
                    "No agent has run a command in this session. Let AI apps use this window: View ▸ Connect an AI agent (F2)."
                };
                block_state(ui, Block::Empty(text));
            });
            return;
        }
        let h = ui.available_height();
        let w = ui.available_width();
        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(Vec2::new((w * 0.46).max(240.0), h), Layout::top_down(Align::Min), |ui| {
                egui::ScrollArea::vertical().id_salt("activity_list").auto_shrink([false, false]).stick_to_bottom(true).show(ui, |ui| self.activity_list(ui));
            });
            ui.separator();
            ui.allocate_ui_with_layout(Vec2::new(ui.available_width(), h), Layout::top_down(Align::Min), |ui| {
                super::theme::keep_scroll(ui, egui::ScrollArea::vertical().id_salt("activity_detail").auto_shrink([false, false]), |ui| self.activity_detail(ui));
            });
        });
    }

    fn activity_list(&mut self, ui: &mut egui::Ui) {
        let mut pick = None;
        for a in self.ai.activity.iter().filter(|a| self.agent.filter.map_or(true, |k| a.kind == k)) {
            let sel = self.agent.selected == Some(a.n);
            let first = a.result.lines().next().unwrap_or("");
            let mut text = RichText::new(format!("{:>3}  {}  {}  · {}", a.n, a.time, a.command, kind_label(a.kind))).size(11.5).monospace();
            if a.is_error {
                text = text.color(theme::warn());
            } else if a.undone {
                text = text.color(theme::muted()).strikethrough();
            }
            let r = ui.add(egui::SelectableLabel::new(sel, text)).on_hover_text(first);
            if r.clicked() {
                pick = Some(a.n);
            }
        }
        if pick.is_some() {
            self.agent.selected = pick;
        }
    }

    fn activity_detail(&mut self, ui: &mut egui::Ui) {
        let Some(a) = self.agent.selected.and_then(|n| self.ai.activity.iter().find(|a| a.n == n)).cloned() else {
            ui.label(RichText::new("Pick a step to see its inputs, its answer and what it changed.").size(11.5).color(theme::muted()));
            return;
        };
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(format!("Step {} · {}", a.n, a.command)).strong().size(12.5));
            theme::pill(ui, if a.is_error { theme::Pill::Warn } else { theme::Pill::Neutral }, if a.is_error { "error" } else { kind_label(a.kind) });
            if a.undone {
                theme::pill(ui, theme::Pill::Warn, "undone");
            }
        });
        ui.horizontal(|ui| {
            if a.undone {
                let why = self.restore_blocked(a.n);
                if ui.add_enabled(why.is_none(), egui::Button::new("Restore")).on_disabled_hover_text(why.unwrap_or_default()).on_hover_text("Redo this step and the steps undone with it").clicked() {
                    self.restore_step(a.n);
                }
            } else {
                let can = !a.touched.is_empty();
                let tip = if can { "Take this step back, with every later step on the same samples" } else { "This step changed no gates, markers or compensation" };
                if ui.add_enabled(can, egui::Button::new("Undo this step…")).on_hover_text(tip).on_disabled_hover_text(tip).clicked() {
                    self.agent.confirm = Some(a.n);
                }
            }
            if ui.button("Copy").on_hover_text("Copy the inputs and the answer").clicked() {
                ui.ctx().copy_text(format!("{} {}\n{}", a.command, a.input, a.result));
            }
        });
        ui.add_space(4.0);
        theme::section(ui, "Inputs");
        ui.add(egui::Label::new(RichText::new(&a.input).monospace().size(11.0)).wrap());
        theme::section(ui, "Answer");
        ui.add(egui::Label::new(RichText::new(&a.result).size(11.0)).wrap());
        theme::section(ui, "Changed");
        if a.touched.is_empty() {
            theme::caption(ui, "Nothing that can be undone.");
        }
        for (s, k) in &a.touched {
            let name = self.session.samples().get(*s).map(|x| x.name.clone()).unwrap_or_else(|| format!("sample {s}"));
            theme::caption(ui, format!("{name}: {k} undo step{}", if *k == 1 { "" } else { "s" }));
        }
    }

    /// What undoing step `n` takes back; `None` when it changed nothing or is already undone.
    pub fn undo_plan(&self, n: usize) -> Option<UndoPlan> {
        let acts = &self.ai.activity;
        let first = acts.iter().position(|a| a.n == n && !a.undone && !a.touched.is_empty())?;
        let mut samples: std::collections::BTreeSet<usize> = acts[first].touched.iter().map(|t| t.0).collect();
        let mut steps = vec![n];
        // a later step on any of these samples comes off the same undo stacks first; its other samples join in
        for a in &acts[first + 1..] {
            if !a.undone && a.touched.iter().any(|t| samples.contains(&t.0)) {
                steps.push(a.n);
                samples.extend(a.touched.iter().map(|t| t.0));
            }
        }
        let mut pops = Vec::new();
        let mut by_hand = 0;
        for s in samples {
            // back to before the oldest planned step that touched this sample
            let since = acts.iter().filter(|a| steps.contains(&a.n) && a.touched.iter().any(|t| t.0 == s)).map(|a| a.seq_before).min().unwrap_or(u64::MAX);
            let k = self.session.undo_steps_after(s, since);
            if k > 0 {
                let agents: usize = acts.iter().filter(|a| steps.contains(&a.n)).flat_map(|a| a.touched.iter()).filter(|t| t.0 == s).map(|t| t.1).sum();
                by_hand += k.saturating_sub(agents);
                pops.push((s, k));
            }
        }
        (!pops.is_empty()).then_some(UndoPlan { steps, pops, by_hand })
    }

    /// Undo step `n` and everything [`App::undo_plan`] lists with it. `false` when there was nothing to undo.
    pub fn undo_step(&mut self, n: usize) -> bool {
        let Some(plan) = self.undo_plan(n) else {
            return false;
        };
        for &(s, k) in &plan.pops {
            for _ in 0..k {
                self.session.undo(s);
            }
        }
        for a in self.ai.activity.iter_mut().filter(|a| plan.steps.contains(&a.n)) {
            a.undone = true;
        }
        let redo_after = plan.pops.iter().map(|&(s, _)| (s, self.session.redo_len(s))).collect();
        let others = plan.steps.len() - 1;
        self.status = format!(
            "Undid step {n}{}{}.",
            if others > 0 { format!(" and {others} later step{} on the same samples", if others == 1 { "" } else { "s" }) } else { String::new() },
            if plan.by_hand > 0 { format!(" (and {} change{} made by hand)", plan.by_hand, if plan.by_hand == 1 { "" } else { "s" }) } else { String::new() }
        );
        self.agent.undone.push(Undone { plan, redo_after });
        true
    }

    /// Why step `n` cannot be restored now, or `None` when it can.
    pub fn restore_blocked(&self, n: usize) -> Option<String> {
        let Some(u) = self.agent.undone.iter().rev().find(|u| u.plan.steps.contains(&n)) else {
            return Some("It was undone outside this tab (Ctrl+Z or the undo command); use Ctrl+Y.".into());
        };
        let changed = u.redo_after.iter().any(|&(s, len)| self.session.redo_len(s) != len);
        changed.then(|| "Something changed these samples since the undo, so their redo history is gone.".to_string())
    }

    /// Redo what undoing step `n` took back. `false` when it cannot (see [`App::restore_blocked`]).
    pub fn restore_step(&mut self, n: usize) -> bool {
        if self.restore_blocked(n).is_some() {
            return false;
        }
        let Some(i) = self.agent.undone.iter().rposition(|u| u.plan.steps.contains(&n)) else {
            return false;
        };
        let u = self.agent.undone.remove(i);
        let mut left: HashMap<usize, usize> = u.plan.pops.iter().copied().collect();
        // redo step by step, oldest first, so each step's undo steps get numbers after the previous step's again
        for &m in &u.plan.steps {
            let seq = self.session.undo_seq();
            let touched = self.ai.activity.iter().find(|a| a.n == m).map(|a| a.touched.clone()).unwrap_or_default();
            for (s, k) in touched {
                let r = left.entry(s).or_default();
                let take = k.min(*r);
                for _ in 0..take {
                    self.session.redo(s);
                }
                *r -= take;
            }
            if let Some(a) = self.ai.activity.iter_mut().find(|a| a.n == m) {
                a.undone = false;
                a.seq_before = seq;
            }
        }
        // changes made by hand in between come back too
        for (s, k) in left {
            for _ in 0..k {
                self.session.redo(s);
            }
        }
        self.status = format!("Restored step {n}{}.", if u.plan.steps.len() > 1 { format!(" and the {} steps undone with it", u.plan.steps.len() - 1) } else { String::new() });
        true
    }

    fn undo_dialog(&mut self, ctx: &egui::Context) {
        let Some(n) = self.agent.confirm else { return };
        let Some(plan) = self.undo_plan(n) else {
            self.agent.confirm = None;
            return;
        };
        let mut close = false;
        let mut go = false;
        egui::Window::new(format!("Undo step {n}")).id(egui::Id::new("undo_step_dialog")).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
            let later: Vec<String> = plan.steps.iter().skip(1).filter_map(|m| self.ai.activity.iter().find(|a| a.n == *m)).map(|a| format!("step {} · {}", a.n, a.command)).collect();
            if later.is_empty() {
                ui.label("No later step depends on it.");
            } else {
                ui.label(format!("These later steps changed the same samples and are undone too ({}):", later.len()));
                for l in &later {
                    ui.label(RichText::new(format!("  {l}")).monospace().size(11.0));
                }
            }
            if plan.by_hand > 0 {
                ui.label(
                    RichText::new(format!(
                        "{} change{} made by hand on these samples since then {} undone too.",
                        plan.by_hand,
                        if plan.by_hand == 1 { "" } else { "s" },
                        if plan.by_hand == 1 { "is" } else { "are" }
                    ))
                    .color(theme::warn()),
                );
            }
            theme::caption(ui, "Restore puts them all back while nothing else changes these samples.");
            ui.horizontal(|ui| {
                go = ui.button(if later.is_empty() { "Undo".to_string() } else { format!("Undo {} steps", plan.steps.len()) }).clicked();
                close = ui.button("Cancel").clicked();
            });
        });
        if go {
            self.undo_step(n);
        }
        if go || close {
            self.agent.confirm = None;
        }
    }

    // ---- Jobs ------------------------------------------------------------------------------------

    /// Keep a finished long computation for the Jobs tab.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn record_job(&mut self, label: &str, secs: f32, by: Option<usize>, result: &str, ok: bool, requested: Option<String>, actual: Option<String>) {
        self.agent.jobs.push(JobRow { time: clock(), label: label.to_string(), by, secs, result: result.lines().next().unwrap_or("").to_string(), ok, requested, actual });
        if self.agent.jobs.len() > 500 {
            self.agent.jobs.remove(0);
        }
    }

    fn jobs_tab(&mut self, ui: &mut egui::Ui) {
        if self.agent.jobs.is_empty() && self.disc.job_label().is_none() {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.add_space(8.0);
                block_state(ui, Block::Empty("No long computation has run yet. Maps, clustering and the slower analyses are listed here with how long they took."));
            });
            return;
        }
        let mut open = None;
        let running = self.disc.job_label();
        let fallbacks = self.agent.jobs.iter().filter(|j| j.fell_back()).count();
        let failed = self.agent.jobs.iter().filter(|j| !j.ok).count();
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.add_space(8.0);
            let mut t = format!(
                "{} run{} · {fallbacks} fallback{} · {} running",
                self.agent.jobs.len(),
                if self.agent.jobs.len() == 1 { "" } else { "s" },
                if fallbacks == 1 { "" } else { "s" },
                usize::from(running.is_some())
            );
            if failed > 0 {
                t.push_str(&format!(" · {failed} failed"));
            }
            ui.label(RichText::new(t).size(11.5).color(if fallbacks + failed > 0 { theme::warn() } else { theme::muted() }));
        });
        ui.add_space(2.0);
        egui::ScrollArea::both().id_salt("jobs_table").auto_shrink([false, false]).stick_to_bottom(true).show(ui, |ui| {
            ui.horizontal_top(|ui| {
                ui.add_space(8.0);
                egui::Grid::new("jobs_grid").striped(true).spacing([14.0, 4.0]).show(ui, |ui| {
                    for h in ["Time", "Job", "Started by", "Seconds", "Result", "Backend asked for → ran"] {
                        ui.label(RichText::new(h).size(11.0).strong().color(theme::muted()));
                    }
                    ui.end_row();
                    if let Some(l) = running {
                        ui.label(RichText::new("now").size(11.5));
                        ui.label(RichText::new(l).size(11.5));
                        match self.disc.job_origin() {
                            Some(n) => {
                                if ui.link(RichText::new(format!("agent · step {n}")).size(11.5)).clicked() {
                                    open = Some(n);
                                }
                            }
                            None => {
                                ui.label(RichText::new("you").size(11.5));
                            }
                        }
                        ui.add(egui::Spinner::new().size(12.0));
                        ui.label(RichText::new("running").size(11.5).color(theme::muted()));
                        ui.label("");
                        ui.end_row();
                    }
                    for j in &self.agent.jobs {
                        ui.label(RichText::new(&j.time).size(11.5).monospace());
                        ui.label(RichText::new(&j.label).size(11.5));
                        match j.by {
                            Some(n) => {
                                if ui.link(RichText::new(format!("agent · step {n}")).size(11.5)).clicked() {
                                    open = Some(n);
                                }
                            }
                            None => {
                                ui.label(RichText::new("you").size(11.5));
                            }
                        }
                        ui.label(RichText::new(format!("{:.1}", j.secs)).size(11.5).monospace());
                        ui.label(RichText::new(&j.result).size(11.5).color(if j.ok { theme::text() } else { theme::warn() })).on_hover_text(&j.result);
                        match (&j.requested, &j.actual) {
                            (Some(r), Some(a)) if j.fell_back() => {
                                ui.label(RichText::new(format!("{r} → {a}")).size(11.5).color(theme::warn())).on_hover_text("A different backend ran than the one asked for");
                            }
                            (Some(r), Some(a)) => {
                                ui.label(RichText::new(format!("{r} → {a}")).size(11.5));
                            }
                            _ => {
                                ui.label(RichText::new("—").size(11.5).color(theme::muted()));
                            }
                        }
                        ui.end_row();
                    }
                });
            });
        });
        if let Some(n) = open {
            self.open_activity(Some(n));
        }
    }

    // ---- badge, status line, provenance ----------------------------------------------------------

    /// The menu bar's agent badge (right side): whether agents may use the window and how many steps they ran.
    /// Clicking it opens Activity.
    pub(crate) fn agent_badge(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        let n = self.ai.activity.len();
        let on = self.ai.enabled;
        let text = match (on, n) {
            (_, 0) if !on => "Agent off".to_string(),
            (_, 0) => "Agent".to_string(),
            (_, n) => format!("Agent · {n} step{}", if n == 1 { "" } else { "s" }),
        };
        let dot = if on { theme::good() } else { theme::muted() };
        let r = ui.add(egui::Button::new(RichText::new(text).size(12.0)).frame(false)).on_hover_text(if on {
            "AI agents may use this window. Show what they did (Activity)"
        } else {
            "AI agents may not use this window (View ▸ Connect an AI agent). Show Activity"
        });
        let c = egui::pos2(r.rect.left() - 5.0, r.rect.center().y);
        ui.painter().circle_filled(c, 3.5, dot);
        ui.add_space(14.0);
        let waiting = self.pending_proposals();
        let w = (waiting > 0).then(|| {
            ui.add(egui::Button::new(RichText::new(format!("{waiting} waiting")).size(11.0).color(theme::warn())).fill(theme::warn_bg()).small())
                .on_hover_text("An agent's change waits for you to accept or reject it. Click to see it")
        });
        let w_clicked = w.is_some_and(|w| w.clicked());
        if w_clicked && !self.proposals.docked {
            self.proposals.shown = !self.proposals.shown;
        } else if r.clicked() || w_clicked {
            self.open_activity(None);
        }
    }

    /// The status bar's agent line: the last step, or nothing before any.
    pub(crate) fn agent_line(&self) -> Option<String> {
        let a = self.ai.activity.last()?;
        Some(format!("Agent · step {} {}{}", a.n, a.command, if a.is_error { " (error)" } else { "" }))
    }

    /// A block's provenance tag: "tool · step N" for the newest agent step that ran `tool` (clicking opens it in
    /// Activity), "tool · HH:MM" when the user ran it; a backend asked for that is not the one that ran reads
    /// "requested → actual" in the warning colour.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn prov_tag(&mut self, ui: &mut egui::Ui, tool: &str, user_time: Option<&str>, requested: Option<&str>, actual: Option<&str>) {
        let step = self.ai.activity.iter().rev().find(|a| a.command == tool && !a.undone).map(|a| a.n);
        let base = match (step, user_time) {
            (Some(n), _) => format!("{tool} · step {n}"),
            (None, Some(t)) => format!("{tool} · {t}"),
            (None, None) => tool.to_string(),
        };
        let fell = matches!((requested, actual), (Some(r), Some(a)) if r != a);
        let text = if fell { format!("{base} · {} → {}", requested.unwrap_or(""), actual.unwrap_or("")) } else { base };
        let rt = RichText::new(text).size(11.0).color(if fell { theme::warn() } else { theme::muted() });
        match step {
            Some(n) => {
                if ui.add(egui::Label::new(rt).sense(egui::Sense::click())).on_hover_text("Open this step in Activity").clicked() {
                    self.open_activity(Some(n));
                }
            }
            None => {
                ui.label(rt);
            }
        }
    }
}

/// "no engine" for a block with no computation behind it yet.
#[cfg_attr(not(test), allow(dead_code))]
pub fn no_engine_tag(ui: &mut egui::Ui) {
    theme::pill(ui, theme::Pill::Neutral, "no engine").on_hover_text("Nothing computes this yet");
}

/// The word in front of a value that is predicted rather than measured.
#[cfg_attr(not(test), allow(dead_code))]
pub fn predicted_word(ui: &mut egui::Ui, predicted: bool) {
    let (w, tip) = if predicted { ("PREDICTED", "Computed from a model, not measured on these events") } else { ("Measured", "Measured on these events") };
    ui.label(RichText::new(w).size(11.0).strong().color(if predicted { theme::warn() } else { theme::muted() })).on_hover_text(tip);
}

impl App {
    /// Screenshots of the Activity and Jobs tabs (`--agent-demo`, `--agent-demo=jobs`): a few real agent steps run
    /// and logged the way the window's inbox runs them (a gate, a statistics read, and a k-means map clustering
    /// started by the agent), then the chosen tab opens.
    pub fn demo_agent(&mut self, jobs: bool) {
        let calls: [(&str, &str); 4] = [
            ("get_overview", "{}"),
            (
                "create_gate",
                r#"{"parent":[],"name":"Cells","type":"rectangle","x_channel":"FSC-A","y_channel":"SSC-A","x_min":20000,"x_max":200000,"y_min":5000,"y_max":150000,"apply_to":"all_samples"}"#,
            ),
            ("population_stats", r#"{"populations":[["Cells"]],"metrics":["count","percent_parent"]}"#),
            ("run_clustering", r#"{"method":"kmeans","k":6,"population":["Cells"],"events_per_sample":1000,"seed":1}"#),
        ];
        for (tool, input) in calls {
            let seq = self.session.undo_seq();
            let step = Some(self.agent.next_step());
            let json = sf_core::json::Json::parse(input).unwrap_or(sf_core::json::Json::Null);
            let out = crate::jobs::with_origin(step, || self.run_tool(tool, &json));
            self.log_agent(tool, input, &out, seq);
        }
        self.agent.mode = Some(Mode::Exploratory);
        if jobs {
            // the Jobs shot shows the finished run with its seconds and backend
            while self.disc.is_busy() {
                std::thread::sleep(std::time::Duration::from_millis(50));
                self.poll_jobs();
            }
        }
        self.open_activity(Some(2));
        if jobs {
            self.set_bottom_tab(Tab::Jobs);
        }
    }

    /// `--look=classic` for screenshots: this run only.
    pub fn look_for_this_run(&mut self, l: &str) {
        if let Some(l) = theme::Look::parse(l) {
            self.look = l;
        }
    }

    /// `--theme=light|dark` for screenshots: this run only, the saved preference is left alone.
    pub fn theme_for_this_run(&mut self, t: &str) {
        match t {
            "light" => self.theme_choice = theme::Choice::Light,
            "dark" => self.theme_choice = theme::Choice::Dark,
            _ => {}
        }
    }
}
