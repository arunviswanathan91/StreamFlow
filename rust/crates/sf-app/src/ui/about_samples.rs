//! What a person knows about the samples and the files do not say: donor, day, dose, batch, age. Written once in a
//! table, one column per fact, and then offered wherever a comparison, a curve or a batch check asks for it, beside
//! the keywords of the files. Kept in the workspace by sample name.

use super::{theme, App};
use eframe::egui::{self, RichText};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct State {
    pub open: bool,
    new: String,
}

/// Keywords of the instrument that tell samples apart.
const RUN: [&str; 5] = ["$DATE", "$CYT", "$OP", "$PLATENAME", "$WELLID"];

/// The parts of a file name between spaces, "_" and "-".
fn parts(name: &str) -> Vec<String> {
    let stem = name.rsplit_once('.').map_or(name, |x| x.0);
    stem.split([' ', '_', '-']).filter(|t| !t.is_empty()).map(str::to_string).collect()
}

/// The places in the file names that differ from sample to sample, each with its values: often the donor, the day or
/// the dose is already there.
pub(super) fn from_names(names: &[String]) -> Vec<Vec<String>> {
    let cut: Vec<Vec<String>> = names.iter().map(|n| parts(n)).collect();
    let Some(n) = cut.first().map(Vec::len).filter(|&n| names.len() > 1 && cut.iter().all(|c| c.len() == n)) else { return vec![] };
    (0..n).map(|i| cut.iter().map(|c| c[i].clone()).collect::<Vec<_>>()).filter(|v| v.iter().any(|x| *x != v[0])).collect()
}

impl App {
    /// What a column says of a sample: written by hand, else the keyword of that name.
    pub(super) fn fact(&self, si: usize, column: &str) -> Option<String> {
        let name = &self.session.sample(si).name;
        let own = self.session.about.iter().find(|c| c.0.eq_ignore_ascii_case(column)).and_then(|c| c.1.get(name)).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        own.or_else(|| self.session.sample(si).keywords.iter().find(|(k, _)| k.eq_ignore_ascii_case(column)).map(|(_, v)| v.trim().to_string()).filter(|v| !v.is_empty()))
    }

    /// The columns that can say something of the samples: the written ones first, then keywords whose value differs.
    pub(super) fn fact_columns(&self) -> Vec<String> {
        let mut out: Vec<String> = self.session.about.iter().map(|c| c.0.clone()).collect();
        let n = self.session.samples().len();
        let differ = |k: &str| (0..n).map(|si| self.fact(si, k)).collect::<BTreeSet<_>>();
        for k in RUN {
            let v = differ(k);
            if v.len() > 1 && !v.contains(&None) && !out.iter().any(|o| o == k) {
                out.push(k.to_string());
            }
        }
        for k in self.diff_keywords() {
            if !out.iter().any(|o| o.eq_ignore_ascii_case(&k)) {
                out.push(k);
            }
        }
        out
    }

    /// The samples of each value of a column, in the order the values first appear; "" is the sample groups.
    pub(super) fn split_by(&self, column: &str) -> Vec<(String, Vec<usize>)> {
        if column.is_empty() {
            return self.session.groups.iter().map(|g| (g.name.clone(), self.session.member_indices(&g.name))).filter(|g| !g.1.is_empty()).collect();
        }
        let mut out: Vec<(String, Vec<usize>)> = Vec::new();
        for si in 0..self.session.samples().len() {
            let Some(v) = self.fact(si, column) else { continue };
            match out.iter_mut().find(|g| g.0 == v) {
                Some(g) => g.1.push(si),
                None => out.push((v, vec![si])),
            }
        }
        out
    }

    /// Columns from a table whose first column (or the one called file) holds the file names.
    pub(super) fn facts_from_table(&mut self, text: &str) -> Result<String, String> {
        let t = super::assistant_analysis::parse_table(text)?;
        let key = |h: &str| h.trim().to_ascii_lowercase().replace(['_', ' '], "");
        let file = t[0].iter().position(|h| ["file", "filename", "fcs", "fcsfile", "sample", "samplename", "name"].contains(&key(h).as_str())).unwrap_or(0);
        let stem = |n: &str| {
            let n = n.trim().replace('\\', "/").rsplit('/').next().unwrap_or("").to_ascii_lowercase();
            n.strip_suffix(".fcs").map(str::to_string).unwrap_or(n)
        };
        let names: Vec<String> = self.session.samples().iter().map(|s| s.name.clone()).collect();
        let mut found = BTreeSet::new();
        for r in &t[1..] {
            let Some(name) = r.get(file).and_then(|f| names.iter().find(|n| stem(n) == stem(f))) else { continue };
            found.insert(name.clone());
            for (c, h) in t[0].iter().enumerate().filter(|(c, h)| *c != file && !h.trim().is_empty()) {
                let v = r.get(c).map_or("", |v| v.trim()).to_string();
                self.column(h.trim()).insert(name.clone(), v);
            }
        }
        if found.is_empty() {
            return Err("No row of the table has the name of an open sample.".into());
        }
        Ok(format!("Read {} columns for {} of {} samples.", t[0].len() - 1, found.len(), names.len()))
    }

    fn column(&mut self, name: &str) -> &mut BTreeMap<String, String> {
        let i = self.session.about.iter().position(|c| c.0.eq_ignore_ascii_case(name)).unwrap_or_else(|| {
            self.session.about.push((name.to_string(), BTreeMap::new()));
            self.session.about.len() - 1
        });
        &mut self.session.about[i].1
    }

    pub(super) fn about_window(&mut self, ctx: &egui::Context) {
        if !self.about.open {
            return;
        }
        let mut open = true;
        let full: Vec<String> = self.session.samples().iter().map(|s| s.name.clone()).collect();
        let names = theme::distinct_names(&full);
        let mut gone = None;
        egui::Window::new("About the samples").open(&mut open).default_size([660.0, 420.0]).default_pos([380.0, 120.0]).show(ctx, |ui| {
            theme::caption(ui, "Donor, day, dose, batch: write here what the files do not say. Comparisons, curves and batch checks can then use it.");
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.about.new).hint_text(RichText::new("a new column").color(theme::muted())).desired_width(120.0));
                let name = self.about.new.trim().to_string();
                let free = !name.is_empty() && !self.session.about.iter().any(|c| c.0.eq_ignore_ascii_case(&name));
                if ui.add_enabled(free, egui::Button::new("Add a column")).clicked() {
                    self.column(&name);
                    self.about.new.clear();
                }
                // what the names already hold, shown by its own values
                let seen = from_names(&full);
                if !seen.is_empty() {
                    ui.menu_button("From the file names", |ui| {
                        for v in &seen {
                            let mut few: Vec<&str> = Vec::new();
                            for x in v {
                                if !few.contains(&x.as_str()) {
                                    few.push(x);
                                }
                            }
                            let more = few.len() > 4;
                            few.truncate(4);
                            if ui.button(format!("{}{}", few.join(", "), if more { ", …" } else { "" })).on_hover_text("Fills a column with this part of each name").clicked() {
                                let base = if free { name.clone() } else { format!("from name {}", self.session.about.len() + 1) };
                                let c = self.column(&base);
                                for (n, x) in full.iter().zip(v) {
                                    c.insert(n.clone(), x.clone());
                                }
                                self.about.new.clear();
                                ui.close_menu();
                            }
                        }
                    });
                }
                if ui.button("From a table…").on_hover_text("CSV or TSV: one row per file, the file name first").clicked() {
                    if let Some(p) = rfd::FileDialog::new().add_filter("Table", &["csv", "tsv", "txt"]).pick_file() {
                        match std::fs::read_to_string(&p).map_err(|e| format!("Could not read {}: {e}", p.display())).and_then(|t| self.facts_from_table(&t)) {
                            Ok(t) => self.status = t,
                            Err(e) => self.fail(e),
                        }
                    }
                }
            });
            ui.add_space(6.0);
            if full.is_empty() {
                theme::caption(ui, "Open samples first.");
                return;
            }
            egui::ScrollArea::both().auto_shrink([false, true]).show(ui, |ui| {
                egui::Grid::new("about_grid").striped(true).num_columns(self.session.about.len() + 1).show(ui, |ui| {
                    ui.label("");
                    for (i, c) in self.session.about.iter_mut().enumerate() {
                        ui.horizontal(|ui| {
                            ui.add(egui::TextEdit::singleline(&mut c.0).font(egui::TextStyle::Body).desired_width(84.0));
                            if ui.small_button("×").on_hover_text("Take this column away").clicked() {
                                gone = Some(i);
                            }
                        });
                    }
                    ui.end_row();
                    for (n, shown) in full.iter().zip(&names) {
                        ui.label(RichText::new(shown).color(theme::muted())).on_hover_text(n);
                        for (i, c) in self.session.about.iter_mut().enumerate() {
                            let v = c.1.entry(n.clone()).or_default();
                            ui.push_id(i, |ui| ui.add(egui::TextEdit::singleline(v).desired_width(108.0)));
                        }
                        ui.end_row();
                    }
                });
            });
        });
        if let Some(i) = gone {
            self.session.about.remove(i);
        }
        self.about.open = open;
    }
}

#[cfg(test)]
mod tests {
    use super::from_names;

    #[test]
    fn the_parts_of_file_names_that_differ_are_offered() {
        let n = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let c = from_names(&n(&["D1_day 0_CD4.fcs", "D1_day 7_CD4.fcs", "D2_day 0_CD4.fcs"]));
        assert_eq!(c, vec![n(&["D1", "D1", "D2"]), n(&["0", "7", "0"])]);
        assert!(from_names(&n(&["a_b.fcs", "c.fcs"])).is_empty(), "names cut differently say nothing");
    }
}
