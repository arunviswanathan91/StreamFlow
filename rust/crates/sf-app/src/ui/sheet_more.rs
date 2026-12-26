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
}

pub(super) struct More {
    pub key: &'static str,
    pub label: &'static str,
    pub tip: &'static str,
    pub kind: Kind,
}

const fn m(key: &'static str, label: &'static str, tip: &'static str, kind: Kind) -> More {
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
        let list = more_of(w, s.on.contains("deep"));
        if list.is_empty() {
            return;
        }
        let set = list.iter().filter(|m| s.extra.contains_key(m.key)).count();
        ui.add_space(4.0);
        let title = if set == 0 { "More settings".to_string() } else { format!("More settings ({set} changed)") };
        let mut head = egui::CollapsingHeader::new(title).id_salt(("sheet_more", w));
        if s.on.contains("more open") {
            head = head.default_open(true);
        }
        head.show(ui, |ui| {
            for o in &list {
                ui.horizontal(|ui| {
                    ui.push_id(o.key, |ui| self.more_row(ui, o, s));
                    if s.extra.contains_key(o.key) && ui.small_button("↺").on_hover_text("Back to the usual setting").clicked() {
                        s.extra.remove(o.key);
                        s.extra_rows.remove(o.key);
                    }
                });
                if matches!(o.kind, Kind::Cuts | Kind::Spread | Kind::Tubes) {
                    ui.push_id((o.key, "rows"), |ui| self.more_rows(ui, o, s));
                }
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
                if ui.add(egui::TextEdit::singleline(&mut t).hint_text(usual).desired_width(200.0)).changed() {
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
            Kind::Cuts | Kind::Spread | Kind::Tubes => {
                if ui.button("Add…").clicked() {
                    s.extra_rows.entry(o.key).or_default().push((String::new(), String::new(), 0.0));
                    s.extra.insert(o.key, Json::Null);
                }
            }
            Kind::Flag(_) => {}
        }
        match new {
            Some(Json::Arr(v)) if v.is_empty() => {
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

    /// The command's input with the settings changed under "More settings".
    pub fn sheet_input(&self, w: Work, s: &Sheet) -> Result<Json, String> {
        let mut o = self.sheet_fields(w, s)?;
        for x in more_of(w, s.on.contains("deep")) {
            let Some(v) = s.extra.get(x.key) else { continue };
            let rows = s.extra_rows.get(x.key).map_or(&[][..], |r| &r[..]);
            let v = match x.kind {
                Kind::Cuts | Kind::Spread | Kind::Tubes => {
                    if rows.iter().any(|r| r.0.is_empty() || (r.1.is_empty() && matches!(x.kind, Kind::Spread))) {
                        return Err(format!("Finish or take away the open row of \"{}\".", x.label));
                    }
                    match x.kind {
                        Kind::Cuts => rows.iter().fold(Json::obj(), |o, r| o.with(&r.0, Json::num(r.2))),
                        Kind::Spread => rows.iter().fold(Json::obj(), |o, r| {
                            let to = o.get(&r.0).cloned().unwrap_or_else(Json::obj).with(&r.1, Json::num(r.2));
                            o.with(&r.0, to)
                        }),
                        _ => Json::Arr(rows.iter().map(|r| {
                            let t = Json::obj().with("sample", Json::num(r.0.parse().unwrap_or(0.0)));
                            if r.1.is_empty() { t } else { t.with("detector", Json::Str(r.1.clone())) }
                        }).collect()),
                    }
                }
                _ => v.clone(),
            };
            o = o.with(x.key, v);
        }
        Ok(o)
    }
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
];
