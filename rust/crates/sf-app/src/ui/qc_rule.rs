//! One cleaning rule for the experiment. Files cleaned by different rules are not comparable: a difference between them
//! can be the rule's. A file may still have a rule of its own, and then it is marked wherever files are compared. The
//! choice is made on what each rule does to these files: every file is a dot on every rule.

use eframe::egui::{self, Color32, Pos2, Rect, RichText, Sense, Stroke, Vec2};
use sf_gating::{GateTree, NodeId};

use super::assistant_qc::CLEAN_METHODS;
use super::qc_run::{Work, ORDER, SCORE};
use super::qc_view::QC_PASS;
use super::{theme, App};

/// What each rule looks at, in the order of `CLEAN_METHODS` and the score last.
pub(super) const TIPS: [&str; SCORE + 1] = [
    "PeacoQC (Emmaneel 2022): per channel, the density peaks of each stretch of events traced over the run; an isolation tree and a MAD test remove stretches that move.",
    "flowAI (Monaco 2016): flow rate (clogs, bursts), signal (keeps the longest stretch with no shift in any channel) and dynamic range.",
    "flowCut (Meskas 2023): short, sharp disturbances in segments of 500 events; cleans only when the file fails its tests.",
    "flowClean (Fletez-Brant 2016): stretches where the mix of marker-high and marker-low cells shifts.",
    "StreamFLOW QC (StreamFLOW's own): short faults (clogs, bubbles, bursts, laser dips) and lasting ones (a detector's gain changed, an unsteady start) from the rate, the cells' populations, the stream's steadiness and each channel's gain; slow drift, and a lasting change that came without a sudden jump, are reported, not removed.",
    "Score: removes events off scale on any detector (scatter included) and the flow-rate slices the ESD test flags, the two shares behind the Score view.",
];

/// With more files than this the rules are worked out only when asked for.
const AT_ONCE: usize = 30;

/// What a rule is called; `SCORE` is the score's own (events off scale and flagged flow-rate slices).
pub(crate) fn rule_name(m: usize) -> &'static str {
    CLEAN_METHODS.get(m).map_or("Score", |c| c.1)
}

/// The note a QC pass population carries, and back.
pub(crate) const MADE: &str = "qc: ";

pub(super) fn short_rule(made: &str) -> Option<&str> {
    made.strip_prefix(MADE).map(|r| r.trim_end_matches(" QC"))
}

fn some_names(names: &[String]) -> String {
    match names.len() {
        0 => String::new(),
        1..=3 => names.join(", "),
        n => format!("{}, {} and {} more", names[0], names[1], n - 2),
    }
}

/// "a, b are cleaned by another rule than the rest (X)", when `rules` (one per file; None: not cleaned) differ.
fn mixed(names: &[String], rules: &[Option<String>]) -> Option<String> {
    let mut n: Vec<(&Option<String>, usize)> = Vec::new();
    for r in rules {
        match n.iter_mut().find(|x| x.0 == r) {
            Some(x) => x.1 += 1,
            None => n.push((r, 1)),
        }
    }
    if n.len() < 2 {
        return None;
    }
    let main = n.iter().rev().max_by_key(|x| x.1)?.0;
    let say = |r: &Option<String>| r.clone().unwrap_or_else(|| "not cleaned".into());
    let odd: Vec<String> = names.iter().zip(rules).filter(|(_, r)| *r != main).map(|(n, r)| format!("{n} ({})", say(r))).collect();
    let rest = match main {
        Some(r) => format!("cleaned by {r}"),
        None => "not cleaned".into(),
    };
    Some(format!("{} {} from the rest, which {} {rest}. A difference between these files can come from the cleaning alone.", some_names(&odd), if odd.len() == 1 { "differs" } else { "differ" }, if rules.len() - odd.len() == 1 { "is" } else { "are" }))
}

impl App {
    /// The rule file `si` is cleaned by: its own, or the experiment's.
    pub(crate) fn qc_rule_of(&self, si: usize) -> usize {
        self.qc.own.get(si).copied().flatten().unwrap_or(self.qc.rule)
    }

    pub(super) fn qc_own_count(&self) -> usize {
        self.qc.own.iter().flatten().count()
    }

    /// The QC pass population of a file and the rule it says it was made by.
    pub(crate) fn qc_pass_of(&self, si: usize) -> Option<(NodeId, String)> {
        let t = self.session.tree(si);
        t.children(GateTree::ROOT).ok()?.iter().find_map(|&n| Some((n, self.session.node_made(si, n)?.strip_prefix(MADE)?.to_string())))
    }

    /// Whether every file's QC pass was made by the rule it has now.
    fn qc_pass_current(&self) -> bool {
        let n = self.session.samples().len();
        n > 0 && (0..n).all(|s| self.qc_pass_of(s).is_some_and(|p| p.1 == rule_name(self.qc_rule_of(s))))
    }

    /// A warning when the files `samples` were not cleaned alike (some by another rule, or not at all). Nothing when
    /// none is cleaned.
    pub(crate) fn qc_mixed(&self, samples: &[usize]) -> Option<String> {
        let rules: Vec<Option<String>> = samples.iter().map(|&s| self.qc_pass_of(s).map(|p| p.1)).collect();
        rules.iter().any(Option::is_some).then(|| mixed(&samples.iter().map(|&s| self.short_sample(s)).collect::<Vec<_>>(), &rules)).flatten()
    }

    pub(super) fn qc_mixed_note(&self, ui: &mut egui::Ui, samples: &[usize]) {
        if let Some(t) = self.qc_mixed(samples) {
            warning(ui, &t);
        }
    }

    /// The rules the gating trees say, when a workspace is opened: the most used one, and the files that differ.
    pub(super) fn qc_rules_from_trees(&mut self) {
        let n = self.session.samples().len();
        let said: Vec<Option<usize>> = (0..n).map(|s| self.qc_pass_of(s).and_then(|p| (0..=SCORE).find(|&m| rule_name(m) == p.1))).collect();
        let count = |m: usize| said.iter().filter(|x| **x == Some(m)).count();
        let Some(main) = (0..=SCORE).filter(|&m| count(m) > 0).max_by_key(|&m| count(m)) else { return };
        self.qc.rule = main;
        self.qc.clean_method = main;
        self.qc.own = said.into_iter().map(|x| x.filter(|m| *m != main)).collect();
    }

    /// The toolbar's rule: what makes QC pass, and a way to what it removes.
    pub(super) fn qc_rule_button(&mut self, ui: &mut egui::Ui) {
        let own = self.qc_own_count();
        let mut t = format!("Rule: {}", rule_name(self.qc.rule));
        if own > 0 {
            t.push_str(&format!(" · {own} differ"));
        }
        let text = if own > 0 { RichText::new(t).color(theme::warn()) } else { RichText::new(t) };
        if ui.button(text).on_hover_text("The rule that makes 'QC pass'. Click to see what each rule removes from every file.").clicked() {
            self.qc.view = super::qc_view::QcView::Cleaning;
            self.qc.clean_method = self.qc.picked.map_or(self.qc.rule, |s| self.qc_rule_of(s));
        }
    }

    /// The share of a file's events its rule `m` removes, once worked out.
    pub(super) fn qc_gone(&self, si: usize, m: usize) -> Option<f64> {
        let c = self.qc_cleaned(si, m)?.as_ref().ok()?;
        Some(100.0 * c.gone() as f64 / c.keep.len().max(1) as f64)
    }

    /// Work out rule `m` for every file, after what the picked file needs.
    pub(super) fn qc_want_all(&mut self, m: Option<usize>) {
        for si in 0..self.qc.known.len() {
            let m = m.unwrap_or_else(|| self.qc_rule_of(si));
            self.qc_want(self.qc.known[si], Work::Clean(m), false);
        }
    }

    /// Every file on every rule, and what to do with the rule looked at.
    pub(super) fn qc_rules_panel(&mut self, ui: &mut egui::Ui, si: usize) {
        let n = self.qc.known.len();
        if n <= AT_ONCE {
            self.qc_want_all(None);
        }
        let look = self.qc.clean_method.min(SCORE);
        let sub = format!("% of events, {}", super::glance::count_of(n, "file", "files"));
        Self::qc_panel(ui, "What each rule removes", &sub, |ui| {
            let gone: Vec<Vec<Option<f64>>> = (0..=SCORE).map(|m| (0..n).map(|s| self.qc_gone(s, m)).collect()).collect();
            let end = super::glance::axis_end(gone.iter().flatten().flatten().copied().fold(1.0, f64::max));
            let used: Vec<usize> = (0..=SCORE).map(|m| (0..n).filter(|&s| self.qc_rule_of(s) == m).count()).collect();
            let w = ui.available_width();
            let (name_w, here_w, med_w, used_w) = (118.0, 62.0, 62.0, 78.0);
            let axis = (w - name_w - here_w - med_w - used_w).max(80.0);
            let (small, body) = (egui::FontId::proportional(11.0), egui::FontId::proportional(12.5));
            let cols = |r: Rect| {
                let x = r.left() + name_w;
                (Rect::from_min_max(Pos2::new(x + 6.0, r.top()), Pos2::new(x + axis - 10.0, r.bottom())), x + axis + here_w, x + axis + here_w + med_w, r.right() - 4.0)
            };
            ui.spacing_mut().item_spacing.y = 0.0;
            let (h, _) = ui.allocate_exact_size(Vec2::new(w, 18.0), Sense::hover());
            let (plot, a, b, c) = cols(h);
            let p = ui.painter();
            for (x, t) in [(a, "This file"), (b, "Median"), (c, "Used in")] {
                p.text(Pos2::new(x, h.center().y), egui::Align2::RIGHT_CENTER, t, small.clone(), theme::muted());
            }
            for k in 0..=4 {
                let x = plot.left() + plot.width() * k as f32 / 4.0;
                let v = end * k as f64 / 4.0;
                p.text(Pos2::new(x, h.center().y), egui::Align2::CENTER_CENTER, format!("{}{}", (v * 100.0).round() / 100.0, if k == 4 { " %" } else { "" }), small.clone(), theme::muted());
            }
            let (mut pick_rule, mut pick_file, mut ask) = (None, None, None);
            for m in ORDER {
                let (r, resp) = ui.allocate_exact_size(Vec2::new(w, 24.0), Sense::click());
                let (plot, a, b, c) = cols(r);
                let on = m == look;
                if on {
                    ui.painter().rect_filled(r, 4.0, theme::accent_dim());
                } else if resp.hovered() {
                    ui.painter().rect_filled(r, 4.0, theme::hover());
                }
                let p = ui.painter();
                p.text(Pos2::new(r.left() + 6.0, r.center().y), egui::Align2::LEFT_CENTER, rule_name(m), body.clone(), theme::text());
                p.line_segment([Pos2::new(plot.left(), r.center().y), Pos2::new(plot.right(), r.center().y)], Stroke::new(1.0_f32, theme::line()));
                let have: Vec<(usize, f64)> = gone[m].iter().enumerate().filter_map(|(s, v)| Some((s, (*v)?))).collect();
                let at = |s: usize, v: f64| Pos2::new(plot.left() + (v / end).clamp(0.0, 1.0) as f32 * plot.width(), r.center().y + if n > 1 { ((s * 7) % 5) as f32 * 2.0 - 4.0 } else { 0.0 });
                let near = resp.hover_pos().and_then(|q| have.iter().map(|&(s, v)| (s, v, at(s, v).distance(q))).filter(|x| x.2 < 7.0).min_by(|x, y| x.2.total_cmp(&y.2)));
                for &(s, v) in have.iter().filter(|x| x.0 != si) {
                    p.circle_filled(at(s, v), 3.0, if self.qc_rule_of(s) == m { theme::muted() } else { theme::faint().gamma_multiply(0.7) });
                }
                if let Some(v) = gone[m][si] {
                    p.circle(at(si, v), 4.5, theme::accent(), Stroke::new(1.5_f32, theme::panel()));
                }
                let mono = egui::FontId::monospace(11.5);
                let num = |v: Option<f64>| v.map_or("–".to_string(), |v| format!("{v:.2}"));
                p.text(Pos2::new(a, r.center().y), egui::Align2::RIGHT_CENTER, num(gone[m][si]), mono.clone(), theme::text());
                let all: Vec<f64> = have.iter().map(|x| x.1).collect();
                let whole = all.len() == n;
                p.text(Pos2::new(b, r.center().y), egui::Align2::RIGHT_CENTER, num(whole.then(|| sf_core::stats::median(&all))), mono, theme::text());
                if used[m] > 0 {
                    p.text(Pos2::new(c, r.center().y), egui::Align2::RIGHT_CENTER, if used[m] == n { "all files".into() } else { super::glance::count_of(used[m], "file", "files") }, small.clone(), theme::text());
                }
                let waiting = (0..n).any(|s| self.qc.runs_kept.waits(self.qc.known[s], m) || self.qc_doing(self.qc.known[s], &Work::Clean(m)));
                let tried = (0..n).filter(|&s| self.qc_cleaned(s, m).is_some()).count();
                if tried < n && (used[m] == 0 || n > AT_ONCE) {
                    let t = if waiting { format!("{tried} of {n} files") } else { "Work it out for all files".into() };
                    let g = ui.painter().layout_no_wrap(t, small.clone(), if waiting { theme::muted() } else { theme::accent() });
                    let room = Rect::from_center_size(plot.center(), g.size() + Vec2::new(12.0, 4.0));
                    ui.painter().rect_filled(room, 3.0, if on { theme::accent_dim() } else { theme::panel() });
                    ui.painter().galley(room.min + Vec2::new(6.0, 2.0), g, Color32::PLACEHOLDER);
                    if !waiting && ui.interact(room, ui.id().with(("work out", m)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                        ask = Some(m);
                    }
                }
                if resp.clicked() {
                    match near {
                        Some((s, ..)) => pick_file = Some(s),
                        None => pick_rule = Some(m),
                    }
                }
                match near {
                    Some((s, v, _)) => resp.on_hover_text(format!("{}: {v:.2} % removed. Click to go to this file.", self.short_sample(s))),
                    None => resp.on_hover_text(TIPS[m]),
                };
            }
            if let Some(m) = ask {
                self.qc_want_all(Some(m));
            }
            if let Some(m) = pick_rule {
                self.qc.clean_method = m;
            }
            if let Some(s) = pick_file {
                self.qc.picked = Some(s);
            }
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.add_space(4.0);
            theme::caption(ui, "Each dot is a file, the coloured one is this file. Click a rule to look at it, a dot to go to that file.");
            if look == SCORE {
                warning(ui, "This rule also removes every event that is off scale on any detector, scatter included. The brightest cells of a stained population can be among them.");
            }
            let plan: Vec<Option<String>> = (0..n).map(|s| Some(rule_name(self.qc_rule_of(s)).to_string())).collect();
            if let Some(t) = mixed(&(0..n).map(|s| self.short_sample(s)).collect::<Vec<_>>(), &plan) {
                warning(ui, &t);
            }
            ui.add_space(2.0);
            self.qc_rule_actions(ui, si, look);
        });
    }

    fn qc_rule_actions(&mut self, ui: &mut egui::Ui, si: usize, look: usize) {
        let n = self.qc.known.len();
        let name = rule_name(look);
        ui.horizontal_wrapped(|ui| {
            if (look != self.qc.rule || self.qc_own_count() > 0) && ui.button(if n == 1 { format!("Use {name}") } else { format!("Use {name} in all {n} files") }).clicked() {
                self.qc.rule = look;
                self.qc.own = vec![None; n];
                self.status = format!("{name} is the rule of every file.");
            }
            if n > 1 && look != self.qc_rule_of(si) {
                if look == self.qc.rule {
                    if ui.button("Back to the shared rule").clicked() {
                        self.qc.own[si] = None;
                    }
                } else if ui.button("Only in this file").on_hover_text("This file gets a rule of its own and is marked wherever files are compared.").clicked() {
                    self.qc.own[si] = Some(look);
                    self.status = format!("{} has its own rule: {name}.", self.short_sample(si));
                }
            }
            let any = (0..n).any(|s| self.qc_pass_of(s).is_some());
            if self.qc.runs_kept.make_all {
                let ready = (0..n).filter(|&s| self.qc_cleaned(s, self.qc_rule_of(s)).is_some()).count();
                ui.label(RichText::new(format!("{ready} of {n} files cleaned")).color(theme::muted()));
                if ui.button("Stop").on_hover_text("No QC pass population is made; the files already cleaned keep their result.").clicked() {
                    self.qc_stop();
                }
            } else if self.qc_pass_current() {
                theme::pill(ui, theme::Pill::Ok, "QC pass is in the gating tree");
            } else {
                let what = if n == 1 { String::new() } else { format!(" in all {n} files") };
                let t = format!("Make '{QC_PASS}'{}{what}", if any { " again" } else { "" });
                if ui.add(egui::Button::new(RichText::new(t).strong()).fill(theme::accent_dim())).on_hover_text("Each file's rule cleans it, and the events it keeps become a population under All Events. You can go on working meanwhile.").clicked() {
                    self.qc.note = None;
                    self.qc.runs_kept.make_all = true;
                }
            }
            if any && !self.qc.runs_kept.make_all && ui.button("Remove").on_hover_text("Takes 'QC pass' out of every file. A file with gates inside it keeps it.").clicked() {
                self.qc_remove_pass();
            }
        });
    }

    /// Take QC pass out of every file, except where gates are drawn inside it.
    fn qc_remove_pass(&mut self) {
        let mut kept = Vec::new();
        let mut gone = 0;
        self.session.begin_step();
        for s in 0..self.session.samples().len() {
            let Some((n, _)) = self.qc_pass_of(s) else { continue };
            let inside = self.session.tree(s).children(n).map_or(0, |c| c.len());
            if inside > 0 || self.session.delete(s, n).is_err() {
                kept.push(self.short_sample(s));
            } else {
                gone += 1;
            }
        }
        self.session.close_step();
        self.status = format!("'{QC_PASS}' taken out of {}.{}", super::glance::count_of(gone, "file", "files"), if kept.is_empty() { String::new() } else { format!(" Kept in {}, which {} gates inside it.", some_names(&kept), if kept.len() == 1 { "has" } else { "have" }) });
        self.qc.note = Some((None, self.status.clone()));
    }
}

pub(super) fn warning(ui: &mut egui::Ui, text: &str) {
    egui::Frame::none().fill(theme::warn_bg()).rounding(4.0).inner_margin(egui::Margin::symmetric(8.0, 5.0)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(text).size(12.0).color(theme::warn()));
    });
    ui.add_space(4.0);
}

