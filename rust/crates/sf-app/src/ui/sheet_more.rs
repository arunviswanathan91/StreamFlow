//! "More settings" of a sheet ([`super::sheet`]): every option its command takes that the sheet's own fields leave
//! at the default. Folded until wanted; a setting is sent only once it was changed. The test at the end reads the
//! command list, so an option an agent can use and a person cannot fails the build.

use super::sheet::{Sheet, Work};
use super::{theme, App};
use eframe::egui::{self, RichText};
use sf_core::json::Json;

/// What a setting is chosen from.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Source {
    Samples,
    Channels,
    ImageChannels,
    Groups,
    Populations,
    Clusters,
    /// The checks of flowAI.
    Checks,
    Metrics,
    /// Every sample, or a group.
    Targets,
    /// Sets of chosen cells.
    Sets,
}

#[derive(Clone, Copy)]
pub(super) enum Kind {
    /// Lowest, highest, decimals, and the default (`None`: found from the data).
    Num(f64, f64, usize, Option<f64>),
    Flag(bool),
    /// (value, words); the first is the default.
    Pick(&'static [(&'static str, &'static str)]),
    Text(&'static str),
    One(Source, &'static str),
    Many(Source, &'static str),
    /// A value for some channels: {channel: value}.
    Cuts,
    /// {from detector: {to detector: value}}.
    Spread,
    /// Which tube is the single stain of which detector.
    Tubes,
    /// The sample and the population the window is about.
    ThisSample,
    ThisPop,
    /// Samples in named groups, in the order chosen: sample groups, or the values of a column about the samples.
    Groups2,
    /// The same without the names.
    GroupSets,
    /// Columns about the samples: {column: {sample: value}}.
    Table,
    /// One column about the samples: {sample: value}.
    Each,
    /// Subject and time of each sample.
    Visits,
    /// A number, not sent while empty; the words say what happens then.
    Opt(&'static str),
    /// A number or "auto".
    OrAuto(&'static str),
    /// One number, or a column about the samples.
    NumOr(&'static str),
    /// Words or numbers with commas between them.
    Words(&'static str),
    Nums(&'static str),
    /// Samples in the order they are ticked.
    Ordered(Source, &'static str),
    /// Rows of cells, see [`cols`].
    Named,
    Series,
    Renamed,
    PanelMarkers,
    Pairs,
    Points,
    Stains(&'static str),
    StainCuts,
    Save(&'static str, &'static [&'static str]),
    Open(&'static [&'static str]),
    OpenOrFolder(&'static [&'static str]),
    Folder,
}

pub(super) const LABEL_WIDTH: &str = "sheet_label_width";

/// A cell in a row of text.
#[derive(Clone, Copy)]
enum Col {
    Tube,
    Chan(&'static str),
    Word(&'static str, f32),
    /// A number; the words stand in an empty cell.
    Num(&'static str),
}

/// The cells of a kind that is a list of rows, and how many of them must be filled.
fn cols(k: Kind) -> Option<(&'static [Col], usize)> {
    Some(match k {
        Kind::Named => (&[Col::Word("name", 150.0), Col::Num("value")], 2),
        Kind::Series => (&[Col::Chan("Channel"), Col::Word("0, 790, 2100, 6500", 240.0)], 2),
        Kind::Renamed => (&[Col::Word("in the template", 150.0), Col::Chan("Here")], 2),
        Kind::PanelMarkers => (&[Col::Word("CD4", 80.0), Col::Word("bright, medium or dim", 140.0), Col::Word("any dye", 130.0), Col::Num("1")], 1),
        Kind::Pairs => (&[Col::Word("CD4", 90.0), Col::Word("CD25", 90.0), Col::Num("1")], 2),
        Kind::Points => (&[Col::Num("across"), Col::Num("up")], 2),
        Kind::Stains("dye") => (&[Col::Tube, Col::Word("its dye", 130.0)], 2),
        Kind::Stains(_) => (&[Col::Tube, Col::Chan("its detector")], 2),
        Kind::StainCuts => (&[Col::Tube, Col::Chan("its detector"), Col::Num("negative up to"), Col::Num("positive from")], 2),
        _ => return None,
    })
}

pub(super) fn number(t: &str) -> Option<f64> {
    t.trim().replace(',', ".").parse::<f64>().ok().filter(|v| v.is_finite())
}

/// "600, 660" as its parts. A comma parts, so a decimal is written with a point here.
fn listed(t: &str) -> Vec<String> {
    t.split([',', ';']).map(str::trim).filter(|x| !x.is_empty()).map(str::to_string).collect()
}

fn numbers(t: &str) -> Option<Vec<Json>> {
    listed(t).iter().map(|x| x.parse::<f64>().ok().filter(|v| v.is_finite()).map(Json::num)).collect()
}

pub(super) struct More {
    pub key: &'static str,
    pub label: &'static str,
    pub tip: &'static str,
    pub kind: Kind,
}

pub(super) const fn m(key: &'static str, label: &'static str, tip: &'static str, kind: Kind) -> More {
    More { key, label, tip, kind }
}

const SEED: More = m("seed", "Random seed", "Another number draws other cells: the answer should hardly change", Kind::Num(0.0, 1e9, 0, None));
const CUTS: More = m("thresholds", "Positive from", "Your own cut for a marker, in the values on its axis. Otherwise its FMO level, else the valley.", Kind::Cuts);
const MASK: More = m("mask", "Cell is above", "The pixel level that counts as cell. Otherwise found in each image (Otsu).", Kind::Num(0.0, 65535.0, 0, None));

/// The settings of a sheet that its own fields do not show. `deep`: the neural network is ticked.
pub(super) fn more_of(w: Work, deep: bool) -> Vec<More> {
    use Source::*;
    use Kind::*;
    match w {
        Work::Full(i) => (super::sheet_full::FULL[i].rows)(),
        Work::ImageFeatures => vec![m("samples", "Samples", "", Many(Samples, "every sample with images")), MASK],
        Work::TrainImages => {
            let mut v = vec![
                m("max_per_class", "Images per class", "At most this many from each population and sample, drawn at random", Num(10.0, 1e6, 0, Some(if deep { 5000.0 } else { 1000.0 }))),
                m("balance", "Give small classes the same weight", "Otherwise a large population decides", Flag(true)),
                SEED,
            ];
            if deep {
                v.extend([
                    m("channels", "Image channels", "Brightfield and darkfield alone make a label-free classifier", Many(ImageChannels, "all of them")),
                    m("validation", "Tested on", "Cells of one sample resemble each other: whole samples are the harder, fairer test", Pick(&[("auto", "Whole samples where possible"), ("samples", "Whole samples"), ("cells", "Single cells")])),
                    m("validation_share", "Kept for testing", "Share of each class", Num(0.05, 0.5, 2, Some(0.2))),
                    m("augment", "Also learn from turned and mirrored images", "", Flag(true)),
                    m("image_size", "Image size", "Pixels: images are cropped or padded to this square", Num(16.0, 256.0, 0, Some(64.0))),
                    m("width", "Network width", "", Num(4.0, 128.0, 0, Some(16.0))),
                    m("blocks", "Network depth", "Blocks per stage", Num(1.0, 8.0, 0, Some(2.0))),
                    m("batch", "Images per step", "", Num(4.0, 512.0, 0, Some(64.0))),
                    m("learning_rate", "Learning rate", "", Num(0.00001, 0.1, 5, Some(0.001))),
                ]);
            } else {
                v.extend([m("texture", "Use texture as well", "", Flag(true)), m("dark_channels", "Dark cells in", "Channels where the cell is darker than its background", Many(ImageChannels, "no image channel")), MASK, m("trees", "Trees", "", Num(10.0, 2000.0, 0, Some(200.0)))]);
            }
            v
        }
        Work::SimilarCells => vec![
            m("max_pool", "Search among", "At most this many cells, drawn at random", Num(100.0, 1e6, 0, Some(20000.0))),
            m("recompute", "Measure the images again", "Even when they were measured before", Flag(false)),
            m("dark_channels", "Dark cells in", "Channels where the cell is darker than its background", Many(ImageChannels, "no image channel")),
            MASK,
            SEED,
        ],
        Work::NameCells => vec![
            m("min_events", "Split a group from", "Cells a group needs before a marker may split it", Num(5.0, 100000.0, 0, Some(50.0))),
            m("split_rule", "A marker splits when", "", Pick(&[("occupied", "Both sides hold cells"), ("bic", "Two peaks explain it better than one")])),
            m("variances", "The two peaks are", "", Pick(&[("equal", "Equally wide"), ("unequal", "Each its own width")])),
            m("fit_events", "Fit on", "At most this many cells of a group; every cell is named", Num(500.0, 1e6, 0, Some(20000.0))),
            m("k", "Neighbours asked", "For the cells no type fits", Num(1.0, 200.0, 0, Some(20.0))),
            m("name_prefix", "Name starts with", "Of the populations made from the types", Text("GMC")),
            m("include_unassigned", "Also a population of the cells without a type", "When the types are made populations", Flag(false)),
            SEED,
        ],
        Work::ClusterTree => vec![CUTS],
        Work::Refine => vec![
            m("name", "Name", "Of the settled population", Text("DAFi and the gate's name")),
            m("max_iter", "Settle for at most", "Rounds", Num(1.0, 1000.0, 0, Some(100.0))),
            m("fit_events", "Fit on", "At most this many cells; every cell then joins its nearest centre", Num(1000.0, 1e6, 0, Some(50000.0))),
            SEED,
        ],
        Work::MoveEdges => vec![
            m("prototypes", "Also gated by hand", "Samples that carry the same gate: each other sample follows the one most like it", Many(Samples, "only the sample above")),
            m("suggest_prototypes", "Or suggest which to gate", "Lists this many samples that stand for the rest, and moves nothing", Num(1.0, 20.0, 0, None)),
        ],
        Work::Sorter => vec![
            m("parent", "Gates go under", "", One(Populations, "the target's parent")),
            m("name", "Name", "Of the gates, after HyFi-", Text("the target's name")),
            m("train_fraction", "Searched on", "Share of the cells; the rest test the gates", Num(0.1, 1.0, 2, Some(0.7))),
            m("min_gain", "Stop below a gain of", "When another gate adds less than this", Num(0.0, 0.5, 3, Some(0.005))),
            m("max_events", "At most", "Cells, drawn at random. 0 = all.", Num(0.0, 1e7, 0, Some(100000.0))),
            m("rerun", "Repeat the search of", "A gate this search made earlier; the settings above are then not used", One(Populations, "no earlier gate")),
            SEED,
        ],
        Work::Rare => vec![
            m("max_events", "Search among", "Cells, drawn at random", Num(500.0, 50000.0, 0, Some(20000.0))),
            m("metric", "Alike means", "", Pick(&[("euclidean", "Close on the plotted axes"), ("angular", "The same pattern (mass cytometry)")])),
            SEED,
        ],
        Work::Together => vec![CUTS, m("min_events", "Report from", "Cells a combination needs", Num(1.0, 100000.0, 0, Some(10.0)))],
        Work::MatchSamples => vec![
            m("events_per_sample", "Cells per sample", "Drawn at random", Num(200.0, 20000.0, 0, Some(5000.0))),
            m("bias", "Groups in a sample", "Smaller finds more groups", Num(0.0, 2.0, 2, Some(0.3))),
            m("meta_bias", "Groups across samples", "Smaller keeps more groups apart", Num(0.0, 2.0, 2, Some(0.2))),
            SEED,
        ],
        Work::MarkerPaths => vec![
            CUTS,
            m("min_events", "Stop below", "Cells a combination needs in every sample", Num(1.0, 100000.0, 0, Some(25.0))),
            m("top", "List", "Combinations", Num(1.0, 200.0, 0, Some(15.0))),
            m("name", "Name", "Of the gates added from a row", Text("the combination")),
        ],
        Work::EveryPopulation => vec![
            m("populations", "Populations", "", Many(Populations, "every one")),
            m("metric", "Compare", "", Pick(&[("pct_parent", "% of parent"), ("pct_total", "% of all events"), ("count", "Count"), ("median", "Median"), ("mean", "Mean"), ("geomean", "Geometric mean"), ("cv", "CV"), ("robust_cv", "Robust CV"), ("sd", "SD"), ("p95", "95th percentile")])),
            m("channel", "Of", "For a median, mean, CV or percentile", One(Channels, "no channel")),
            m("alpha", "Different below q", "", Num(0.0001, 0.5, 4, Some(0.05))),
        ],
        Work::Trajectory => vec![
            m("cells", "Cells on the path", "Drawn at random; the rest follow their nearest", Num(200.0, 5000.0, 0, Some(2000.0))),
            m("k", "Neighbours", "", Num(3.0, 100.0, 0, Some(15.0))),
        ],
        Work::Beads => vec![m("samples", "Read these", "", Many(Samples, "every sample that is not a standard"))],
        Work::Wells => vec![
            m("channels", "List", "The values beside each well", Many(Channels, "every marker")),
            m("population_name", "Name", "Of the population made from the sorted cells", Text("Sorted wells")),
        ],
        Work::VirtualFmo => vec![m("spreading", "Spreading", "How much one dye widens another detector, in SD per square root of its brightness. Otherwise from the single stains.", Spread)],
        Work::AgainstControl => vec![m("control_population", "In the control", "", One(Populations, "the same population"))],
        Work::PooledCut => vec![m("strata", "One cut for each of", "Groups such as batches: each gets a cut from its own controls", Many(Groups, "all controls together"))],
        Work::HowMany => vec![m("window_us", "One cell takes", "Microseconds in the beam: gives the share of cells that pass together", Num(0.1, 1000.0, 1, None))],
        Work::Spill => vec![m("into", "Into", "", Many(Channels, "every other detector"))],
        Work::References => vec![
            m("controls", "Single stains", "Otherwise found by the names of the files", Tubes),
            m("unstained", "Unstained tube", "Its 99.5th percentile is where positive starts", One(Samples, "the tube named unstained")),
            m("samples", "Stained samples", "Their brightness is compared with the controls'", Many(Samples, "up to six that are no control")),
            m("matrix", "With the matrix", "", Pick(&[("auto", "In the editor, else the applied one"), ("editor", "In the editor"), ("applied", "Applied to the samples"), ("embedded", "From the files"), ("none", "None")])),
            m("segments", "Parts of the positive cells", "Each part must ask for the same compensation", Num(2.0, 10.0, 0, Some(4.0))),
            m("min_events", "Cells in a part", "A smaller part joins its neighbour", Num(10.0, 10000.0, 0, Some(50.0))),
        ],
        Work::Edges => vec![m("axes", "Range of the plot", "", Pick(&[("shared", "The same for every sample"), ("own", "Each sample its own")]))],
        _ => vec![],
    }
}

impl App {
    /// What a setting can be chosen from: the value the command takes, and the words shown.
    fn more_from(&self, from: Source, si: usize) -> Vec<(Json, String)> {
        let one = |s: &str| (Json::Str(s.to_string()), s.to_string());
        let names = || theme::distinct_names(&self.session.samples().iter().map(|s| s.name.clone()).collect::<Vec<_>>());
        if from == Source::Samples {
            return names().into_iter().enumerate().map(|(i, n)| (Json::num(i as f64), n)).collect();
        }
        match from {
            Source::Checks => return [("rate", "Flow rate"), ("signal", "Signal"), ("range", "Range")].map(|(v, t)| (Json::Str(v.into()), t.to_string())).to_vec(),
            Source::Metrics => return super::sheet_full::METRICS.iter().map(|(v, t)| (Json::Str(v.to_string()), t.to_string())).collect(),
            Source::Clusters => return self.disc.names.iter().enumerate().map(|(i, n)| (Json::num((i + 1) as f64), n.clone())).collect(),
            Source::Sets => return self.session.images.sets.keys().map(|n| one(n)).collect(),
            Source::Targets => return std::iter::once((Json::Str("all_samples".into()), "every sample".to_string())).chain(self.session.groups.iter().map(|g| one(&g.name))).collect(),
            _ => {}
        }
        if from == Source::Groups {
            return self.session.groups.iter().map(|g| one(&g.name)).collect();
        }
        if si >= self.session.samples().len() {
            return vec![];
        }
        match from {
            Source::Channels => self.session.sample(si).channels.iter().map(|c| (Json::Str(c.clone()), self.session.channel_label(c))).collect(),
            Source::ImageChannels => self.session.images.link(&self.session.sample(si).name).map(|l| l.channel_names.iter().map(|n| one(n)).collect()).unwrap_or_default(),
            _ => self.paths_of(si).into_iter().map(|p| (super::sheet::strs(&p), if p.is_empty() { "All Events".into() } else { p.join(" ▸ ") })).collect(),
        }
    }

    /// The folded settings, under the sheet's own fields.
    pub(super) fn sheet_more(&mut self, ui: &mut egui::Ui, w: Work, s: &mut Sheet) {
        let mut list = more_of(w, s.on.contains("deep"));
        self.tells.tool = if let Work::Full(i) = w { super::sheet_full::FULL[i].tool } else { "" };
        if let Work::Full(i) = w {
            // the usual fields stand open, and of those only the ones that mean something now
            let f = &super::sheet_full::FULL[i];
            let mut rest = list.split_off(f.lead.min(list.len()));
            for l in [&mut list, &mut rest] {
                l.retain(|o| means(f.tool, o.key, s));
            }
            for o in &list {
                self.more_item(ui, o, s);
            }
            list = rest;
        }
        if list.is_empty() {
            return;
        }
        let set = list.iter().filter(|m| s.extra.contains_key(m.key)).count();
        ui.add_space(4.0);
        let title = if set == 0 { "More settings".to_string() } else { format!("More settings ({set} changed)") };
        let mut head = egui::CollapsingHeader::new(title).id_salt(("sheet_more", w));
        if s.on.contains("more open") {
            head = head.open(Some(true));
        }
        head.show(ui, |ui| {
            for o in &list {
                self.more_item(ui, o, s);
            }
        });
    }

    fn more_item(&mut self, ui: &mut egui::Ui, o: &More, s: &mut Sheet) {
        if matches!(o.kind, Kind::ThisSample | Kind::ThisPop) {
            // in line with the settings around it
            let id = egui::Id::new(LABEL_WIDTH);
            ui.data_mut(|d| d.insert_temp(id, 150.0f32));
            if matches!(o.kind, Kind::ThisSample) {
                self.sheet_sample(ui, o.key, o.label, &mut s.sample);
            } else {
                let si = s.sample;
                self.sheet_pop(ui, o.key, o.label, si, &mut s.pop);
            }
            ui.data_mut(|d| d.remove::<f32>(id));
            return;
        }
        ui.horizontal(|ui| {
            ui.push_id(o.key, |ui| self.more_row(ui, o, s));
            if s.extra.contains_key(o.key) && ui.small_button("↺").on_hover_text("Back to the usual setting").clicked() {
                s.extra.remove(o.key);
                s.extra_rows.remove(o.key);
                s.cells.remove(o.key);
            }
        });
        // what the number does, on the user's own data; a drag on the picture is a number typed
        let usual = if let Kind::Num(_, _, _, u) = o.kind { u } else { None };
        if let Some(t) = self.tell(&ui.ctx().clone(), o.key, usual, s) {
            if let Some(v) = ui.push_id((o.key, "tells"), |ui| super::tells::show(ui, &t, 158.0)).inner {
                let v = match o.kind {
                    Kind::Num(lo, hi, dec, _) => Json::num((v.clamp(lo, hi) * 10f64.powi(dec as i32)).round() / 10f64.powi(dec as i32)),
                    _ => Json::Str(format!("{v}")),
                };
                s.extra.insert(o.key, v);
            }
        }
        if matches!(o.kind, Kind::Cuts | Kind::Spread | Kind::Tubes) {
            ui.push_id((o.key, "rows"), |ui| self.more_rows(ui, o, s));
        } else if cols(o.kind).is_some() {
            ui.push_id((o.key, "cells"), |ui| self.more_cells(ui, o, s));
        }
    }

    /// The column about the samples a setting is read from. "" is the sample groups, where they are a choice.
    fn pick_column(&mut self, ui: &mut egui::Ui, id: &str, groups: bool, usual: &str, cur: &mut Option<String>) {
        let all = self.fact_columns();
        let words = match cur.as_deref() {
            Some("") => "Sample groups".to_string(),
            Some(c) => c.trim_start_matches('$').to_string(),
            None => usual.to_string(),
        };
        theme::combo(("column", id)).width(170.0).truncate().selected_text(words).show_ui(ui, |ui| {
            if groups && ui.selectable_label(cur.as_deref() == Some(""), "Sample groups").clicked() {
                *cur = Some(String::new());
            }
            for c in &all {
                if ui.selectable_label(cur.as_ref() == Some(c), c.trim_start_matches('$')).clicked() {
                    *cur = Some(c.clone());
                }
            }
            if ui.button("Write about the samples…").clicked() {
                self.about.open = true;
                ui.close_menu();
            }
        });
    }

    fn more_row(&mut self, ui: &mut egui::Ui, o: &More, s: &mut Sheet) {
        let now = s.extra.get(o.key).cloned();
        let mut new: Option<Json> = None;
        if let Kind::Flag(usual) = o.kind {
            let mut on = now.as_ref().and_then(Json::as_bool).unwrap_or(usual);
            let r = ui.checkbox(&mut on, o.label);
            let r = if o.tip.is_empty() { r } else { r.on_hover_text(o.tip) };
            if r.changed() {
                s.extra.insert(o.key, Json::Bool(on));
            }
            return;
        }
        ui.allocate_ui_with_layout(egui::vec2(150.0, 20.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.set_min_width(150.0);
            let r = ui.label(RichText::new(o.label).color(theme::muted()));
            if !o.tip.is_empty() {
                r.on_hover_text(o.tip);
            }
        });
        match o.kind {
            Kind::Num(lo, hi, dec, usual) => match now.as_ref().and_then(Json::as_f64).or(usual) {
                Some(mut v) => {
                    let step = if dec == 0 { ((hi - lo) / 2000.0).clamp(0.2, 100.0) } else { 10f64.powi(-(dec as i32)) };
                    let r = ui.add(egui::DragValue::new(&mut v).range(lo..=hi).speed(step).max_decimals(dec));
                    let r = if o.tip.is_empty() { r } else { r.on_hover_text(o.tip) };
                    if r.changed() {
                        new = Some(Json::num(v));
                    }
                }
                None => {
                    if ui.button("automatic").on_hover_text(format!("{} Click to set it yourself.", o.tip)).clicked() {
                        new = Some(Json::num(lo.max(1.0)));
                    }
                }
            },
            Kind::Pick(opts) => {
                let cur = now.as_ref().and_then(Json::as_str).unwrap_or(opts[0].0).to_string();
                let words = opts.iter().find(|x| x.0 == cur).map_or("", |x| x.1);
                theme::combo("pick").width(250.0).truncate().selected_text(words).show_ui(ui, |ui| {
                    for (v, t) in opts {
                        if ui.selectable_label(*v == cur, *t).clicked() {
                            new = Some(Json::Str(v.to_string()));
                        }
                    }
                });
            }
            Kind::Text(usual) => {
                let mut t = now.as_ref().and_then(Json::as_str).unwrap_or_default().to_string();
                if ui.add(egui::TextEdit::singleline(&mut t).hint_text(RichText::new(usual).color(theme::muted())).desired_width(200.0)).changed() {
                    if t.trim().is_empty() {
                        s.extra.remove(o.key);
                    } else {
                        new = Some(Json::Str(t));
                    }
                }
            }
            Kind::One(from, usual) => {
                let opts = self.more_from(from, s.sample);
                let words = now.as_ref().and_then(|n| opts.iter().find(|x| x.0 == *n)).map_or(usual, |x| x.1.as_str());
                theme::combo("one").width(250.0).truncate().selected_text(words).show_ui(ui, |ui| {
                    for (v, t) in &opts {
                        if ui.selectable_label(now.as_ref() == Some(v), t).clicked() {
                            new = Some(v.clone());
                        }
                    }
                });
            }
            Kind::Many(from, usual) => {
                let opts = self.more_from(from, s.sample);
                let mut on: Vec<Json> = now.as_ref().and_then(Json::as_arr).map(<[Json]>::to_vec).unwrap_or_default();
                let words = match &on[..] {
                    [] => usual.to_string(),
                    [a] => opts.iter().find(|x| x.0 == *a).map_or(String::new(), |x| x.1.clone()),
                    v => format!("{} chosen", v.len()),
                };
                ui.menu_button(words, |ui| {
                    egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                        if opts.is_empty() {
                            theme::caption(ui, "Nothing to choose from yet.");
                        }
                        for (v, t) in &opts {
                            let mut tick = on.contains(v);
                            if ui.checkbox(&mut tick, t).changed() {
                                if tick { on.push(v.clone()) } else { on.retain(|x| x != v) }
                                // in the order they are listed
                                let sorted = opts.iter().filter(|x| on.contains(&x.0)).map(|x| x.0.clone()).collect::<Vec<_>>();
                                new = Some(Json::Arr(sorted));
                            }
                        }
                    });
                });
            }
            Kind::Ordered(from, usual) => {
                let opts = self.more_from(from, s.sample);
                let mut on: Vec<Json> = now.as_ref().and_then(Json::as_arr).map(<[Json]>::to_vec).unwrap_or_default();
                ui.menu_button(if on.is_empty() { usual.to_string() } else { format!("{} chosen", on.len()) }, |ui| {
                    egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                        for (v, t) in &opts {
                            let at = on.iter().position(|x| x == v);
                            let mut tick = at.is_some();
                            if ui.checkbox(&mut tick, at.map_or(t.clone(), |i| format!("{}. {t}", i + 1))).changed() {
                                if tick { on.push(v.clone()) } else { on.retain(|x| x != v) }
                                new = Some(Json::Arr(on.clone()));
                            }
                        }
                    });
                });
            }
            Kind::Groups2 | Kind::GroupSets => {
                let was = now.as_ref().and_then(|n| n.get("by")).and_then(Json::as_str).map(str::to_string);
                let mut by = was.clone();
                self.pick_column(ui, o.key, true, "Choose", &mut by);
                let mut on: Vec<String> = now.as_ref().and_then(|n| n.get("on")).and_then(Json::as_arr).unwrap_or(&[]).iter().filter_map(|v| v.as_str().map(str::to_string)).collect();
                if by != was {
                    // every value to start with; untick what is not compared
                    on = self.split_by(by.as_deref().unwrap_or_default()).into_iter().map(|g| g.0).collect();
                }
                let mut changed = by != was;
                if let Some(c) = &by {
                    let sets = self.split_by(c);
                    let words = if on.is_empty() { "none".to_string() } else if on.len() < 4 { on.join(", ") } else { format!("{} of {}", on.len(), sets.len()) };
                    ui.menu_button(words, |ui| {
                        for (g, v) in &sets {
                            let at = on.iter().position(|x| x == g);
                            let mut tick = at.is_some();
                            ui.horizontal(|ui| {
                                if ui.checkbox(&mut tick, at.map_or(g.clone(), |i| format!("{}. {g}", i + 1))).changed() {
                                    if tick { on.push(g.clone()) } else { on.retain(|x| x != g) }
                                    changed = true;
                                }
                                ui.label(RichText::new(super::shared::plural(v.len(), "sample", "samples")).size(11.0).color(theme::muted()));
                            });
                        }
                    });
                }
                if changed {
                    new = by.map(|c| Json::obj().with("by", Json::Str(c)).with("on", super::sheet::strs(&on)));
                }
            }
            Kind::Each | Kind::NumOr(_) => {
                if let Kind::NumOr(usual) = o.kind {
                    let mut t = now.as_ref().and_then(Json::as_str).unwrap_or_default().to_string();
                    if ui.add(egui::TextEdit::singleline(&mut t).hint_text(RichText::new(usual).color(theme::muted())).desired_width(90.0)).changed() {
                        new = Some(Json::Str(t));
                    }
                }
                let was = now.as_ref().and_then(|n| n.get("column")).and_then(Json::as_str).map(str::to_string);
                let mut cur = was.clone();
                self.pick_column(ui, o.key, false, if matches!(o.kind, Kind::Each) { "Choose" } else { "or for each sample" }, &mut cur);
                if cur != was {
                    new = cur.map(|c| Json::obj().with("column", Json::Str(c)));
                }
            }
            Kind::Visits => {
                let mut v = ["subject", "time"].map(|k| now.as_ref().and_then(|n| n.get(k)).and_then(Json::as_str).map(str::to_string));
                let was = v.clone();
                self.pick_column(ui, "subject", false, "Subject", &mut v[0]);
                self.pick_column(ui, "time", false, "Day", &mut v[1]);
                if v != was {
                    let [a, b] = v;
                    new = Some([("subject", a), ("time", b)].into_iter().fold(Json::obj(), |o, (k, x)| match x {
                        Some(x) => o.with(k, Json::Str(x)),
                        None => o,
                    }));
                }
            }
            Kind::Table => {
                let mut on: Vec<String> = now.as_ref().and_then(Json::as_arr).unwrap_or(&[]).iter().filter_map(|v| v.as_str().map(str::to_string)).collect();
                let all = self.fact_columns();
                ui.menu_button(if on.is_empty() { "nothing".to_string() } else { on.join(", ") }, |ui| {
                    for c in &all {
                        let mut tick = on.contains(c);
                        if ui.checkbox(&mut tick, c.trim_start_matches('$')).changed() {
                            if tick { on.push(c.clone()) } else { on.retain(|x| x != c) }
                            new = Some(super::sheet::strs(&on));
                        }
                    }
                    if ui.button("Write about the samples…").clicked() {
                        self.about.open = true;
                        ui.close_menu();
                    }
                });
            }
            Kind::Opt(usual) | Kind::OrAuto(usual) | Kind::Words(usual) | Kind::Nums(usual) => {
                let mut t = now.as_ref().and_then(Json::as_str).unwrap_or_default().to_string();
                let wide = if matches!(o.kind, Kind::Words(_) | Kind::Nums(_)) { 220.0 } else { 150.0 };
                let r = ui.add(egui::TextEdit::singleline(&mut t).hint_text(RichText::new(usual).color(theme::muted())).desired_width(wide));
                let r = if o.tip.is_empty() { r } else { r.on_hover_text(o.tip) };
                if r.changed() {
                    new = Some(Json::Str(t));
                }
            }
            Kind::Save(..) | Kind::Open(_) | Kind::OpenOrFolder(_) | Kind::Folder => {
                let mut got = None;
                let label = if matches!(o.kind, Kind::Save(..)) { "Where…" } else { "Choose…" };
                if ui.button(label).clicked() {
                    let d = rfd::FileDialog::new();
                    got = match o.kind {
                        Kind::Save(name, ext) => ext.iter().fold(d, |d, e| d.add_filter(e.to_uppercase(), &[*e])).set_file_name(name).save_file(),
                        Kind::Open(ext) | Kind::OpenOrFolder(ext) => d.add_filter(o.label, ext).pick_file(),
                        _ => d.pick_folder(),
                    };
                }
                if matches!(o.kind, Kind::OpenOrFolder(_)) && ui.button("Folder…").clicked() {
                    got = rfd::FileDialog::new().pick_folder();
                }
                if let Some(p) = got {
                    new = Some(Json::Str(p.display().to_string()));
                }
                if let Some(p) = now.as_ref().and_then(Json::as_str) {
                    let name = std::path::Path::new(p).file_name().map_or(p.to_string(), |n| n.to_string_lossy().into_owned());
                    ui.label(name).on_hover_text(p);
                }
            }
            k if cols(k).is_some() => {
                if ui.button("Add…").clicked() {
                    s.cells.entry(o.key).or_default().push(Default::default());
                    s.extra.insert(o.key, Json::Null);
                }
            }
            Kind::Cuts | Kind::Spread | Kind::Tubes => {
                if ui.button("Add…").clicked() {
                    s.extra_rows.entry(o.key).or_default().push((String::new(), String::new(), 0.0));
                    s.extra.insert(o.key, Json::Null);
                }
            }
            _ => {}
        }
        match new {
            Some(Json::Arr(v)) if v.is_empty() => {
                s.extra.remove(o.key);
            }
            Some(Json::Str(t)) if t.trim().is_empty() => {
                s.extra.remove(o.key);
            }
            Some(v) => {
                s.extra.insert(o.key, v);
            }
            None => {}
        }
    }

    fn more_rows(&mut self, ui: &mut egui::Ui, o: &More, s: &mut Sheet) {
        let Some(mut rows) = s.extra_rows.remove(o.key) else { return };
        let chans = self.more_from(Source::Channels, s.sample);
        let tubes = self.more_from(Source::Samples, s.sample);
        let pick = |ui: &mut egui::Ui, id: (usize, u8), opts: &[(Json, String)], usual: &str, cur: &mut String| {
            // samples are kept as their number, channels by name
            let key = |v: &Json| v.as_str().map_or_else(|| format!("{}", v.as_f64().unwrap_or(0.0)), str::to_string);
            let words = opts.iter().find(|x| key(&x.0) == *cur).map_or(usual, |x| x.1.as_str());
            theme::combo(id).width(170.0).truncate().selected_text(words).show_ui(ui, |ui| {
                for (v, t) in opts {
                    ui.selectable_value(cur, key(v), t);
                }
            });
        };
        let mut gone = None;
        for (i, r) in rows.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                ui.add_space(24.0);
                match o.kind {
                    Kind::Cuts => pick(ui, (i, 0), &chans, "Marker", &mut r.0),
                    Kind::Spread => {
                        pick(ui, (i, 0), &chans, "From", &mut r.0);
                        pick(ui, (i, 1), &chans, "Into", &mut r.1);
                    }
                    _ => {
                        pick(ui, (i, 0), &tubes, "Tube", &mut r.0);
                        pick(ui, (i, 1), &chans, "its own detector", &mut r.1);
                    }
                }
                if !matches!(o.kind, Kind::Tubes) {
                    let step = if matches!(o.kind, Kind::Spread) { 0.01 } else { (r.2.abs() * 0.01).max(1.0) };
                    ui.add(egui::DragValue::new(&mut r.2).speed(step).max_decimals(3));
                }
                if ui.small_button("×").on_hover_text("Take this row away").clicked() {
                    gone = Some(i);
                }
            });
            if matches!(o.kind, Kind::Cuts) && !r.0.is_empty() {
                if let Some(t) = self.tell_cut(&ui.ctx().clone(), s.sample, &s.pop, &r.0, Some(r.2), false) {
                    if let Some(v) = ui.push_id((i, "tells"), |ui| super::tells::show(ui, &t, 24.0)).inner {
                        r.2 = v;
                    }
                }
            }
        }
        if let Some(i) = gone {
            rows.remove(i);
        }
        if rows.is_empty() {
            s.extra.remove(o.key);
        } else {
            s.extra_rows.insert(o.key, rows);
        }
    }

    fn more_cells(&mut self, ui: &mut egui::Ui, o: &More, s: &mut Sheet) {
        let (Some((kinds, _)), Some(mut rows)) = (cols(o.kind), s.cells.remove(o.key)) else { return };
        let chans = self.more_from(Source::Channels, s.sample);
        let tubes = self.more_from(Source::Samples, s.sample);
        let mut gone = None;
        for (i, r) in rows.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                ui.add_space(24.0);
                for (c, (k, v)) in kinds.iter().zip(r.iter_mut()).enumerate() {
                    let mut combo = |ui: &mut egui::Ui, opts: &[(Json, String)], usual: &str| {
                        // a sample is kept as its number, a channel by its name
                        let key = |v: &Json| v.as_str().map_or_else(|| format!("{}", v.as_f64().unwrap_or(0.0)), str::to_string);
                        let words = opts.iter().find(|x| key(&x.0) == *v).map_or(usual, |x| x.1.as_str());
                        theme::combo((i, c)).width(160.0).truncate().selected_text(words).show_ui(ui, |ui| {
                            for (x, t) in opts {
                                ui.selectable_value(v, key(x), t);
                            }
                        });
                    };
                    match k {
                        Col::Tube => combo(ui, &tubes, "Tube"),
                        Col::Chan(usual) => combo(ui, &chans, usual),
                        Col::Word(hint, wide) => {
                            ui.add(egui::TextEdit::singleline(v).hint_text(RichText::new(*hint).color(theme::muted())).desired_width(*wide));
                        }
                        Col::Num(hint) => {
                            ui.add(egui::TextEdit::singleline(v).hint_text(RichText::new(*hint).color(theme::muted())).desired_width(if hint.len() > 8 { 96.0 } else { 60.0 }));
                        }
                    }
                }
                if ui.small_button("×").on_hover_text("Take this row away").clicked() {
                    gone = Some(i);
                }
            });
        }
        if let Some(i) = gone {
            rows.remove(i);
        }
        if rows.is_empty() {
            s.extra.remove(o.key);
        } else {
            s.cells.insert(o.key, rows);
        }
    }

    /// The rows of a setting as its command takes them.
    fn cells_given(&self, o: &More, s: &Sheet) -> Result<Json, String> {
        let Some((kinds, need)) = cols(o.kind) else { return Ok(Json::Null) };
        let rows = s.cells.get(o.key).map_or(&[][..], |r| &r[..]);
        let word = |t: &str| Json::Str(t.trim().to_string());
        for r in rows {
            let bad = kinds.iter().zip(r).enumerate().any(|(i, (k, v))| if v.trim().is_empty() { i < need } else { matches!(k, Col::Num(_)) && number(v).is_none() });
            if bad {
                return Err(format!("Finish or take away the open row of \"{}\".", o.label));
            }
        }
        let n = |t: &str| Json::num(number(t).unwrap_or(0.0));
        Ok(match o.kind {
            Kind::Named => rows.iter().fold(Json::obj(), |j, r| j.with(r[0].trim(), n(&r[1]))),
            Kind::Renamed => rows.iter().fold(Json::obj(), |j, r| j.with(r[0].trim(), word(&r[1]))),
            Kind::Series => {
                let mut j = Json::obj();
                for r in rows {
                    j = j.with(&r[0], Json::Arr(numbers(&r[1]).ok_or(format!("\"{}\": numbers with commas between them.", o.label))?));
                }
                j
            }
            Kind::PanelMarkers => Json::Arr(rows.iter().map(|r| {
                let mut j = Json::obj().with("name", word(&r[0]));
                if !r[1].trim().is_empty() {
                    j = j.with("expression", number(&r[1]).map_or_else(|| Json::Str(r[1].trim().to_lowercase()), Json::num));
                }
                if !r[2].trim().is_empty() {
                    j = j.with("dyes", super::sheet::strs(&listed(&r[2])));
                }
                if r[3].trim().is_empty() { j } else { j.with("importance", n(&r[3])) }
            }).collect()),
            Kind::Pairs => Json::Arr(rows.iter().map(|r| {
                let mut p = vec![word(&r[0]), word(&r[1])];
                if !r[2].trim().is_empty() {
                    p.push(n(&r[2]));
                }
                Json::Arr(p)
            }).collect()),
            Kind::Points => {
                if rows.len() < 3 {
                    return Err(format!("\"{}\": at least three.", o.label));
                }
                Json::Arr(rows.iter().map(|r| Json::Arr(vec![n(&r[0]), n(&r[1])])).collect())
            }
            _ => Json::Arr(rows.iter().map(|r| {
                let key = if let Kind::Stains(k) = o.kind { k } else { "detector" };
                let mut j = Json::obj().with("sample", n(&r[0])).with(key, word(&r[1]));
                for (k, v) in [("negative_max", &r[2]), ("positive_min", &r[3])] {
                    if !v.trim().is_empty() {
                        j = j.with(k, n(v));
                    }
                }
                j
            }).collect()),
        })
    }

    /// What a column says, by sample number. `words`: keep "1" a word, as for a donor.
    fn column_given(&self, column: &str, words: bool) -> Json {
        let v: Vec<(usize, String)> = (0..self.session.samples().len()).filter_map(|i| Some((i, self.fact(i, column)?))).collect();
        let all = !words && v.iter().all(|x| number(&x.1).is_some());
        v.into_iter().fold(Json::obj(), |j, (i, t)| j.with(&i.to_string(), if all { Json::num(number(&t).unwrap_or(0.0)) } else { Json::Str(t) }))
    }

    /// A setting of the newer kinds, as its command takes it.
    fn setting_given(&self, o: &More, s: &Sheet, v: &Json) -> Result<Json, String> {
        let t = v.as_str().unwrap_or_default().trim();
        let say = |what: &str| format!("\"{}\": {what}.", o.label);
        let nums = |g: &[usize]| Json::Arr(g.iter().map(|&i| Json::num(i as f64)).collect());
        Ok(match o.kind {
            Kind::Opt(_) => Json::num(number(t).ok_or_else(|| say("a number"))?),
            Kind::OrAuto(_) if t.eq_ignore_ascii_case("auto") => Json::Str("auto".into()),
            Kind::OrAuto(_) => Json::num(number(t).ok_or_else(|| say("a number, or auto"))?),
            Kind::Words(_) => super::sheet::strs(&listed(t)),
            Kind::Nums(_) => Json::Arr(numbers(t).ok_or_else(|| say("numbers with commas between them"))?),
            Kind::NumOr(_) if v.as_str().is_some() => Json::num(number(t).ok_or_else(|| say("a number, or a column about the samples"))?),
            Kind::Each | Kind::NumOr(_) => {
                let c = v.get("column").and_then(Json::as_str).unwrap_or_default();
                let words = o.key == "subjects";
                let j = self.column_given(c, words);
                let m = j.as_obj().cloned().unwrap_or_default();
                if m.is_empty() {
                    return Err(say("this column is empty"));
                }
                if !words && m.values().any(|x| x.as_f64().is_none()) {
                    return Err(say("this column does not hold numbers only"));
                }
                j
            }
            Kind::Table => v.as_arr().unwrap_or(&[]).iter().filter_map(Json::as_str).fold(Json::obj(), |j, c| j.with(c, self.column_given(c, false))),
            Kind::Visits => {
                let (Some(who), Some(when)) = (v.get("subject").and_then(Json::as_str), v.get("time").and_then(Json::as_str)) else { return Err(say("choose the subject and the day")) };
                let mut out = Vec::new();
                for i in 0..self.session.samples().len() {
                    let (Some(a), Some(b)) = (self.fact(i, who), self.fact(i, when)) else { continue };
                    let b = number(&b).ok_or_else(|| say("the day must be a number"))?;
                    out.push(Json::obj().with("sample", Json::num(i as f64)).with("subject", Json::Str(a)).with("time", Json::num(b)));
                }
                if out.is_empty() {
                    return Err(say("no sample has both"));
                }
                Json::Arr(out)
            }
            Kind::Groups2 | Kind::GroupSets => {
                let sets = self.split_by(v.get("by").and_then(Json::as_str).unwrap_or_default());
                let on: Vec<&(String, Vec<usize>)> = v.get("on").and_then(Json::as_arr).unwrap_or(&[]).iter().filter_map(Json::as_str).filter_map(|n| sets.iter().find(|g| g.0 == n)).collect();
                if on.is_empty() {
                    return Err(say("tick what is compared"));
                }
                if matches!(o.kind, Kind::GroupSets) {
                    Json::Arr(on.iter().map(|g| nums(&g.1)).collect())
                } else if o.key == "train_on" {
                    on.iter().fold(Json::obj(), |j, g| j.with(&g.0, nums(&g.1)))
                } else {
                    // a list keeps the order: the first is the reference
                    Json::Arr(on.iter().map(|g| Json::obj().with("name", Json::Str(g.0.clone())).with("samples", nums(&g.1))).collect())
                }
            }
            // "4" chosen from a list is the number 4
            Kind::Pick(_) => t.parse::<f64>().map_or_else(|_| v.clone(), Json::num),
            k if cols(k).is_some() => self.cells_given(o, s)?,
            _ => v.clone(),
        })
    }

    /// The input of a command shown in full: what was changed, what the window is about, and what must be given.
    fn full_input(&self, i: usize, s: &Sheet) -> Result<Json, String> {
        let f = &super::sheet_full::FULL[i];
        let mut o = Json::obj();
        for x in (f.rows)().into_iter().filter(|x| means(f.tool, x.key, s)) {
            let v = match (x.kind, s.extra.get(x.key)) {
                (Kind::ThisSample, _) if !self.session.samples().is_empty() => Some(Json::num(s.sample as f64)),
                (Kind::ThisPop, _) if !self.session.samples().is_empty() => Some(super::sheet::strs(&s.pop)),
                (_, Some(v)) => match x.kind {
                    Kind::Cuts | Kind::Spread | Kind::Tubes => Some(rows_given(&x, s)?),
                    _ => Some(self.setting_given(&x, s, v)?),
                },
                // the window shows these as set, so the command is told
                (Kind::Flag(true), None) => Some(Json::Bool(true)),
                (Kind::Flag(false), None) if f.need.contains(&x.key) => Some(Json::Bool(false)),
                (Kind::Pick(p), None) if f.need.contains(&x.key) => Some(p[0].0.parse::<f64>().map_or_else(|_| Json::Str(p[0].0.into()), Json::num)),
                (Kind::OrAuto(t), None) if f.need.contains(&x.key) => t.parse::<f64>().ok().map(Json::num),
                (Kind::Num(_, _, _, Some(v)), None) if f.need.contains(&x.key) => Some(Json::num(v)),
                _ => None,
            };
            match v {
                Some(v) => {
                    if matches!(x.kind, Kind::Save(..)) {
                        // the save dialog asked before it gave a file that exists
                        if crate::assist::tools::takes(f.tool, "overwrite") {
                            o = o.with("overwrite", Json::Bool(true));
                        }
                    }
                    o = o.with(x.key, v);
                }
                None if f.need.contains(&x.key) => return Err(format!("Choose \"{}\".", x.label)),
                None => {}
            }
        }
        // naming the subjects says that the samples are pairs
        if f.tool == "compare_groups" && (o.get("subjects").is_some() || o.get("subject_keyword").is_some()) {
            o = o.with("paired", Json::Bool(true));
        }
        Ok(o)
    }

    /// The command's input with the settings changed under "More settings".
    pub fn sheet_input(&self, w: Work, s: &Sheet) -> Result<Json, String> {
        if let Work::Full(i) = w {
            return self.full_input(i, s);
        }
        let mut o = self.sheet_fields(w, s)?;
        for x in more_of(w, s.on.contains("deep")) {
            let Some(v) = s.extra.get(x.key) else { continue };
            let v = if matches!(x.kind, Kind::Cuts | Kind::Spread | Kind::Tubes) { rows_given(&x, s)? } else { v.clone() };
            o = o.with(x.key, v);
        }
        Ok(o)
    }
}

/// Whether a setting of a full window means something with what is chosen in it.
fn means(tool: &str, key: &str, s: &Sheet) -> bool {
    let Some(d) = super::sheet_full::decides(tool) else { return true };
    let usual = super::sheet_full::FULL.iter().find(|f| f.tool == tool).and_then(|f| (f.rows)().into_iter().find(|m| m.key == d)).and_then(|m| if let Kind::Pick(p) = m.kind { Some(p[0].0) } else { None });
    let choice = s.extra.get(d).and_then(Json::as_str).or(usual).unwrap_or_default();
    super::sheet_full::fits(tool, key, choice)
}

/// Rows with a number: cuts, spreading, tubes.
fn rows_given(x: &More, s: &Sheet) -> Result<Json, String> {
    let rows = s.extra_rows.get(x.key).map_or(&[][..], |r| &r[..]);
    if rows.iter().any(|r| r.0.is_empty() || (r.1.is_empty() && matches!(x.kind, Kind::Spread))) {
        return Err(format!("Finish or take away the open row of \"{}\".", x.label));
    }
    Ok(match x.kind {
        Kind::Cuts => rows.iter().fold(Json::obj(), |o, r| o.with(&r.0, Json::num(r.2))),
        Kind::Spread => rows.iter().fold(Json::obj(), |o, r| {
            let to = o.get(&r.0).cloned().unwrap_or_else(Json::obj).with(&r.1, Json::num(r.2));
            o.with(&r.0, to)
        }),
        _ => Json::Arr(rows.iter().map(|r| {
            let t = Json::obj().with("sample", Json::num(r.0.parse().unwrap_or(0.0)));
            if r.1.is_empty() { t } else { t.with("detector", Json::Str(r.1.clone())) }
        }).collect()),
    })
}

/// Options a sheet covers another way, or that mean nothing in a window.
#[cfg(test)]
pub(super) const OTHERWISE: &[(&str, &str, &str)] = &[
    ("create_formula_channel", "remove", "Remove beside each formula made so far"),
    ("train_image_classifier", "device", "this build has one"),
    ("annotate_cells", "sample", "samples"),
    ("compare_to_control", "sample", "samples"),
    ("edge_events", "sample", "samples"),
    ("check_compensation_references", "picture", "always shown"),
    ("save_certificate", "overwrite", "asked by the save dialog"),
    ("replay_analysis", "files", "File ▸ Load FCS files"),
    ("replay_analysis", "include_reads", "beside Go on after a step that fails"),
    ("replay_analysis", "keep_going", "Go on after a step that fails"),
    ("scale_rules", "on", "Axes leave out a few far outliers"),
    ("scale_rules", "channel", "Fit one channel's scale"),
    ("scale_rules", "population", "Fit one channel's scale"),
    ("apply_compensation", "detectors", "a matrix typed or opened in the editor, then \"The one in the editor\""),
    ("apply_compensation", "spillover", "a matrix typed or opened in the editor, then \"The one in the editor\""),
    ("assign_panel", "signatures", "the single stains of the samples, or the dye library in Panel Builder"),
];
