//! Gate ▸ Boolean population…: AND / OR / NOT of populations, or FlowJo's "combination gates" (one population per
//! +/- pattern, e.g. the 2^3 cytokine combinations), on one sample or on every sample that has the populations.
//! The dialog and the agents' `create_boolean` command call the same [`App::make_boolean`].

use super::{theme, App};
use crate::session::BoolOp;
use eframe::egui::{self, RichText};
use sf_gating::{GateTree, NodeId};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Op {
    #[default]
    And,
    Or,
    Not,
    Combinations,
}

impl Op {
    pub fn parse(s: &str) -> Option<Op> {
        Some(match s.trim().to_ascii_lowercase().as_str() {
            "and" => Op::And,
            "or" => Op::Or,
            "not" => Op::Not,
            "combinations" | "combination" => Op::Combinations,
            _ => return None,
        })
    }
}

#[derive(Default)]
pub struct State {
    pub open: bool,
    op: Op,
    picked: Vec<Vec<String>>,
    parent: Option<Vec<String>>,
    name: String,
    every_sample: bool,
    include_negative: bool,
}

/// The longest path both start with.
fn common_prefix(paths: &[Vec<String>]) -> Vec<String> {
    let Some(first) = paths.first() else { return vec![] };
    let mut n = first.len();
    for p in paths {
        n = n.min(p.iter().zip(first).take_while(|(a, b)| a == b).count());
    }
    first[..n].to_vec()
}

/// Where a Boolean of these populations goes by default: their common parent.
pub fn default_parent(pops: &[Vec<String>]) -> Vec<String> {
    let parents: Vec<Vec<String>> = pops.iter().map(|p| p[..p.len().saturating_sub(1)].to_vec()).collect();
    common_prefix(&parents)
}

pub fn default_name(op: Op, pops: &[Vec<String>]) -> String {
    let names: Vec<&str> = pops.iter().filter_map(|p| p.last().map(String::as_str)).collect();
    match op {
        Op::And => names.join(" & "),
        Op::Or => names.join(" | "),
        Op::Not => format!("NOT {}", names.first().copied().unwrap_or("")),
        Op::Combinations => String::new(),
    }
}

impl App {
    /// Make the Boolean population(s) on each of `samples`. Samples lacking a population or the parent are
    /// skipped and listed. Returns a report with the counts.
    pub fn make_boolean(&mut self, samples: &[usize], parent: &[String], op: Op, pops: &[Vec<String>], name: Option<&str>, include_negative: bool) -> Result<String, String> {
        match op {
            Op::Not if pops.len() != 1 => return Err("NOT takes exactly one population".into()),
            Op::And | Op::Or if pops.len() < 2 => return Err("AND and OR combine at least two populations".into()),
            Op::Combinations if pops.is_empty() || pops.len() > 6 => return Err("combinations take 1 to 6 populations (2^n populations are made)".into()),
            _ => {}
        }
        let name = name.map(str::trim).filter(|n| !n.is_empty()).map(str::to_string).unwrap_or_else(|| default_name(op, pops));
        let (mut out, mut skipped) = (String::new(), Vec::new());
        // all or none: a sample that refuses (a name already there, ...) takes back the samples done before it
        let mut done: Vec<usize> = Vec::new();
        for &si in samples {
            let find = |p: &[String]| -> Option<NodeId> {
                if p.is_empty() {
                    return Some(GateTree::ROOT);
                }
                let r: Vec<&str> = p.iter().map(String::as_str).collect();
                self.session.tree(si).find(&r)
            };
            let (Some(par), Some(ids)) = (find(parent), pops.iter().map(|p| find(p)).collect::<Option<Vec<_>>>()) else {
                skipped.push(self.session.sample(si).name.clone());
                continue;
            };
            let made = match op {
                Op::Combinations => self.session.add_combinations(si, par, &ids, include_negative),
                Op::And => self.session.add_boolean(si, par, &name, BoolOp::And, &ids).map(|n| vec![n]),
                Op::Or => self.session.add_boolean(si, par, &name, BoolOp::Or, &ids).map(|n| vec![n]),
                Op::Not => self.session.add_boolean(si, par, &name, BoolOp::Not, &ids).map(|n| vec![n]),
            };
            let made = match made {
                Ok(m) => m,
                Err(e) => {
                    self.session.roll_back(&done);
                    return Err(format!("sample {si} ({}): {e}. Nothing was made on any sample.", self.session.sample(si).name));
                }
            };
            done.push(si);
            let parent_count = self.session.count(si, par);
            let parts: Vec<String> = made
                .iter()
                .map(|&n| {
                    let c = self.session.count(si, n);
                    // a share of an empty parent is undefined: said so, never 0 %
                    let pct = if parent_count > 0 { format!("{:.2}%", 100.0 * c as f64 / parent_count as f64) } else { "no events in".to_string() };
                    format!("\"{}\" {} events ({pct} of {})", self.session.tree(si).name(n).unwrap_or("?"), c, if parent.is_empty() { "All Events".to_string() } else { parent.join(" > ") })
                })
                .collect();
            out.push_str(&format!("Sample {si} ({}): {}\n", self.session.sample(si).name, parts.join("; ")));
        }
        if out.is_empty() {
            return Err(format!("no sample has all of these populations{}", if skipped.is_empty() { String::new() } else { format!(" (skipped: {})", skipped.join(", ")) }));
        }
        if !skipped.is_empty() {
            out.push_str(&format!("Skipped (populations missing): {}\n", skipped.join(", ")));
        }
        self.status = format!("Made Boolean population(s) on {} sample(s). Ctrl+Z undoes them per sample.", samples.len() - skipped.len());
        Ok(out.trim_end().to_string())
    }

    /// Make one population from a Boolean expression of others ([`sf_gating::expr`]) on each of `samples`. It is read
    /// on `si` first, so a mistake in it is an error; other samples lacking a population are skipped and listed.
    pub fn make_expression(&mut self, si: usize, samples: &[usize], parent: Option<Vec<String>>, text: &str, name: Option<&str>) -> Result<String, String> {
        use sf_gating::expr;
        let t = self.session.tree(si);
        let e = expr::parse(text, &|n| expr::find_population(t, n)).map_err(|e| format!("the expression cannot be read: {e}"))?;
        // by path from here on: a bare name may stand for another population on another sample
        let words = expr::to_text(&e, &|n| t.path(n).map(|p| p.join("/")).unwrap_or_default());
        let exact = expr::to_text(&e, &|n| format!("\"{}\"", t.path(n).map(|p| p.join("/")).unwrap_or_default().replace('"', "\"\"")));
        let refs: Vec<Vec<String>> = expr::populations(&e).into_iter().filter_map(|n| t.path(n).ok()).collect();
        let parent = parent.unwrap_or_else(|| default_parent(&refs));
        let name = name.map(str::trim).filter(|n| !n.is_empty()).map(str::to_string).unwrap_or_else(|| expr::to_text(&e, &|n| t.name(n).unwrap_or("?").to_string()));
        let place = if parent.is_empty() { "All Events".to_string() } else { parent.join(" > ") };
        let (mut out, mut skipped, mut done) = (format!("\"{name}\" = {words}\n"), Vec::new(), Vec::new());
        for &s in samples {
            let t = self.session.tree(s);
            let names: Vec<&str> = parent.iter().map(String::as_str).collect();
            let par = if parent.is_empty() { Some(GateTree::ROOT) } else { t.find(&names) };
            let Some((par, e)) = par.zip(expr::parse(&exact, &|n| expr::find_population(t, n)).ok()) else {
                if s == si {
                    return Err(format!("sample {si} has no population {place}"));
                }
                skipped.push(self.session.sample(s).name.clone());
                continue;
            };
            let n = match self.session.add_expression(s, par, &name, e) {
                Ok(n) => n,
                Err(e) => {
                    self.session.roll_back(&done);
                    return Err(format!("sample {s} ({}): {e}. Nothing was made on any sample.", self.session.sample(s).name));
                }
            };
            done.push(s);
            let (c, of) = (self.session.count(s, n), self.session.count(s, par));
            // a share of an empty parent is undefined: said so, never 0 %
            let pct = if of > 0 { format!("{:.2}%", 100.0 * c as f64 / of as f64) } else { "no events in".to_string() };
            out.push_str(&format!("Sample {s} ({}): {c} events ({pct} of {place})\n", self.session.sample(s).name));
        }
        if !skipped.is_empty() {
            out.push_str(&format!("Skipped (populations missing): {}\n", skipped.join(", ")));
        }
        self.status = format!("Made \"{name}\" on {} sample(s). Ctrl+Z undoes it per sample.", done.len());
        Ok(out.trim_end().to_string())
    }

    pub(crate) fn boolean_window(&mut self, ctx: &egui::Context) {
        if !self.bool_dlg.open || self.session.samples().is_empty() {
            return;
        }
        let si = self.ws.tree_sample.min(self.session.samples().len() - 1);
        let t = self.session.tree(si).clone();
        let all: Vec<Vec<String>> = t.self_and_descendants(GateTree::ROOT).unwrap_or_default().into_iter().filter(|&k| k != GateTree::ROOT).filter_map(|k| t.path(k).ok()).collect();
        self.bool_dlg.picked.retain(|p| all.contains(p));
        let mut open = true;
        let mut create = false;
        egui::Window::new("Boolean population").open(&mut open).resizable(true).default_width(380.0).show(ctx, |ui| {
            ui.label(RichText::new(format!("Sample: {}", self.session.sample(si).name)).color(theme::muted()));
            ui.horizontal_wrapped(|ui| {
                let d = &mut self.bool_dlg;
                ui.radio_value(&mut d.op, Op::And, "AND (in all)");
                ui.radio_value(&mut d.op, Op::Or, "OR (in any)");
                ui.radio_value(&mut d.op, Op::Not, "NOT (outside)");
                ui.radio_value(&mut d.op, Op::Combinations, "All combinations");
            });
            if self.bool_dlg.op == Op::Combinations {
                theme::caption(ui, "One population per +/- pattern of the chosen ones, e.g. IFNg+ & TNF+ & !IL2 (2^n of them). They split the parent exactly when the all-negative one is included.");
                ui.checkbox(&mut self.bool_dlg.include_negative, "Include the all-negative combination");
            }
            ui.label(RichText::new("Populations").strong());
            if all.is_empty() {
                ui.label("Gate some populations first.");
            }
            egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                for p in &all {
                    let mut on = self.bool_dlg.picked.contains(p);
                    let label = format!("{}{}", "   ".repeat(p.len() - 1), p.last().unwrap());
                    if ui.checkbox(&mut on, label).on_hover_text(p.join(" > ")).changed() {
                        if on {
                            self.bool_dlg.picked.push(p.clone());
                        } else {
                            self.bool_dlg.picked.retain(|x| x != p);
                        }
                    }
                }
            });
            let picked = self.bool_dlg.picked.clone();
            let parent = self.bool_dlg.parent.clone().filter(|p| p.is_empty() || all.contains(p)).unwrap_or_else(|| default_parent(&picked));
            ui.horizontal(|ui| {
                ui.label("Put under");
                let cur = if parent.is_empty() { "All Events".to_string() } else { parent.join(" > ") };
                super::theme::combo("bool_parent").width(220.0).selected_text(cur).show_ui(ui, |ui| {
                    if ui.selectable_label(parent.is_empty(), "All Events").clicked() {
                        self.bool_dlg.parent = Some(vec![]);
                    }
                    for p in &all {
                        if ui.selectable_label(&parent == p, p.join(" > ")).clicked() {
                            self.bool_dlg.parent = Some(p.clone());
                        }
                    }
                });
            });
            if self.bool_dlg.op != Op::Combinations {
                ui.horizontal(|ui| {
                    ui.label("Name");
                    ui.add(egui::TextEdit::singleline(&mut self.bool_dlg.name).hint_text(default_name(self.bool_dlg.op, &picked)).desired_width(240.0));
                });
            }
            ui.checkbox(&mut self.bool_dlg.every_sample, "On every sample that has these populations");
            let ready = match self.bool_dlg.op {
                Op::Not => picked.len() == 1,
                Op::And | Op::Or => picked.len() >= 2,
                Op::Combinations => (1..=6).contains(&picked.len()),
            };
            if ui.add_enabled(ready, egui::Button::new("Create")).clicked() {
                create = true;
            }
        });
        if create {
            let d = &self.bool_dlg;
            let picked = d.picked.clone();
            let parent = d.parent.clone().unwrap_or_else(|| default_parent(&picked));
            let samples: Vec<usize> = if d.every_sample { (0..self.session.samples().len()).collect() } else { vec![si] };
            let (op, name, neg) = (d.op, d.name.clone(), d.include_negative);
            match self.make_boolean(&samples, &parent, op, &picked, Some(&name), neg) {
                Ok(_) => {
                    self.bool_dlg = State::default();
                }
                Err(e) => self.status = format!("Boolean population: {e}"),
            }
        } else if !open {
            self.bool_dlg.open = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn the_default_parent_and_name_follow_the_chosen_populations() {
        let pops = vec![p(&["Lymph", "CD4+", "IFNg+"]), p(&["Lymph", "CD4+", "TNF+"])];
        assert_eq!(default_parent(&pops), p(&["Lymph", "CD4+"]));
        assert_eq!(default_name(Op::And, &pops), "IFNg+ & TNF+");
        assert_eq!(default_name(Op::Not, &pops[..1]), "NOT IFNg+");
        assert_eq!(default_parent(&[p(&["A", "B"]), p(&["C"])]), Vec::<String>::new());
        assert_eq!(Op::parse("Combinations"), Some(Op::Combinations));
    }
}
