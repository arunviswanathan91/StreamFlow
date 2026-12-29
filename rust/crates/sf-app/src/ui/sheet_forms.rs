//! What each sheet asks and shows ([`super::sheet`]): its fields, the command input they make, and its answer. The
//! fields show the user's own data where a choice is made: a marker's curve in this population, a population's count.

use super::sheet::{strs, Pair, Sheet, Work};
use super::{theme, App};
use crate::positivity::is_control_sample;
use eframe::egui::{self, Color32, FontId, Pos2, Rect, RichText, Sense, Vec2};
use sf_core::json::Json;
use sf_gating::GateTree;

type R<T> = Result<T, String>;

/// How a marker is written in a cell type: "CD4+ CD25+ CD127-".
const LIKE: &str = "CD4+ CD25+ CD127-";
const SIGNS: [&str; 4] = ["+", "-", "m", "*"];

fn num(s: &str) -> Option<f64> {
    s.trim().replace(',', ".").parse::<f64>().ok().filter(|v| v.is_finite())
}

/// "CD4+ CD25+ CD127-" as (marker, sign) pairs. `Err` holds the word that has no sign.
fn signed(text: &str) -> Result<Vec<(String, char)>, String> {
    let words: Vec<&str> = text.split([' ', ',']).filter(|w| !w.is_empty()).collect();
    let one = |w: &str| w.chars().last().filter(|c| matches!(c, '+' | '-')).map(|c| (w[..w.len() - 1].to_string(), c)).filter(|(m, _)| !m.is_empty());
    words.iter().map(|w| one(w).ok_or_else(|| w.to_string())).collect()
}

fn obj_num(v: &[(usize, f64)]) -> Json {
    v.iter().fold(Json::obj(), |o, (k, x)| o.with(&k.to_string(), Json::num(*x)))
}

fn pick_file(what: &str, ext: &[&str]) -> Option<String> {
    rfd::FileDialog::new().add_filter(what, ext).pick_file().map(|p| p.display().to_string())
}

impl App {
    pub(super) fn paths_of(&self, si: usize) -> Vec<Vec<String>> {
        if si >= self.session.samples().len() {
            return vec![];
        }
        let t = self.session.tree(si);
        t.self_and_descendants(GateTree::ROOT).unwrap_or_default().into_iter().filter_map(|n| t.path(n).ok()).collect()
    }

    fn count_at(&mut self, si: usize, path: &[String]) -> Option<usize> {
        let refs: Vec<&str> = path.iter().map(String::as_str).collect();
        let n = if refs.is_empty() { Some(GateTree::ROOT) } else { self.session.tree(si).find(&refs) }?;
        Some(self.session.count(si, n))
    }

    /// The settings a sheet starts with, from what it was opened on.
    pub(super) fn new_sheet(&self, w: Work, si: usize, path: Vec<String>) -> Sheet {
        let n = self.session.samples().len();
        let mut s = Sheet { sample: si.min(n.saturating_sub(1)), pop: path, samples: vec![true; n], tubes: vec![Default::default(); n], ..Default::default() };
        if n > 0 {
            let feats = super::discover_view::default_features(self.session.sample(s.sample));
            let named: Vec<bool> = feats.iter().map(|c| self.session.marker(c).is_some()).collect();
            let any = named.iter().any(|x| *x);
            let (tick, most) = match w {
                Work::Trajectory | Work::Sorter => (false, 0),
                Work::Together => (true, 6),
                Work::Rare => (true, 30),
                _ => (true, 64),
            };
            let mut left = most;
            s.marks = feats
                .iter()
                .zip(&named)
                .map(|(c, m)| {
                    let on = tick && (*m || !any) && left > 0;
                    if on {
                        left -= 1;
                    }
                    (c.clone(), on)
                })
                .collect();
            s.chan = self.active_graph().and_then(|id| self.session.window(id)).map(|g| g.x_chan.clone()).filter(|c| self.session.sample(s.sample).channels.contains(c)).or_else(|| feats.first().cloned()).unwrap_or_default();
            s.pop2 = s.pop.clone();
        }
        let groups: Vec<String> = self.session.groups.iter().map(|g| g.name.clone()).collect();
        for (k, g) in s.groups.iter_mut().zip(&groups) {
            *k = g.clone();
        }
        if let Work::Full(_) = w {
            // two groups are there to be compared: start with them
            for o in super::sheet_more::more_of(w, false).iter().filter(|o| o.key == "groups" && matches!(o.kind, super::sheet_more::Kind::Groups2) && groups.len() > 1) {
                s.extra.insert(o.key, Json::obj().with("by", Json::Str(String::new())).with("on", strs(&groups[..2])));
            }
        }
        let nums: &[(&'static str, f64)] = match w {
            Work::Rare => &[("below", 1.0), ("least", 20.0), ("k", 20.0)],
            Work::Sorter => &[("gates", 4.0), ("beta", 1.0)],
            Work::MarkerPaths => &[("depth", 3.0), ("row", 1.0)],
            Work::Trajectory => &[("stages", 5.0)],
            Work::HowMany => &[("freq", 0.01), ("cv", 5.0), ("parent", 100.0), ("rate", 10_000.0)],
            Work::VirtualFmo | Work::AgainstControl => &[("pct", 99.5)],
            Work::PooledCut => &[("pct", 99.0)],
            Work::Refine => &[("k", 200.0)],
            Work::SimilarCells => &[("k", 24.0)],
            Work::ClassifyImages => &[("sure", 0.0)],
            Work::TrainImages => &[("epochs", 12.0)],
            _ => &[],
        };
        s.num.extend(nums.iter().copied());
        match w {
            Work::SimilarCells => s.event = self.img.picked,
            Work::AgainstControl | Work::Spill => {
                if let Some(c) = (0..n).find(|&i| is_control_sample(&self.session.samples()[i])) {
                    s.num.insert("control", c as f64);
                }
                if n > 1 {
                    s.pairs = vec![(s.sample, if s.sample == 0 { 1 } else { 0 })];
                }
            }
            Work::Refine | Work::MoveEdges => {
                s.on.insert("all");
            }
            Work::Scales => s.rules = sf_core::scalerules::rules_to_json(&crate::scale_rules::current()).as_arr().map(<[Json]>::to_vec).unwrap_or_default(),
            Work::NameCells | Work::ClusterTree => s.rows = vec![Default::default()],
            Work::TrainImages => {
                s.txt.insert("name", "classifier 1".into());
                s.pops = self.paths_of(s.sample).into_iter().filter(|p| p.len() == s.pop.len() + 1 && p.starts_with(&s.pop)).collect();
            }
            Work::ClassifyImages => {
                if let Some(m) = self.image_models().last() {
                    s.txt.insert("model", m.clone());
                }
            }
            Work::Candidates => {
                // the gates drawn under the same parent
                let up = s.pop[..s.pop.len().saturating_sub(1)].to_vec();
                s.pops = self.paths_of(s.sample).into_iter().filter(|p| p.len() == up.len() + 1 && p.starts_with(&up)).take(8).collect();
            }
            Work::Beads => {
                s.txt.insert("unit", "pg/mL".into());
                s.pops = self.paths_of(s.sample).into_iter().filter(|p| !p.is_empty() && !self.paths_of(s.sample).iter().any(|q| q.len() > p.len() && q.starts_with(p))).collect();
            }
            _ => {}
        }
        s
    }

    fn image_models(&self) -> Vec<String> {
        self.session.images.models.keys().chain(self.session.images.deep_models.keys()).cloned().collect()
    }

    // ---- the command's input ----------------------------------------------------------------------------------

    /// The command input of a sheet, or what is still missing, as one short line beside its button.
    pub(super) fn sheet_fields(&self, w: Work, s: &Sheet) -> R<Json> {
        let si = Json::num(s.sample as f64);
        let o = Json::obj();
        let word = |t: &str| Json::Str(t.to_string());
        let ticked: Vec<usize> = (0..s.samples.len()).filter(|&i| s.samples[i]).collect();
        let samples = || Json::Arr(ticked.iter().map(|&i| Json::num(i as f64)).collect());
        let marks: Vec<String> = s.marks.iter().filter(|m| m.1).map(|m| m.0.clone()).collect();
        let need = |ok: bool, why: &str| if ok { Ok(()) } else { Err(why.to_string()) };
        let groups = || -> R<Json> {
            need(self.session.groups.len() >= 2, "Make two sample groups first (Samples ▸ Groups).")?;
            need(!s.groups[0].is_empty() && !s.groups[1].is_empty() && s.groups[0] != s.groups[1], "Choose two different groups.")?;
            Ok(strs(&s.groups))
        };
        let gated = || need(!s.pop.is_empty(), "Choose a gated population.");
        if !w.works_empty() {
            need(!self.session.samples().is_empty(), "Load samples first.")?;
        }
        Ok(match w {
            Work::Full(_) => o,
            Work::Formula => {
                need(!s.t("expr").is_empty(), "Write a formula.")?;
                need(!s.t("name").is_empty(), "Give the channel a name.")?;
                o.with("name", word(s.t("name"))).with("expression", word(s.t("expr")))
            }
            Work::ImageFeatures => {
                need(self.has_images(), "Link images first (File ▸ Link images…).")?;
                let mut o = o.with("population", strs(&s.pop)).with("texture", Json::Bool(s.on.contains("texture")));
                if !s.t("dark").is_empty() {
                    o = o.with("dark_channels", Json::Arr(vec![word(s.t("dark"))]));
                }
                o
            }
            Work::TrainImages => {
                need(self.has_images(), "Link images first (File ▸ Link images…).")?;
                need(!s.t("name").is_empty(), "Name the classifier.")?;
                need(s.pops.len() >= 2, "Tick at least two populations.")?;
                let classes = s.pops.iter().flat_map(|p| {
                    let here: Vec<usize> = if s.on.contains("all") { ticked.clone() } else { vec![s.sample] };
                    let label = p.last().cloned().unwrap_or_default();
                    here.into_iter().filter(|&i| self.has_images_in(i) && self.session.tree(i).find(&p.iter().map(String::as_str).collect::<Vec<_>>()).is_some()).map(move |i| Json::obj().with("label", Json::Str(label.clone())).with("sample", Json::num(i as f64)).with("population", strs(p))).collect::<Vec<_>>()
                });
                let o = o.with("name", word(s.t("name"))).with("classes", Json::Arr(classes.collect()));
                if s.on.contains("deep") { o.with("method", word("deep")).with("epochs", Json::num(s.n("epochs"))) } else { o.with("method", word("classical")) }
            }
            Work::ClassifyImages => {
                need(self.has_images(), "Link images first (File ▸ Link images…).")?;
                need(!s.t("model").is_empty(), "Train or load a classifier first.")?;
                o.with("model", word(s.t("model"))).with("sample", si).with("population", strs(&s.pop)).with("min_probability", Json::num(s.n("sure")))
            }
            Work::SimilarCells => {
                let (es, row) = s.event.ok_or("Click a cell image first.")?;
                let o = o.with("sample", Json::num(es as f64)).with("event", Json::num(row as f64)).with("population", strs(&s.pop)).with("k", Json::num(s.n("k")));
                if s.t("model").is_empty() { o } else { o.with("model", word(s.t("model"))) }
            }
            Work::NameCells => {
                let o = o.with("population", strs(&s.pop));
                let o = if s.t("path").is_empty() {
                    let mut t = Json::obj();
                    let rows: Vec<&[String; 3]> = s.rows.iter().filter(|r| !r[0].trim().is_empty() || !r[2].trim().is_empty()).collect();
                    need(!rows.is_empty(), "Write at least one cell type.")?;
                    for r in rows {
                        need(!r[0].trim().is_empty(), "Name every cell type.")?;
                        need(!r[2].trim().is_empty(), &format!("Write the markers of {}.", r[0].trim()))?;
                        t = t.with(r[0].trim(), self.markers_of(&r[2]).map_err(|m| format!("{m}: end each marker with + or -."))?);
                    }
                    o.with("marker_table", t)
                } else {
                    o.with("path", word(s.t("path")))
                };
                need(!ticked.is_empty(), "Tick at least one sample.")?;
                o.with("samples", samples()).with("pooled", Json::Bool(s.on.contains("pooled"))).with("refine_unassigned", Json::Bool(s.on.contains("neighbours")))
            }
            Work::ClusterTree => {
                need(self.disc.clus.is_some(), "Run Clustering first.")?;
                let mut tree = Vec::new();
                for r in s.rows.iter().filter(|r| !r[0].trim().is_empty()) {
                    let m = signed(&r[2]).map_err(|m| format!("{m}: end each marker with + or -."))?;
                    let of = |sign: char| strs(&m.iter().filter(|x| x.1 == sign).map(|x| x.0.clone()).collect::<Vec<_>>());
                    let mut n = Json::obj().with("name", word(r[0].trim())).with("positive", of('+')).with("negative", of('-'));
                    if !r[1].is_empty() {
                        n = n.with("parent", word(&r[1]));
                    }
                    tree.push(n);
                }
                let o = if tree.is_empty() { o } else { o.with("tree", Json::Arr(tree)) };
                if s.on.contains("groups") { o.with("groups", groups()?) } else { o }
            }
            Work::Refine => {
                gated()?;
                let o = o.with("gate", strs(&s.pop)).with("channels", strs(&marks)).with("k", Json::num(s.n("k")));
                if s.on.contains("all") { o.with("samples", word("all")) } else { o.with("sample", si) }
            }
            Work::MoveEdges => {
                gated()?;
                need(self.session.samples().len() > 1, "It needs a second sample.")?;
                let to: Vec<Json> = ticked.iter().filter(|&&i| i != s.sample).map(|&i| Json::num(i as f64)).collect();
                need(!to.is_empty(), "Tick the samples to move the gate to.")?;
                o.with("sample", si).with("population", strs(&s.pop)).with("samples", Json::Arr(to))
            }
            Work::Candidates => {
                need(s.pops.len() >= 2, "Tick at least two gates.")?;
                need(s.pops.len() <= 8, "Tick at most eight gates.")?;
                o.with("sample", si).with("candidates", Json::Arr(s.pops.iter().map(|p| strs(p)).collect()))
            }
            Work::Sorter => {
                gated()?;
                let o = o.with("sample", si).with("target", strs(&s.pop)).with("max_gates", Json::num(s.n("gates"))).with("beta", Json::num(s.n("beta")));
                let o = if s.on.contains("polygon") { o.with("mode", word("polygon")) } else { o };
                if marks.is_empty() { o } else { o.with("channels", strs(&marks)) }
            }
            Work::Rare => {
                need(marks.len() >= 2, "Tick at least two markers.")?;
                need(marks.len() <= 30, "Tick at most 30 markers.")?;
                o.with("sample", si).with("population", strs(&s.pop)).with("markers", strs(&marks)).with("rare_below_pct", Json::num(s.n("below"))).with("min_events", Json::num(s.n("least"))).with("k", Json::num(s.n("k")))
            }
            Work::Together => {
                need((2..=12).contains(&marks.len()), "Tick 2 to 12 markers.")?;
                o.with("sample", si).with("population", strs(&s.pop)).with("markers", strs(&marks))
            }
            Work::MatchSamples => {
                need(ticked.len() >= 2, "Tick at least two samples.")?;
                need(marks.len() >= 2, "Tick at least two markers.")?;
                o.with("samples", samples()).with("population", strs(&s.pop)).with("markers", strs(&marks))
            }
            Work::MarkerPaths => {
                let g = groups()?;
                need(marks.len() >= 2, "Tick at least two markers.")?;
                o.with("population", strs(&s.pop)).with("groups", g).with("markers", strs(&marks)).with("max_depth", Json::num(s.n("depth")))
            }
            Work::EveryPopulation => {
                let o = o.with("groups", groups()?).with("paired", Json::Bool(s.on.contains("paired")));
                let how = if s.t("test").is_empty() { "rank" } else { s.t("test") };
                o.with("test", word(how)).with("adjust", word(if s.t("adjust").is_empty() { "bh" } else { s.t("adjust") }))
            }
            Work::Trajectory => {
                need(marks.len() >= 2, "Tick the markers that change (two or more).")?;
                let o = o.with("sample", si).with("population", strs(&s.pop)).with("markers", strs(&marks)).with("stages", Json::num(s.n("stages")));
                if s.on.contains("marker") {
                    need(marks.contains(&s.chan), "The starting marker must be one of the ticked ones.")?;
                    o.with("root_marker", word(&s.chan)).with("root_end", word(if s.on.contains("high") { "high" } else { "low" }))
                } else {
                    need(s.pop2 != s.pop, "Choose the population where the change starts.")?;
                    o.with("root_population", strs(&s.pop2))
                }
            }
            Work::Beads => {
                need(!s.pops.is_empty(), "Tick each analyte's bead population.")?;
                let read = |k: usize| -> R<Vec<(usize, f64)>> {
                    s.tubes.iter().enumerate().filter(|(_, t)| !t[k].trim().is_empty()).map(|(i, t)| num(&t[k]).filter(|v| *v >= 0.0).map(|v| (i, v)).ok_or_else(|| format!("{}: {} is not a number.", self.short_sample(i), t[k].trim()))).collect()
                };
                let std = read(0)?;
                need(std.iter().map(|x| x.1.to_bits()).collect::<std::collections::BTreeSet<_>>().len() >= 5, "Give the concentrations of at least five standards.")?;
                let analytes = s.pops.iter().fold(Json::obj(), |o, p| o.with(p.last().map_or("", |x| x), strs(p)));
                let o = o.with("channel", word(&s.chan)).with("analytes", analytes).with("standards", obj_num(&std)).with("unit", word(s.t("unit"))).with("model", word(if s.on.contains("5pl") { "5pl" } else { "4pl" }));
                let dil = read(1)?;
                if dil.is_empty() { o } else { o.with("dilutions", obj_num(&dil)) }
            }
            Work::Wells => {
                let mut o = o.with("sample", si).with("population", strs(&s.pop));
                for (k, on) in [("order", true), ("base", true), ("plate", true), ("well_parameter", s.t("where") == "one"), ("row_parameter", s.t("where") == "two"), ("column_parameter", s.t("where") == "two")] {
                    let v = s.t(k);
                    if on && k.ends_with("parameter") {
                        need(!v.is_empty(), "Choose the channel that holds the well.")?;
                    }
                    if on && !v.is_empty() {
                        o = o.with(k, if matches!(k, "base" | "plate") { Json::num(v.parse().unwrap_or(0.0)) } else { word(v) });
                    }
                }
                if s.on.contains("colour") { o.with("color_by", word(&s.chan)) } else { o }
            }
            Work::Certificate => o.with("path", word(s.t("path"))),
            Work::CheckCertificate => {
                need(!s.t("path").is_empty(), "Choose the certificate.")?;
                let o = o.with("path", word(s.t("path")));
                if s.t("folder").is_empty() { o } else { o.with("data_folder", word(s.t("folder"))) }
            }
            Work::Replay => {
                need(!s.t("path").is_empty(), "Choose the saved log or workspace.")?;
                o.with("path", word(s.t("path")))
            }
            Work::VirtualFmo => {
                need(self.session.spread.is_some(), "Compute the compensation from single stains first: it measures the spreading.")?;
                o.with("sample", si).with("population", strs(&s.pop)).with("channel", word(&s.chan)).with("percentile", Json::num(s.n("pct")))
            }
            Work::AgainstControl => {
                let c = s.num.get("control").copied().ok_or("Choose the control tube.")?;
                let test: Vec<Json> = ticked.iter().filter(|&&i| i as f64 != c).map(|&i| Json::num(i as f64)).collect();
                need(!test.is_empty(), "Tick the samples to compare.")?;
                o.with("control_sample", Json::num(c)).with("samples", Json::Arr(test)).with("population", strs(&s.pop)).with("channel", word(&s.chan)).with("percentile", Json::num(s.n("pct")))
            }
            Work::PooledCut => {
                need(!s.groups[0].is_empty(), "Make a sample group of the control tubes first (Samples ▸ Groups).")?;
                o.with("group", word(&s.groups[0])).with("population", strs(&s.pop)).with("channel", word(&s.chan)).with("percentile", Json::num(s.n("pct")))
            }
            Work::HowMany => o.with("frequency_pct", Json::num(s.n("freq"))).with("cv_pct", Json::num(s.n("cv"))).with("parent_pct", Json::num(s.n("parent"))).with("events_per_second", Json::num(s.n("rate"))),
            Work::FromFile => {
                let with: Vec<Json> = ticked.iter().filter(|&&i| self.session.sample(i).acquisition_matrix().is_some()).map(|&i| Json::num(i as f64)).collect();
                need(!with.is_empty(), "None of the ticked files carries its own matrix.")?;
                o.with("samples", Json::Arr(with))
            }
            Work::Spill => {
                need(!s.pairs.is_empty() && s.pairs.iter().all(|p| p.0 != p.1), "Each pair needs two different tubes.")?;
                let pairs = s.pairs.iter().map(|p| Json::obj().with("stained", Json::num(p.0 as f64)).with("unstained", Json::num(p.1 as f64))).collect();
                o.with("pairs", Json::Arr(pairs)).with("from", word(&s.chan)).with("population", strs(&s.pop))
            }
            Work::References => o.with("population", strs(&s.pop)),
            Work::Edges => {
                need(!ticked.is_empty(), "Tick at least one sample.")?;
                let y = self.active_graph().and_then(|id| self.session.window(id)).filter(|g| g.kind != crate::density::PlotKind::Histogram).map(|g| g.y_chan.clone()).filter(|y| *y != s.chan);
                let o = o.with("samples", samples()).with("population", strs(&s.pop)).with("x_channel", word(&s.chan));
                y.map_or(o.clone(), |y| o.with("y_channel", word(&y)))
            }
            Work::Scales => {
                need(!self.session.samples().is_empty(), "Load a sample to see what the rules would do.")?;
                sf_core::scalerules::rules_from_json(&Json::Arr(s.rules.clone()))?;
                o.with("action", word("preview")).with("rules", Json::Arr(s.rules.clone())).with("sample", si)
            }
            Work::Channels => o.with("sample", si),
        })
    }

    /// A cell type's markers as the marker table takes them. `Err` holds the word that has no sign.
    fn markers_of(&self, text: &str) -> R<Json> {
        let words: Vec<&str> = text.split([' ', ',']).filter(|w| !w.is_empty()).collect();
        let mut o = Json::obj();
        for w in words {
            let sign = SIGNS.iter().find(|s| w.ends_with(**s) && w.len() > s.len()).ok_or_else(|| w.to_string())?;
            o = o.with(&w[..w.len() - sign.len()], Json::Str(sign.to_string()));
        }
        Ok(o)
    }

    fn has_images_in(&self, si: usize) -> bool {
        self.session.images.link(&self.session.sample(si).name).is_some()
    }

    fn has_images(&self) -> bool {
        (0..self.session.samples().len()).any(|i| self.has_images_in(i))
    }

    // ---- the fields -------------------------------------------------------------------------------------------

    fn field(ui: &mut egui::Ui, label: &str, add: impl FnOnce(&mut egui::Ui)) {
        ui.horizontal(|ui| {
            let wide = ui.data(|d| d.get_temp(egui::Id::new(super::sheet_more::LABEL_WIDTH))).unwrap_or(92.0f32);
            ui.allocate_ui_with_layout(Vec2::new(wide, 20.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.set_min_width(wide);
                ui.label(RichText::new(label).color(theme::muted()));
            });
            add(ui);
        });
    }

    fn drag(ui: &mut egui::Ui, s: &mut Sheet, label: &str, key: &'static str, range: std::ops::RangeInclusive<f64>, decimals: usize, suffix: &str, tip: &str) {
        let v = s.num.entry(key).or_insert(*range.start());
        Self::field(ui, label, |ui| {
            let step = if decimals == 0 { 1.0 } else { 10f64.powi(-(decimals as i32)) };
            ui.add(egui::DragValue::new(v).range(range).speed(step).max_decimals(decimals).suffix(suffix)).on_hover_text(tip);
        });
    }

    /// One of a few answers, kept as text under `key` ("" first where the file decides).
    fn choice(ui: &mut egui::Ui, s: &mut Sheet, label: &str, key: &'static str, options: &[(String, String)]) {
        let was = s.t(key).to_string();
        let mut cur = was.clone();
        Self::field(ui, label, |ui| {
            let shown = options.iter().find(|o| o.0 == cur).map_or("Choose…", |o| o.1.as_str());
            theme::combo(("sheet_choice", key)).width(220.0).truncate().selected_text(shown).show_ui(ui, |ui| {
                for (v, t) in options {
                    ui.selectable_value(&mut cur, v.clone(), t);
                }
            });
        });
        // only a change is written: looking at the choices must not make the answer look old
        if cur != was {
            s.txt.insert(key, cur);
        }
    }

    fn tick_box(ui: &mut egui::Ui, s: &mut Sheet, key: &'static str, label: &str, tip: &str) {
        let mut on = s.on.contains(key);
        if ui.checkbox(&mut on, label).on_hover_text(tip).changed() {
            if on { s.on.insert(key) } else { s.on.remove(key) };
        }
    }

    pub(super) fn sheet_sample(&mut self, ui: &mut egui::Ui, id: &str, label: &str, cur: &mut usize) {
        let names = theme::distinct_names(&self.session.samples().iter().map(|s| s.name.clone()).collect::<Vec<_>>());
        Self::field(ui, label, |ui| {
            theme::combo(("sheet_si", id)).width(300.0).truncate().selected_text(names.get(*cur).cloned().unwrap_or_default()).show_ui(ui, |ui| {
                // each with its share of the population the window is about: an odd sample shows before it is chosen
                let shares = self.sample_shares(&ui.ctx().clone());
                let most = shares.iter().filter_map(|s| s.0).fold(0.0, f64::max);
                for (i, n) in names.iter().enumerate() {
                    ui.horizontal(|ui| {
                        if ui.selectable_label(*cur == i, n).clicked() {
                            *cur = i;
                            ui.close_menu();
                        }
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| super::tells::share_bar(ui, shares[i].0, shares[i].1, most));
                    });
                }
            });
        });
    }

    /// A population of a sample, each with its number of events.
    pub(super) fn sheet_pop(&mut self, ui: &mut egui::Ui, id: &str, label: &str, si: usize, cur: &mut Vec<String>) {
        let paths = self.paths_of(si);
        let n = self.count_at(si, cur);
        let shown = |p: &[String]| p.last().cloned().unwrap_or_else(|| "All Events".into());
        Self::field(ui, label, |ui| {
            theme::combo(("sheet_pop", id)).width(300.0).truncate().selected_text(shown(cur)).show_ui(ui, |ui| {
                for p in paths {
                    let k = self.count_at(si, &p).unwrap_or(0);
                    ui.horizontal(|ui| {
                        ui.add_space(12.0 * p.len() as f32);
                        if ui.selectable_label(*cur == p, shown(&p)).on_hover_text(if p.is_empty() { "All Events".into() } else { p.join(" ▸ ") }).clicked() {
                            *cur = p.clone();
                            ui.close_menu();
                        }
                        ui.label(RichText::new(super::shell::thousands(k)).size(11.0).color(theme::muted()));
                    });
                }
            });
            if let Some(n) = n {
                ui.label(RichText::new(format!("{} events", super::shell::thousands(n))).size(12.0).color(theme::muted()));
            }
        });
    }

    fn sheet_chan(&mut self, ui: &mut egui::Ui, id: &str, label: &str, si: usize, path: &[String], cur: &mut String) {
        let m = self.param_menu(si);
        let shape = if cur.is_empty() { vec![] } else { self.shapes(&ui.ctx().clone(), &[si], path, cur) };
        Self::field(ui, label, |ui| {
            theme::combo(("sheet_ch", id)).width(200.0).truncate().selected_text(self.session.channel_label(cur)).show_ui(ui, |ui| {
                let q = theme::param_search(ui, ("sheet_ch_q", id), m.channels.len(), true);
                for (c, l) in m.channels.iter().zip(&m.labels) {
                    if theme::param_matches(&q, &[c.as_str(), l.as_str()]) {
                        ui.selectable_value(cur, c.clone(), l);
                    }
                }
            });
            let (r, _) = ui.allocate_exact_size(Vec2::new(90.0, 20.0), Sense::hover());
            super::glance::draw_shapes(ui.painter(), r.shrink2(Vec2::new(2.0, 1.0)), &shape, theme::text());
        });
    }

    /// The markers, each with its curve inside the population: a flat or single-humped one is seen before it is ticked.
    fn sheet_marks(&mut self, ui: &mut egui::Ui, id: &str, label: &str, si: usize, path: &[String], marks: &mut [(String, bool)]) {
        let on = marks.iter().filter(|m| m.1).count();
        ui.horizontal(|ui| {
            ui.label(RichText::new(label).strong());
            ui.label(RichText::new(format!("{on} of {}", marks.len())).size(12.0).color(theme::muted()));
            if ui.small_button("All").clicked() {
                marks.iter_mut().for_each(|m| m.1 = true);
            }
            if ui.small_button("None").clicked() {
                marks.iter_mut().for_each(|m| m.1 = false);
            }
        });
        let ctx = ui.ctx().clone();
        egui::ScrollArea::vertical().id_salt(("sheet_marks", id)).max_height(172.0).auto_shrink([false, true]).show(ui, |ui| {
            let wide = (ui.available_width() - 14.0) / 2.0;
            for pair in marks.chunks_mut(2) {
                ui.horizontal(|ui| {
                    for (c, on) in pair {
                        let (row, _) = ui.allocate_exact_size(Vec2::new(wide - 4.0, 22.0), Sense::hover());
                        let curve = Rect::from_min_max(Pos2::new(row.right() - 74.0, row.top() + 3.0), Pos2::new(row.right() - 6.0, row.bottom() - 3.0));
                        let mut left = ui.new_child(egui::UiBuilder::new().id_salt(("mk", c.as_str())).max_rect(Rect::from_min_max(row.min, Pos2::new(curve.left() - 4.0, row.bottom()))).layout(egui::Layout::left_to_right(egui::Align::Center)));
                        left.set_clip_rect(left.max_rect().intersect(ui.clip_rect()));
                        left.checkbox(on, self.session.channel_label(c)).on_hover_text(c.as_str());
                        if ui.is_rect_visible(row) {
                            let s = self.shapes(&ctx, &[si], path, c);
                            super::glance::draw_shapes(ui.painter(), curve, &s, if *on { theme::text() } else { theme::muted().gamma_multiply(0.6) });
                        }
                    }
                });
            }
        });
        ui.add_space(4.0);
    }

    fn sheet_samples(&self, ui: &mut egui::Ui, id: &str, label: &str, on: &mut [bool], leave: Option<usize>) {
        let names = theme::distinct_names(&self.session.samples().iter().map(|s| s.name.clone()).collect::<Vec<_>>());
        ui.horizontal(|ui| {
            ui.label(RichText::new(label).strong());
            ui.label(RichText::new(format!("{} of {}", (0..on.len()).filter(|&i| on[i] && Some(i) != leave).count(), on.len() - leave.is_some() as usize)).size(12.0).color(theme::muted()));
            if ui.small_button("All").clicked() {
                on.iter_mut().for_each(|x| *x = true);
            }
            if ui.small_button("None").clicked() {
                on.iter_mut().for_each(|x| *x = false);
            }
        });
        egui::ScrollArea::vertical().id_salt(("sheet_samples", id)).max_height(120.0).auto_shrink([false, true]).show(ui, |ui| {
            let font = egui::TextStyle::Body.resolve(ui.style());
            for (i, n) in names.iter().enumerate().filter(|(i, _)| Some(*i) != leave) {
                let shown = theme::elide_middle(ui, n, &font, ui.available_width() - 40.0);
                ui.checkbox(&mut on[i], shown).on_hover_text(&self.session.sample(i).name);
            }
        });
        ui.add_space(4.0);
    }

    fn sheet_group(&self, ui: &mut egui::Ui, id: &str, label: &str, cur: &mut String) {
        Self::field(ui, label, |ui| {
            theme::combo(("sheet_group", id)).width(220.0).selected_text(if cur.is_empty() { "none yet" } else { cur.as_str() }).show_ui(ui, |ui| {
                for g in &self.session.groups {
                    ui.selectable_value(cur, g.name.clone(), &g.name);
                }
            });
            if !cur.is_empty() {
                ui.label(RichText::new(super::shared::plural(self.session.member_indices(cur).len(), "sample", "samples")).size(12.0).color(theme::muted()));
            }
        });
    }

    fn sheet_text(ui: &mut egui::Ui, s: &mut Sheet, label: &str, key: &'static str, hint: &str) {
        let t = s.txt.entry(key).or_default();
        Self::field(ui, label, |ui| {
            ui.add(egui::TextEdit::singleline(t).hint_text(RichText::new(hint).color(theme::muted())).desired_width(300.0));
        });
    }

    fn sheet_file(ui: &mut egui::Ui, s: &mut Sheet, label: &str, key: &'static str, what: &str, ext: &[&str]) {
        Self::field(ui, label, |ui| {
            if ui.button("Choose…").clicked() {
                let got = if ext.is_empty() { rfd::FileDialog::new().pick_folder().map(|p| p.display().to_string()) } else { pick_file(what, ext) };
                if let Some(p) = got {
                    s.txt.insert(key, p);
                }
            }
            let p = s.t(key).to_string();
            if p.is_empty() {
                ui.label(RichText::new(what).size(12.0).color(theme::muted()));
            } else {
                let name = std::path::Path::new(&p).file_name().map_or(p.clone(), |n| n.to_string_lossy().into_owned());
                ui.label(name).on_hover_text(&p);
                if ui.small_button("Clear").clicked() {
                    s.txt.remove(key);
                }
            }
        });
    }

    /// Populations to tick, each with its number of events.
    fn sheet_pops(&mut self, ui: &mut egui::Ui, id: &str, label: &str, si: usize, on: &mut Vec<Vec<String>>) {
        ui.label(RichText::new(label).strong());
        egui::ScrollArea::vertical().id_salt(("sheet_pops", id)).max_height(150.0).auto_shrink([false, true]).show(ui, |ui| {
            for p in self.paths_of(si).into_iter().filter(|p| !p.is_empty()) {
                let k = self.count_at(si, &p).unwrap_or(0);
                ui.horizontal(|ui| {
                    ui.add_space(14.0 * (p.len() - 1) as f32);
                    let mut t = on.contains(&p);
                    if ui.checkbox(&mut t, p.last().map_or("", |x| x)).on_hover_text(p.join(" ▸ ")).changed() {
                        if t { on.push(p.clone()) } else { on.retain(|q| *q != p) }
                    }
                    ui.label(RichText::new(super::shell::thousands(k)).size(11.0).color(theme::muted()));
                });
            }
        });
        ui.add_space(4.0);
    }

    /// Cell types written as they are spoken of: a name and "CD4+ CD25+ CD127-". A tree node also names its parent.
    fn sheet_types(ui: &mut egui::Ui, s: &mut Sheet, tree: bool) {
        let names: Vec<String> = s.rows.iter().map(|r| r[0].trim().to_string()).collect();
        let mut drop = None;
        egui::Grid::new("sheet_types").num_columns(if tree { 4 } else { 3 }).spacing([8.0, 6.0]).show(ui, |ui| {
            ui.label(RichText::new("Cells").size(12.0).color(theme::muted()));
            if tree {
                ui.label(RichText::new("inside").size(12.0).color(theme::muted()));
            }
            ui.label(RichText::new("carry").size(12.0).color(theme::muted()));
            ui.end_row();
            for (i, r) in s.rows.iter_mut().enumerate() {
                ui.add_sized([118.0, 22.0], egui::TextEdit::singleline(&mut r[0]).hint_text(RichText::new("Treg").color(theme::muted())));
                if tree {
                    theme::combo(("sheet_in", i)).width(100.0).selected_text(if r[1].is_empty() { "all clusters" } else { r[1].as_str() }).show_ui(ui, |ui| {
                        ui.selectable_value(&mut r[1], String::new(), "all clusters");
                        for n in names[..i].iter().filter(|n| !n.is_empty()) {
                            ui.selectable_value(&mut r[1], n.clone(), n);
                        }
                    });
                }
                ui.add_sized([if tree { 190.0 } else { 290.0 }, 22.0], egui::TextEdit::singleline(&mut r[2]).hint_text(RichText::new(LIKE).color(theme::muted())));
                if super::icons::close_button(ui, "Take this row away").clicked() {
                    drop = Some(i);
                }
                ui.end_row();
            }
        });
        if let Some(i) = drop {
            s.rows.remove(i);
        }
        if ui.button(if tree { "Add a branch" } else { "Add a cell type" }).clicked() || s.rows.is_empty() {
            s.rows.push(Default::default());
        }
        ui.add_space(4.0);
    }

    pub(super) fn sheet_form(&mut self, ui: &mut egui::Ui, w: Work, s: &mut Sheet) {
        let si = s.sample;
        let path = s.pop.clone();
        match w {
            Work::Full(_) => {}
            Work::Formula => self.formula_form(ui, s),
            Work::ImageFeatures => {
                self.sheet_pop(ui, "p", "Cells", si, &mut s.pop);
                let names = self.session.images.link(&self.session.sample(si).name).map(|l| l.channel_names.clone()).unwrap_or_default();
                let cur = s.txt.entry("dark").or_default();
                Self::field(ui, "Dark cells in", |ui| {
                    theme::combo("sheet_dark").width(200.0).selected_text(if cur.is_empty() { "no image channel" } else { cur.as_str() }).show_ui(ui, |ui| {
                        ui.selectable_value(cur, String::new(), "no image channel");
                        for n in names {
                            ui.selectable_value(cur, n.clone(), n);
                        }
                    });
                });
                Self::tick_box(ui, s, "texture", "Texture as well (slower)", "Haralick texture and Zernike moments");
            }
            Work::TrainImages => {
                Self::sheet_text(ui, s, "Name", "name", "classifier 1");
                self.sheet_sample(ui, "s", "Sample", &mut s.sample);
                self.sheet_pops(ui, "cls", "Cells to tell apart", si, &mut s.pops);
                Self::tick_box(ui, s, "all", "Use these populations in every sample", "Cells from several samples teach it what stays the same between samples");
                let mut deep = s.on.contains("deep");
                Self::field(ui, "Learns from", |ui| {
                    ui.radio_value(&mut deep, false, "measured features").on_hover_text("A random forest on area, shape, intensity and texture. Kept for this session.");
                    ui.radio_value(&mut deep, true, "the pictures").on_hover_text("A neural network on the pixels. Slower; it can be saved to a file.");
                });
                if deep { s.on.insert("deep") } else { s.on.remove("deep") };
                if deep {
                    Self::drag(ui, s, "Passes", "epochs", 1.0..=200.0, 0, "", "How many times it goes through the images");
                }
            }
            Work::ClassifyImages => {
                let models = self.image_models();
                let cur = s.txt.entry("model").or_default();
                Self::field(ui, "Classifier", |ui| {
                    theme::combo("sheet_model").width(220.0).selected_text(if cur.is_empty() { "none yet" } else { cur.as_str() }).show_ui(ui, |ui| {
                        for m in &models {
                            ui.selectable_value(cur, m.clone(), m);
                        }
                    });
                    if ui.button("Load…").on_hover_text("A classifier saved earlier (.sfdeep)").clicked() {
                        if let Some(p) = pick_file("Image classifier", &["sfdeep"]) {
                            let before = self.image_models();
                            let out = self.run_as_user("load_image_classifier", &Json::obj().with("path", Json::Str(p)));
                            if out.is_error {
                                self.fail(out.text);
                            } else if let Some(m) = self.image_models().into_iter().find(|m| !before.contains(m)) {
                                *cur = m;
                            }
                        }
                    }
                    let deep = self.session.images.deep_models.contains_key(cur.as_str());
                    if ui.add_enabled(deep, egui::Button::new("Save…")).on_disabled_hover_text("Classifiers trained on the pictures can be saved. The others last for this session.").clicked() {
                        if let Some(p) = rfd::FileDialog::new().add_filter("Image classifier", &["sfdeep"]).set_file_name(format!("{cur}.sfdeep")).save_file() {
                            let out = self.run_as_user("save_image_classifier", &Json::obj().with("model", Json::Str(cur.clone())).with("path", Json::Str(p.display().to_string())).with("overwrite", Json::Bool(true)));
                            if out.is_error {
                                self.fail(out.text);
                            }
                        }
                    }
                });
                self.sheet_sample(ui, "s", "Sample", &mut s.sample);
                self.sheet_pop(ui, "p", "Cells", si, &mut s.pop);
                Self::drag(ui, s, "At least sure", "sure", 0.0..=0.99, 2, "", "Cells whose best class is less likely than this go to one population of their own. 0 always takes the likeliest class.");
            }
            Work::SimilarCells => {
                if let Some(p) = self.img.picked {
                    s.event = Some(p);
                    s.sample = p.0;
                }
                match s.event {
                    Some((i, row)) => Self::field(ui, "Like", |ui| {
                        ui.label(format!("event {row} of {}", self.short_sample(i)));
                        ui.label(RichText::new("click another image to change it").size(12.0).color(theme::muted()));
                    }),
                    None => theme::caption(ui, "Click a cell in the Image Wall."),
                }
                self.sheet_pop(ui, "p", "Look in", si, &mut s.pop);
                Self::drag(ui, s, "How many", "k", 1.0..=500.0, 0, " cells", "The nearest cells, the closest first");
                let deep: Vec<String> = self.session.images.deep_models.keys().cloned().collect();
                if !deep.is_empty() {
                    let cur = s.txt.entry("model").or_default();
                    Self::field(ui, "Alike by", |ui| {
                        theme::combo("sheet_like").width(220.0).selected_text(if cur.is_empty() { "measured features" } else { cur.as_str() }).show_ui(ui, |ui| {
                            ui.selectable_value(cur, String::new(), "measured features");
                            for m in &deep {
                                ui.selectable_value(cur, m.clone(), format!("what {m} learned"));
                            }
                        });
                    });
                }
            }
            Work::NameCells => {
                self.sheet_pop(ui, "p", "Cells", si, &mut s.pop);
                if s.t("path").is_empty() {
                    Self::sheet_types(ui, s, false);
                }
                Self::sheet_file(ui, s, "Or a table", "path", "one row per cell type, one column per marker", &["csv", "tsv", "txt"]);
                self.sheet_samples(ui, "s", "Samples", &mut s.samples, None);
                Self::tick_box(ui, s, "pooled", "The same cuts in every sample", "Finds the cuts on all the samples' cells together instead of sample by sample");
                Self::tick_box(ui, s, "neighbours", "Name undecided cells from their neighbours", "A cell that fits no type takes the commonest type among its 20 nearest named cells");
            }
            Work::ClusterTree => {
                Self::sheet_types(ui, s, true);
                Self::tick_box(ui, s, "groups", "Compare two sample groups in each branch", "The share of each branch, group against group");
                if s.on.contains("groups") {
                    let [a, b] = &mut s.groups;
                    self.sheet_group(ui, "a", "Reference", a);
                    self.sheet_group(ui, "b", "Compared", b);
                }
            }
            Work::Refine => {
                self.sheet_pop(ui, "p", "Gate", si, &mut s.pop);
                self.sheet_marks(ui, "m", "Judge the cells on", si, &path[..path.len().saturating_sub(1)], &mut s.marks);
                Self::drag(ui, s, "Cell groups", "k", 10.0..=500.0, 0, "", "How finely the parent population is divided. More groups follow a gate's shape more closely.");
                Self::tick_box(ui, s, "all", "In every sample", "Otherwise only in this one");
            }
            Work::MoveEdges => {
                self.sheet_sample(ui, "s", "Drawn on", &mut s.sample);
                self.sheet_pop(ui, "p", "Gate", si, &mut s.pop);
                theme::caption(ui, "For interval and rectangle gates.");
                self.sheet_samples(ui, "to", "Move it to", &mut s.samples, Some(si));
            }
            Work::Candidates => {
                self.sheet_sample(ui, "s", "Sample", &mut s.sample);
                self.sheet_pops(ui, "c", "Gates drawn for the same cells", si, &mut s.pops);
            }
            Work::Sorter => {
                self.sheet_pop(ui, "p", "Find again", si, &mut s.pop);
                Self::drag(ui, s, "At most", "gates", 1.0..=10.0, 0, " gates", "A sorter takes only a few");
                let b = s.num.entry("beta").or_insert(1.0);
                Self::field(ui, "Prefer", |ui| {
                    ui.radio_value(b, 0.5, "purity").on_hover_text("Fewer other cells in the tube");
                    ui.radio_value(b, 1.0, "both alike");
                    ui.radio_value(b, 2.0, "yield").on_hover_text("Fewer wanted cells lost");
                });
                Self::tick_box(ui, s, "polygon", "Polygons instead of rectangles", "Check that your sorter accepts them");
                self.sheet_marks(ui, "m", "Only on these channels (none ticked: any)", si, &path[..path.len().saturating_sub(1)], &mut s.marks);
            }
            Work::Rare => {
                self.sheet_pop(ui, "p", "Look in", si, &mut s.pop);
                self.sheet_marks(ui, "m", "By these markers", si, &path, &mut s.marks);
                Self::drag(ui, s, "Rare is below", "below", 0.001..=20.0, 3, " %", "Of the cells looked at");
                let most = s.extra.get("max_events").and_then(Json::as_f64).unwrap_or(20_000.0);
                if let Some(t) = self.tell_rare(&ui.ctx().clone(), si, &s.pop, most, s.n("below"), s.n("least")) {
                    super::tells::show(ui, &t, 100.0);
                }
                Self::drag(ui, s, "At least", "least", 3.0..=1000.0, 0, " cells", "A smaller group is not reported");
                Self::drag(ui, s, "Compared with", "k", 5.0..=100.0, 0, " nearest cells", "Fewer finds smaller groups, and more that are chance");
            }
            Work::Together => {
                self.sheet_pop(ui, "p", "Cells", si, &mut s.pop);
                self.sheet_marks(ui, "m", "Markers", si, &path, &mut s.marks);
            }
            Work::MatchSamples => {
                self.sheet_pop(ui, "p", "Cells", si, &mut s.pop);
                self.sheet_marks(ui, "m", "Markers", si, &path, &mut s.marks);
                self.sheet_samples(ui, "s", "Samples", &mut s.samples, None);
            }
            Work::MarkerPaths | Work::EveryPopulation => {
                let [a, b] = &mut s.groups;
                self.sheet_group(ui, "a", "Reference", a);
                self.sheet_group(ui, "b", "Compared", b);
                if self.session.groups.len() < 2 && ui.button("Make sample groups…").clicked() {
                    self.open_group_manager(crate::session::ALL_SAMPLES);
                }
                if w == Work::MarkerPaths {
                    self.sheet_pop(ui, "p", "Inside", si, &mut s.pop);
                    self.sheet_marks(ui, "m", "Markers", si, &path, &mut s.marks);
                    Self::drag(ui, s, "At most", "depth", 1.0..=6.0, 0, " markers together", "Longer combinations take longer and hold fewer cells");
                } else {
                    let sizes: Vec<usize> = s.groups.iter().map(|g| self.session.member_indices(g).len()).collect();
                    let cur = s.txt.entry("test").or_insert_with(|| "rank".into());
                    Self::field(ui, "Test", |ui| {
                        ui.radio_value(cur, "rank".into(), "by ranks").on_hover_text("Mann-Whitney; Wilcoxon when paired");
                        ui.radio_value(cur, "parametric".into(), "by means").on_hover_text("Welch t; paired t when paired");
                    });
                    if cur == "rank" {
                        let below = s.extra.get("alpha").and_then(Json::as_f64).unwrap_or(0.05);
                        if let Some(t) = self.tell_ranks(&sizes, s.on.contains("paired"), below) {
                            super::tells::show(ui, &t, 100.0);
                        }
                    }
                    let cur = s.txt.entry("adjust").or_insert_with(|| "bh".into());
                    let all = [("bh", "Benjamini-Hochberg"), ("by", "Benjamini-Yekutieli"), ("holm", "Holm"), ("bonferroni", "Bonferroni"), ("none", "none")];
                    Self::field(ui, "Correction", |ui| {
                        theme::combo("sheet_adj").width(200.0).selected_text(all.iter().find(|x| x.0 == cur).map_or("", |x| x.1)).show_ui(ui, |ui| {
                            for (k, l) in all {
                                ui.selectable_value(cur, k.to_string(), l);
                            }
                        });
                    });
                    Self::tick_box(ui, s, "paired", "Paired samples, in the order of the groups", "The first sample of one group belongs with the first of the other");
                }
            }
            Work::Trajectory => {
                self.sheet_pop(ui, "p", "Cells", si, &mut s.pop);
                self.sheet_marks(ui, "m", "Markers that change", si, &path, &mut s.marks);
                let mut by = s.on.contains("marker");
                Self::field(ui, "Starts at", |ui| {
                    ui.radio_value(&mut by, false, "a population");
                    ui.radio_value(&mut by, true, "one end of a marker");
                });
                if by { s.on.insert("marker") } else { s.on.remove("marker") };
                if by {
                    self.sheet_chan(ui, "root", "Marker", si, &path, &mut s.chan);
                    let mut high = s.on.contains("high");
                    Self::field(ui, "Which end", |ui| {
                        ui.radio_value(&mut high, false, "low");
                        ui.radio_value(&mut high, true, "high");
                    });
                    if high { s.on.insert("high") } else { s.on.remove("high") };
                } else {
                    self.sheet_pop(ui, "p2", "Population", si, &mut s.pop2);
                }
                Self::drag(ui, s, "Cut into", "stages", 2.0..=10.0, 0, " stages", "Each stage holds the same number of cells");
            }
            Work::Beads => self.bead_form(ui, s),
            Work::Wells => {
                self.sheet_sample(ui, "s", "Sorted file", &mut s.sample);
                self.sheet_pop(ui, "p", "Cells", si, &mut s.pop);
                Self::tick_box(ui, s, "colour", "Colour the wells by a marker", "Otherwise by the number of cells in each");
                if s.on.contains("colour") {
                    self.sheet_chan(ui, "c", "Marker", si, &path, &mut s.chan);
                }
                egui::CollapsingHeader::new("If the plate looks turned or shifted").id_salt("wells_fix").default_open(["where", "order", "base", "plate"].iter().any(|k| !s.t(k).is_empty())).show(ui, |ui| {
                    let own = |v: &[(&str, &str)]| v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<Vec<_>>();
                    Self::choice(ui, s, "Wells from", "where", &own(&[("", "The sorter's own record"), ("one", "A channel with the well number"), ("two", "A row and a column channel")]));
                    let smp = self.session.sample(si);
                    let chans: Vec<_> = smp.channels[..smp.n_base].iter().map(|c| (c.clone(), self.session.channel_label(c))).collect();
                    match s.t("where").to_string().as_str() {
                        "one" => Self::choice(ui, s, "Well", "well_parameter", &chans),
                        "two" => {
                            Self::choice(ui, s, "Row", "row_parameter", &chans);
                            Self::choice(ui, s, "Column", "column_parameter", &chans);
                        }
                        _ => Self::choice(ui, s, "Written as", "order", &own(&[("", "As the file fits best"), ("row_column", "Row, then column"), ("column_row", "Column, then row")])),
                    }
                    Self::choice(ui, s, "Well A1 is", "base", &own(&[("", "As the file fits best"), ("0", "Counted from 0"), ("1", "Counted from 1")]));
                    Self::choice(ui, s, "Plate", "plate", &own(&[("", "As the file says"), ("6", "6 wells"), ("12", "12 wells"), ("24", "24 wells"), ("48", "48 wells"), ("96", "96 wells"), ("384", "384 wells"), ("1536", "1536 wells")]));
                });
            }
            Work::Certificate => {}
            Work::CheckCertificate => {
                Self::sheet_file(ui, s, "Certificate", "path", "a .json file", &["json"]);
                Self::sheet_file(ui, s, "FCS files in", "folder", "where the certificate says", &[]);
            }
            Work::Replay => {
                Self::sheet_file(ui, s, "Earlier work", "path", "a saved Analysis Log or workspace", &["md", "txt", "sfw"]);
                let n = self.session.samples().len();
                theme::caption(ui, format!("Runs on the {} open now, in this order. Steps an agent or a sheet took are repeated; gates drawn by hand come from the workspace or a template.", super::shared::plural(n, "sample", "samples")));
                Self::tick_box(ui, s, "on", "Go on after a step that fails", "Otherwise it stops there");
                Self::tick_box(ui, s, "reads", "Compare the numbers it read as well", "Also repeats the steps that only looked at the data, and says where an answer differs");
            }
            Work::VirtualFmo => {
                self.sheet_sample(ui, "s", "Stained tube", &mut s.sample);
                self.sheet_pop(ui, "p", "Cells", si, &mut s.pop);
                self.sheet_chan(ui, "c", "Marker", si, &path, &mut s.chan);
                Self::drag(ui, s, "Cut at", "pct", 50.0..=99.99, 2, "th percentile of the negatives", "Higher calls fewer cells positive");
            }
            Work::AgainstControl => {
                let mut c = (s.n("control") as usize).min(self.session.samples().len().saturating_sub(1));
                self.sheet_sample(ui, "ctl", "Control tube", &mut c);
                s.num.insert("control", c as f64);
                self.sheet_pop(ui, "p", "Cells", si, &mut s.pop);
                self.sheet_chan(ui, "c", "Marker", si, &path, &mut s.chan);
                self.sheet_samples(ui, "s", "Samples", &mut s.samples, Some(c));
            }
            Work::PooledCut => {
                self.sheet_group(ui, "g", "Control tubes", &mut s.groups[0]);
                if self.session.groups.is_empty() && ui.button("Make a sample group…").clicked() {
                    self.open_group_manager(crate::session::ALL_SAMPLES);
                }
                self.sheet_pop(ui, "p", "Cells", si, &mut s.pop);
                self.sheet_chan(ui, "c", "Marker", si, &path, &mut s.chan);
                Self::drag(ui, s, "Cut at", "pct", 50.0..=99.99, 2, "th percentile", "Of the pooled control cells");
                let tubes = self.session.member_indices(&s.groups[0]);
                if s.extra.get("strata").and_then(Json::as_arr).is_some_and(|a| !a.is_empty()) {
                    theme::caption(ui, "Each group gets a cut from its own controls.");
                } else if !tubes.is_empty() && !s.chan.is_empty() {
                    let stained = (0..self.session.samples().len()).find(|i| !tubes.contains(i));
                    if let Some(t) = self.tell_percentile(&ui.ctx().clone(), &tubes, &s.pop, stained, &s.pop, &s.chan, s.n("pct"), 100) {
                        super::tells::show(ui, &t, 100.0);
                    }
                }
            }
            Work::HowMany => {
                Self::drag(ui, s, "Population is", "freq", 0.0001..=100.0, 4, " % of its parent", "What you expect to find");
                Self::drag(ui, s, "Parent is", "parent", 0.01..=100.0, 2, " % of all events", "100 when it is counted against everything recorded");
                Self::drag(ui, s, "Counted to", "cv", 0.5..=50.0, 1, " % CV", "The smaller, the more events. 5 % needs 400 cells of the population.");
                Self::drag(ui, s, "Speed", "rate", 100.0..=200_000.0, 0, " events per second", "Of your cytometer");
            }
            Work::FromFile => {
                let has: Vec<bool> = (0..s.samples.len()).map(|i| self.session.sample(i).acquisition_matrix().is_some()).collect();
                theme::caption(ui, format!("{} of {} carry their own matrix.", has.iter().filter(|x| **x).count(), super::shared::plural(has.len(), "file", "files")));
                self.sheet_samples(ui, "s", "Files", &mut s.samples, None);
            }
            Work::Spill => {
                self.sheet_chan(ui, "c", "Dye seen in", si, &path, &mut s.chan);
                self.sheet_pop(ui, "p", "Cells", si, &mut s.pop);
                self.pair_form(ui, &mut s.pairs);
            }
            Work::References => self.sheet_pop(ui, "p", "Cells", si, &mut s.pop),
            Work::Edges => {
                self.sheet_pop(ui, "p", "Cells", si, &mut s.pop);
                self.sheet_chan(ui, "c", "Axis", si, &path, &mut s.chan);
                self.sheet_samples(ui, "s", "Samples", &mut s.samples, None);
            }
            Work::Scales => Self::rule_form(ui, s),
            Work::Channels => self.sheet_sample(ui, "s", "File", &mut s.sample),
        }
    }

    fn formula_form(&mut self, ui: &mut egui::Ui, s: &mut Sheet) {
        let id = egui::Id::new("sheet_formula");
        let t = s.txt.entry("expr").or_default();
        Self::field(ui, "Formula", |ui| {
            ui.add(egui::TextEdit::singleline(t).id(id).hint_text(RichText::new("[CD4] / [CD8]").color(theme::muted())).desired_width(380.0));
        });
        // a channel goes in where the text cursor is
        let mut put = |ui: &egui::Ui, word: &str, back: usize| {
            let mut st = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
            let len = t.chars().count();
            let at = st.cursor.char_range().map_or(len, |r| r.primary.index.min(len));
            let b = t.char_indices().nth(at).map_or(t.len(), |x| x.0);
            t.insert_str(b, word);
            let c = egui::text::CCursor::new(at + word.chars().count() - back);
            st.cursor.set_char_range(Some(egui::text::CCursorRange::one(c)));
            st.store(ui.ctx(), id);
            ui.memory_mut(|m| m.request_focus(id));
        };
        ui.horizontal_wrapped(|ui| {
            for (show, word, back) in [("+", " + ", 0), ("−", " - ", 0), ("×", " * ", 0), ("÷", " / ", 0), ("log10", "log10()", 1), ("asinh", "asinh(, 150)", 6), ("sqrt", "sqrt()", 1), ("min", "min(, )", 3), ("max", "max(, )", 3)] {
                if ui.small_button(show).clicked() {
                    put(ui, word, back);
                }
            }
        });
        let m = self.param_menu(s.sample);
        egui::ScrollArea::vertical().id_salt("sheet_fx").max_height(110.0).auto_shrink([false, true]).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                for (c, l) in m.channels.iter().zip(&m.labels) {
                    let word = self.session.marker(c).unwrap_or_else(|| c.clone());
                    if ui.small_button(l).clicked() {
                        put(ui, &format!("[{word}]"), 0);
                    }
                }
            });
        });
        ui.add_space(4.0);
        Self::sheet_text(ui, s, "Name", "name", "CD4 to CD8");
        let have: Vec<(String, String)> = self.session.formulas.iter().map(|f| (f.channel(), f.expression.clone())).collect();
        if !have.is_empty() {
            theme::section(ui, "Made so far");
        }
        for (c, e) in have {
            ui.horizontal(|ui| {
                ui.label(&c);
                ui.label(RichText::new(&e).color(theme::muted()));
                if ui.small_button("Remove").on_hover_text("From every sample. A gate drawn on it then holds nothing.").clicked() {
                    let out = self.run_as_user("create_formula_channel", &Json::obj().with("name", Json::Str(c.clone())).with("remove", Json::Bool(true)));
                    if out.is_error {
                        self.fail(out.text);
                    }
                }
            });
        }
    }

    fn bead_form(&mut self, ui: &mut egui::Ui, s: &mut Sheet) {
        let si = s.sample;
        self.sheet_chan(ui, "c", "Reporter", si, &[], &mut s.chan);
        self.sheet_pops(ui, "an", "Analytes: one gated bead population each", si, &mut s.pops);
        Self::sheet_text(ui, s, "Unit", "unit", "pg/mL");
        Self::tick_box(ui, s, "5pl", "Asymmetric curve (5 parameters)", "Otherwise 4 parameters. The fifth needs more standards.");
        ui.label(RichText::new("Tubes").strong());
        theme::caption(ui, "Write a standard's concentration (0 for a blank). A tube left empty is read off the curve.");
        let names = theme::distinct_names(&self.session.samples().iter().map(|x| x.name.clone()).collect::<Vec<_>>());
        egui::ScrollArea::vertical().id_salt("sheet_tubes").max_height(190.0).auto_shrink([false, true]).show(ui, |ui| {
            egui::Grid::new("sheet_tubes_g").num_columns(3).striped(true).spacing([10.0, 4.0]).show(ui, |ui| {
                for h in ["Tube", "Standard", "Diluted by"] {
                    ui.label(RichText::new(h).size(12.0).color(theme::muted()));
                }
                ui.end_row();
                let font = FontId::proportional(12.5);
                for (i, t) in s.tubes.iter_mut().enumerate() {
                    ui.label(RichText::new(theme::elide_middle(ui, &names[i], &font, 240.0)).size(12.5)).on_hover_text(&self.session.sample(i).name);
                    ui.add_sized([84.0, 20.0], egui::TextEdit::singleline(&mut t[0]));
                    let std = !t[0].trim().is_empty();
                    ui.add_enabled_ui(!std, |ui| ui.add_sized([64.0, 20.0], egui::TextEdit::singleline(&mut t[1]).hint_text(RichText::new("1").color(theme::muted()))));
                    ui.end_row();
                }
            });
        });
    }

    fn pair_form(&mut self, ui: &mut egui::Ui, pairs: &mut Vec<Pair>) {
        let names = theme::distinct_names(&self.session.samples().iter().map(|x| x.name.clone()).collect::<Vec<_>>());
        ui.label(RichText::new("Tubes with the same cells").strong());
        let mut drop = None;
        egui::Grid::new("sheet_pairs").num_columns(3).spacing([8.0, 6.0]).show(ui, |ui| {
            ui.label(RichText::new("with the dye").size(12.0).color(theme::muted()));
            ui.label(RichText::new("without it").size(12.0).color(theme::muted()));
            ui.end_row();
            for (i, p) in pairs.iter_mut().enumerate() {
                for (k, v) in [(0, &mut p.0), (1, &mut p.1)] {
                    theme::combo(("sheet_pair", i, k)).width(200.0).truncate().selected_text(names.get(*v).cloned().unwrap_or_default()).show_ui(ui, |ui| {
                        for (j, n) in names.iter().enumerate() {
                            ui.selectable_value(v, j, n);
                        }
                    });
                }
                if super::icons::close_button(ui, "Take this pair away").clicked() {
                    drop = Some(i);
                }
                ui.end_row();
            }
        });
        if let Some(i) = drop {
            pairs.remove(i);
        }
        if ui.add_enabled(names.len() > 1, egui::Button::new("Add a pair")).clicked() {
            pairs.push((0, 1));
        }
        ui.add_space(4.0);
    }

    fn rule_form(ui: &mut egui::Ui, s: &mut Sheet) {
        let conds = [("contains", "name contains"), ("starts_with", "name starts with"), ("ends_with", "name ends with"), ("class", "is a")];
        let classes = [("scatter", "scatter"), ("time", "time"), ("sw_unmixed", "unmixed by software"), ("hw_unmixed", "unmixed by the instrument"), ("raw_detector", "raw detector"), ("fluorescence", "fluorescence"), ("imaging", "imaging"), ("derived", "derived")];
        let kinds = [("linear", "linear"), ("log", "log"), ("arcsinh", "arcsinh"), ("logicle", "logicle")];
        let get = |r: &Json, k: &str| r.get(k).and_then(Json::as_str).unwrap_or("").to_string();
        let mut drop = None;
        for (i, r) in s.rules.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("{}.", i + 1)).color(theme::muted()));
                let (mut cond, mut value) = (get(r, "condition"), get(r, "value"));
                let was = (cond.clone(), value.clone());
                theme::combo(("rule_c", i)).width(130.0).selected_text(conds.iter().find(|c| c.0 == cond).map_or(cond.clone(), |c| c.1.to_string())).show_ui(ui, |ui| {
                    for (k, l) in conds {
                        ui.selectable_value(&mut cond, k.to_string(), l);
                    }
                });
                if cond == "class" {
                    if !classes.iter().any(|c| c.0 == value) {
                        value = "fluorescence".into();
                    }
                    theme::combo(("rule_v", i)).width(130.0).selected_text(classes.iter().find(|c| c.0 == value).map_or("", |c| c.1)).show_ui(ui, |ui| {
                        for (k, l) in classes {
                            ui.selectable_value(&mut value, k.to_string(), l);
                        }
                    });
                } else {
                    ui.add(egui::TextEdit::singleline(&mut value).hint_text(RichText::new("FITC").color(theme::muted())).desired_width(124.0));
                }
                if (cond.as_str(), value.as_str()) != (was.0.as_str(), was.1.as_str()) {
                    *r = r.clone().with("condition", Json::Str(cond)).with("value", Json::Str(value));
                }
                ui.label("shown on");
                let t = r.get("transform").cloned().unwrap_or_else(Json::obj);
                let mut kind = get(&t, "kind");
                let old = kind.clone();
                theme::combo(("rule_k", i)).width(80.0).selected_text(&kind).show_ui(ui, |ui| {
                    for (k, l) in kinds {
                        ui.selectable_value(&mut kind, k.to_string(), l);
                    }
                });
                if kind != old {
                    let t = Json::obj().with("kind", Json::Str(kind.clone()));
                    *r = r.clone().with("transform", if kind == "arcsinh" { t.with("cofactor", Json::num(150.0)) } else { t });
                } else if kind == "arcsinh" {
                    let mut c = t.get("cofactor").and_then(Json::as_f64).unwrap_or(150.0);
                    if ui.add(egui::DragValue::new(&mut c).range(0.1..=100_000.0).speed(1.0)).on_hover_text("Cofactor").changed() {
                        *r = r.clone().with("transform", t.with("cofactor", Json::num(c)));
                    }
                }
                if super::icons::close_button(ui, "Take this rule away").clicked() {
                    drop = Some(i);
                }
            });
        }
        if let Some(i) = drop {
            s.rules.remove(i);
        }
        if ui.button("Add a rule").clicked() {
            s.rules.push(Json::obj().with("condition", Json::Str("class".into())).with("value", Json::Str("fluorescence".into())).with("transform", Json::obj().with("kind", Json::Str("logicle".into()))));
        }
    }

    // ---- pressing the button ----------------------------------------------------------------------------------

    /// The sheet's own button: most run their command; a few ask for a file first or run beside the window.
    pub(super) fn press_sheet(&mut self, w: Work) {
        match w {
            Work::Certificate => {
                let Some(p) = rfd::FileDialog::new().add_filter("Certificate", &["json"]).set_file_name("analysis certificate.json").save_file() else { return };
                if let Some(s) = self.sheets.kept.get_mut(&w) {
                    s.txt.insert("path", p.display().to_string());
                }
                self.run_sheet(w, &[]);
            }
            Work::Replay => {
                let Some((path, on, reads)) = self.sheets.kept.get(&w).map(|s| (s.t("path").to_string(), s.on.contains("on"), s.on.contains("reads"))) else { return };
                self.start_replay(&path, on, reads);
            }
            Work::TrainImages => {
                let deep = self.sheets.kept.get(&w).is_some_and(|s| s.on.contains("deep"));
                self.run_sheet(w, &[]);
                if let Some(s) = self.sheets.kept.get_mut(&w).filter(|_| deep) {
                    s.on.insert("started");
                }
            }
            _ => self.run_sheet(w, &[]),
        }
    }

    /// What stands beside the button: a job's progress, or a second thing to do with the same settings.
    pub(super) fn sheet_beside_run(&mut self, ui: &mut egui::Ui, w: Work, s: &mut Sheet) {
        match w {
            Work::Replay => {
                if let Some(at) = self.sheets.replaying.as_ref().map(|r| r.at.clone()) {
                    ui.add(egui::Spinner::new().size(14.0));
                    ui.label(at);
                    if ui.button("Stop").clicked() {
                        self.stop_replay();
                    }
                }
            }
            Work::TrainImages => {
                // the training runs beside the window from the moment the command has started it
                if self.session.images.deep_job.is_some() && s.on.remove("started") {
                    s.on.insert("training");
                }
                if let Some(l) = self.deep_job_label().filter(|_| s.on.contains("training")) {
                    ui.add(egui::Spinner::new().size(14.0));
                    ui.label(l);
                    if ui.button("Stop").on_hover_text("Keeps the best result so far").clicked() {
                        let _ = self.deep_cancel();
                    }
                }
            }
            Work::Full(_) if s.on.contains("job") => {
                ui.add(egui::Spinner::new().size(14.0));
                ui.label(self.disc.job_label().or_else(|| self.disc.cmp.job_label()).unwrap_or_default());
                if self.disc.is_busy() && ui.button("Stop").clicked() {
                    self.disc_stop();
                }
            }
            Work::Scales => {
                let ok = sf_core::scalerules::rules_from_json(&Json::Arr(s.rules.clone())).is_ok();
                let go = |app: &mut App, action: &str, s: &mut Sheet| {
                    let input = Json::obj().with("action", Json::Str(action.into())).with("rules", Json::Arr(s.rules.clone()));
                    let out = app.run_as_user("scale_rules", &input);
                    s.answer = Some(super::sheet::Answer { input: Json::Null, out, tex: None });
                };
                if ui.add_enabled(ok, egui::Button::new("Save the rules")).on_hover_text("For every workspace started from now on").clicked() {
                    go(self, "set", s);
                }
                let has = !self.session.samples().is_empty();
                if ui.add_enabled(ok && has, egui::Button::new("Use them here")).on_hover_text("In this workspace. Graphs already open keep their scale.").clicked() {
                    go(self, "apply", s);
                }
                if ui.add_enabled(!self.session.scale_defaults.is_empty(), egui::Button::new("Built-in scales again")).clicked() {
                    go(self, "clear", s);
                }
                if has {
                    // one channel's scale from its negative cells
                    ui.menu_button("Fit one channel's scale…", |ui| {
                        self.sheet_sample(ui, "w", "Sample", &mut s.sample);
                        let (si, path) = (s.sample, s.pop.clone());
                        self.sheet_pop(ui, "w", "Cells", si, &mut s.pop);
                        self.sheet_chan(ui, "w", "Channel", si, &path, &mut s.chan);
                        if ui.add_enabled(!s.chan.is_empty(), egui::Button::new("Fit it to the negative cells")).on_hover_text("The channel opens on this scale from now on in this workspace").clicked() {
                            let input = Json::obj().with("action", Json::Str("estimate_width".into())).with("sample", Json::num(si as f64)).with("channel", Json::Str(s.chan.clone())).with("population", strs(&s.pop)).with("apply", Json::Bool(true));
                            let out = self.run_as_user("scale_rules", &input);
                            s.answer = Some(super::sheet::Answer { input: Json::Null, out, tex: None });
                            ui.close_menu();
                        }
                    });
                }
                let mut robust = self.session.robust_range;
                if ui.checkbox(&mut robust, "Axes leave out a few far outliers").changed() {
                    self.session.robust_range = robust;
                    self.status = if robust { "Axes now leave out a few events far beyond the rest." } else { "Axes cover every event again." }.into();
                }
            }
            _ => {}
        }
    }

    // ---- the answer -------------------------------------------------------------------------------------------

    /// The answer, and what can be done with it.
    pub(super) fn sheet_shows(&mut self, ui: &mut egui::Ui, w: Work, s: &mut Sheet, free: bool, more: &mut Vec<(&'static str, Json)>) {
        let Some(a) = s.answer.as_mut() else { return };
        if a.tex.is_none() {
            if let Some((size, rgba)) = a.out.png.as_deref().and_then(|b| crate::imaging::picture(b).ok()) {
                a.tex = Some(super::picture::texture(ui.ctx(), "sheet_answer", egui::ColorImage::from_rgba_unmultiplied(size, &rgba), egui::TextureOptions::LINEAR));
            }
        }
        if let Some(t) = &a.tex {
            let size = t.size_vec2();
            let k = (ui.available_width() / size.x).min(1.0);
            let from = super::picture::start(ui);
            let r = ui.add(egui::Image::new((t.id(), size * k)));
            super::picture::shown(ui, "answer", "Result", r.rect, from);
            ui.add_space(4.0);
        }
        if a.out.is_error {
            ui.add(egui::Label::new(RichText::new(&a.out.text).color(theme::warn())).wrap());
            return;
        }
        if w == Work::Beads {
            self.bead_curves(ui);
        }
        let text = a.out.text.clone();
        self.sheet_actions(ui, w, s, free, more);
        ui.scope(|ui| printed(ui, &text));
        if ui.small_button("Copy the answer").clicked() {
            ui.ctx().copy_text(text);
        }
        ui.add_space(4.0);
    }

    /// What can be done with an answer, above its text so that a long one does not hide it.
    fn sheet_actions(&mut self, ui: &mut egui::Ui, w: Work, s: &mut Sheet, free: bool, more: &mut Vec<(&'static str, Json)>) {
        let yes = || Json::Bool(true);
        let mut row = |ui: &mut egui::Ui, items: &[(&str, &'static str, &str)]| {
            ui.horizontal_wrapped(|ui| {
                for (label, key, tip) in items {
                    if ui.add_enabled(free, egui::Button::new(*label)).on_hover_text(*tip).clicked() {
                        more.push((*key, yes()));
                    }
                }
            });
        };
        match w {
            Work::Formula => {
                let chan = format!("{}{}", crate::formula::FX_PREFIX, s.t("name").trim_start_matches(crate::formula::FX_PREFIX));
                let id = self.active_graph().filter(|id| self.session.window(*id).is_some_and(|g| self.session.sample(g.sample).channels.contains(&chan)));
                if ui.add_enabled(id.is_some(), egui::Button::new("Put it on the graph's X axis")).on_disabled_hover_text("Open a graph first.").clicked() {
                    let id = id.unwrap();
                    let si = self.session.window(id).map_or(0, |g| g.sample);
                    let scale = self.session.default_scale_of(si, &chan);
                    if let Some(g) = self.session.window_mut(id) {
                        (g.x_chan, g.x_scale) = (chan, scale);
                    }
                    self.refit_window(id);
                }
            }
            Work::SimilarCells => {
                let name = s.txt.entry("made").or_insert_with(|| "Look-alikes".into());
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(name).desired_width(160.0));
                    if ui.add_enabled(free && !name.trim().is_empty(), egui::Button::new("Make them a population")).clicked() {
                        more.push(("population_name", Json::Str(name.trim().into())));
                    }
                });
            }
            Work::Full(i) => row(ui, super::sheet_full::FULL[i].then),
            Work::NameCells => row(ui, &[("Make each type a population", "make_populations", "One undo step per sample")]),
            Work::Refine => row(ui, &[("Add the settled population", "make_population", "Beside the gate, which stays as drawn. One undo step per sample.")]),
            Work::MoveEdges => row(ui, &[("Move the gates", "apply", "The gate in each ticked sample gets these edges. One undo step per sample.")]),
            Work::Sorter => {
                ui.horizontal_wrapped(|ui| {
                    if ui.add_enabled(free, egui::Button::new("Add these gates")).on_hover_text("Under the same parent. Ctrl+Z takes them away.").clicked() {
                        more.push(("apply", yes()));
                    }
                    if ui.add_enabled(free && self.session.samples().len() > 1, egui::Button::new("Add them to every sample")).clicked() {
                        more.push(("apply", yes()));
                        more.push(("all_samples", yes()));
                    }
                });
            }
            Work::MarkerPaths => {
                ui.horizontal(|ui| {
                    ui.label("Row");
                    ui.add(egui::DragValue::new(s.num.entry("row").or_insert(1.0)).range(1.0..=100.0).max_decimals(0));
                    if ui.add_enabled(free, egui::Button::new("Add this combination as gates")).on_hover_text("In every sample of both groups").clicked() {
                        more.push(("apply", Json::num(s.num["row"])));
                    }
                });
            }
            Work::Trajectory => row(ui, &[("Make the stages populations", "create_populations", "One population per stage, the first stage first")]),
            Work::Wells => row(ui, &[("Make the sorted cells a population", "make_population", "Every cell that has a well")]),
            Work::VirtualFmo => row(ui, &[("Use this cut for the marker", "set_threshold", "As the marker's FMO level, on every graph and in every statistic that asks for it")]),
            Work::PooledCut => row(ui, &[("Draw it in every sample", "place_bisectors", "A gate at the cut under the same population. One undo step per sample.")]),
            Work::Spill => {
                let found = spill_found(s.answer.as_ref().map_or("", |a| &a.out.text));
                let can = self.comp.matrix.as_ref().is_some_and(|m| found.iter().any(|f| m.detectors.contains(&f.0) && m.detectors.contains(&f.1)));
                if !found.is_empty() && ui.add_enabled(can, egui::Button::new("Put these in the matrix")).on_hover_text("In the Compensation editor, where you can check them before applying").on_disabled_hover_text("Choose a matrix in Compensation first.").clicked() {
                    self.spill_into_matrix(&found);
                }
            }
            _ => {}
        }
    }

    /// Estimated spillovers written into the matrix of the Compensation editor. Nothing is applied to a sample.
    pub(super) fn spill_into_matrix(&mut self, found: &[(String, String, f64)]) {
        let Some(m) = self.comp.matrix.as_mut() else { return };
        let k = m.detectors.len();
        let mut n = 0;
        for (a, b, v) in found {
            if let (Some(i), Some(j)) = (m.detectors.iter().position(|d| d == a), m.detectors.iter().position(|d| d == b)) {
                if i != j {
                    m.spill[i * k + j] = v / 100.0;
                    n += 1;
                }
            }
        }
        m.source = "edited".into();
        self.set_module(super::Module::Compensation);
        self.status = format!("{} put in the matrix. Check it, then apply it.", super::shared::plural(n, "estimated value", "estimated values"));
    }

    /// Each analyte's standard curve, the standards as dots, the range that can be trusted between two thin lines.
    fn bead_curves(&self, ui: &mut egui::Ui) {
        let curves = &self.bead_curves;
        if curves.is_empty() {
            return;
        }
        let wide = ((ui.available_width() - 12.0) / 2.0).clamp(200.0, 300.0);
        for pair in curves.chunks(2) {
            ui.horizontal(|ui| {
                for c in pair {
                    let (r, _) = ui.allocate_exact_size(Vec2::new(wide, 150.0), Sense::hover());
                    super::picture::here(ui, "sheet chart", "Result", r);
                    let plot = Rect::from_min_max(r.min + Vec2::new(8.0, 20.0), r.max - Vec2::new(8.0, 18.0));
                    let p = ui.painter_at(r);
                    p.text(r.left_top() + Vec2::new(8.0, 2.0), egui::Align2::LEFT_TOP, &c.name, FontId::proportional(12.5), theme::text());
                    p.rect_filled(plot, 0.0, Color32::WHITE);
                    let lx: Vec<f64> = c.line.iter().map(|q| q.0.log10()).collect();
                    let ys = c.line.iter().map(|q| q.1).chain(c.dots.iter().map(|q| q.1)).filter(|v| *v > 0.0).map(f64::log10);
                    let (y0, y1) = ys.fold((f64::INFINITY, f64::NEG_INFINITY), |m, v| (m.0.min(v), m.1.max(v)));
                    let (Some(x0), Some(x1)) = (lx.first().copied(), lx.last().copied()) else { continue };
                    if !(x1 > x0 && y1 > y0) {
                        continue;
                    }
                    let at = |x: f64, y: f64| Pos2::new(plot.left() + ((x.log10() - x0) / (x1 - x0)) as f32 * plot.width(), plot.bottom() - 4.0 - ((y.log10() - y0) / (y1 - y0)) as f32 * (plot.height() - 8.0));
                    if let Some((a, b)) = c.range {
                        for x in [a, b] {
                            let px = at(x, 10f64.powf(y0)).x;
                            p.line_segment([Pos2::new(px, plot.top()), Pos2::new(px, plot.bottom())], egui::Stroke::new(1.0_f32, Color32::from_gray(190)));
                        }
                    }
                    p.add(egui::Shape::line(c.line.iter().filter(|q| q.1 > 0.0).map(|q| at(q.0, q.1)).collect(), egui::Stroke::new(1.5_f32, Color32::from_gray(60))));
                    for q in c.dots.iter().filter(|q| q.0 > 0.0 && q.1 > 0.0) {
                        p.circle_filled(at(q.0, q.1), 3.0, Color32::from_rgb(0xD4, 0, 0));
                    }
                    for (x, al) in [(x0, egui::Align2::LEFT_TOP), (x1, egui::Align2::RIGHT_TOP)] {
                        let v = 10f64.powf(x);
                        p.text(Pos2::new(if x == x0 { plot.left() } else { plot.right() }, plot.bottom() + 2.0), al, if v >= 100.0 { format!("{v:.0}") } else { format!("{v:.2}") }, FontId::proportional(11.0), theme::muted());
                    }
                }
            });
        }
        theme::caption(ui, "Median against concentration, both on log axes. Between the thin lines the standards read back correctly.");
        ui.add_space(4.0);
    }
}

/// "PE-A into APC-A = 2.10 %" for every estimate the command stands behind.
pub(super) fn spill_found(text: &str) -> Vec<(String, String, f64)> {
    let Some(l) = text.lines().find_map(|l| l.split_once("Above 0.5 %: ")) else { return vec![] };
    l.1.split(" %")
        .filter_map(|t| {
            let (names, v) = t.trim_start_matches([',', ' ']).split_once(" = ")?;
            let (a, b) = names.split_once(" into ")?;
            Some((a.trim().to_string(), b.trim().to_string(), v.trim().parse().ok()?))
        })
        .collect()
}

/// The words of an answer as text, its columns as columns.
fn printed(ui: &mut egui::Ui, text: &str) {
    ui.spacing_mut().item_spacing.y = 4.0;
    ui.spacing_mut().interact_size.y = 16.0;
    let table = |l: &str| l.contains('\t') || l.trim().match_indices("  ").count() > 1 || l.contains(" | ");
    let lines: Vec<&str> = text.lines().collect();
    let mut i = 0;
    let mut first = true;
    while i < lines.len() {
        if table(lines[i]) {
            let from = i;
            while i < lines.len() && table(lines[i]) {
                i += 1;
            }
            let part = &lines[from..i];
            egui::ScrollArea::horizontal().id_salt(("sheet_table", from)).show(ui, |ui| {
                let by = if part.iter().all(|l| l.contains('\t')) { Some("\t") } else if part.iter().all(|l| l.contains(" | ")) { Some(" | ") } else { None };
                if let Some(by) = by {
                    egui::Grid::new(("sheet_grid", from)).striped(true).spacing([14.0, 3.0]).show(ui, |ui| {
                        for (k, l) in part.iter().enumerate() {
                            for c in l.split(by) {
                                let t = RichText::new(c.trim()).size(12.0);
                                ui.label(if k == 0 { t.color(theme::muted()) } else { t });
                            }
                            ui.end_row();
                        }
                    });
                } else {
                    ui.add(egui::Label::new(RichText::new(part.join("\n")).monospace().size(11.5)).wrap_mode(egui::TextWrapMode::Extend).selectable(true));
                }
            });
        } else {
            let l = lines[i].trim();
            if !l.is_empty() {
                let t = RichText::new(l).size(if first { 13.0 } else { 12.5 });
                let indent = lines[i].len() - lines[i].trim_start().len();
                let (l, dot) = l.strip_prefix("- ").map_or((l, false), |l| (l, true));
                let t = if dot { RichText::new(l).size(12.5) } else { t };
                egui::Frame::none().inner_margin(egui::Margin { left: 6.0 * indent.min(4) as f32 + if dot { 10.0 } else { 0.0 }, ..Default::default() }).show(ui, |ui| {
                    let r = ui.add(egui::Label::new(if first { t.strong() } else { t }).wrap().selectable(true));
                    if dot {
                        ui.painter().circle_filled(Pos2::new(r.rect.left() - 7.0, r.rect.top() + 8.0), 1.5, theme::muted());
                    }
                });
                first = false;
            }
            i += 1;
        }
    }
    ui.add_space(4.0);
}
