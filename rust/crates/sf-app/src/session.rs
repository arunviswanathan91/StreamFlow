//! Application state without any GUI types: loaded samples, one gating tree per sample, cached
//! evaluation, open graph windows, and the operations the UI invokes. Everything here is unit-tested.
//!
//! Invariants kept from the Java app's bug log:
//! * **Golden invariant** — [`Session::open_population`] works for a population at ANY nesting depth; it
//!   only looks the node up in the tree, never walks a bounded path (BUG list: depth guards).
//! * Applying a gate to all samples replaces a same-named sibling instead of stacking a duplicate (BUG-15).
//! * A missing channel in a gate never breaks the rest of the evaluation (BUG-01): it is a warning.
//! * Deleting a population closes the graph windows that were showing it or anything beneath it.

use crate::density::Range;
use crate::drawing::{to_gate, Drawing, Shape, Tool};
use crate::density::PlotKind;
use crate::sample::CompInfo;
use sf_core::compensation::Mode;
use sf_core::json::Json;
use sf_core::scale::ScaleSpec;
use sf_gating::workspace::{workspace_from_json, workspace_to_json, SampleGates};
use sf_gating::{Evaluation, EventView, GateKind, GateTree, NodeId, NodeKind, NodeMeta};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

pub use crate::sample::LoadedSample;

mod gate_tools;
mod groups;
mod naming;
mod shared;
mod shared_axes;
pub mod legacy_gain;
pub mod legacy_log;
pub mod template;
pub mod wsp_export;
pub use gate_tools::CurlyMade;
pub use groups::{Applied, DrawTarget, GateOwner, Group, GroupDelete, ALL_SAMPLES};
pub use shared::{Reached, Sharing};
mod cells;
pub use cells::{read_cells, read_expected, Before, Fits, Hope, InNoGate, OnLine, Passed, Want, EDGE_PCT};

/// A short display name for a channel: `Comp-BV421-A` -> `BV421`, `FITC-A` -> `FITC`.
/// A Boolean expression with its population references moved through `map` (`None` when one was not carried over).
fn remap_expr(e: &sf_gating::BoolExpr, map: &HashMap<NodeId, NodeId>) -> Option<sf_gating::BoolExpr> {
    use sf_gating::BoolExpr as B;
    Some(match e {
        B::Ref(n) => B::Ref(*map.get(n)?),
        B::And(v) => B::And(v.iter().map(|x| remap_expr(x, map)).collect::<Option<_>>()?),
        B::Or(v) => B::Or(v.iter().map(|x| remap_expr(x, map)).collect::<Option<_>>()?),
        B::Not(x) => B::Not(Box::new(remap_expr(x, map)?)),
    })
}

pub fn short_name(channel: &str) -> String {
    let c = channel.strip_prefix(crate::sample::COMP_PREFIX).unwrap_or(channel);
    c.strip_suffix("-A").or_else(|| c.strip_suffix("-H")).or_else(|| c.strip_suffix("-W")).unwrap_or(c).to_string()
}

/// A metal channel of a mass cytometer, by its name: `(Pd102)Di`, `Ir191Di`, `Yb176Dd`, `106Pd_S100B_(Pd106Di)`, or
/// one of these compensated.
pub fn is_mass_channel(channel: &str) -> bool {
    let c = channel.strip_prefix(crate::sample::COMP_PREFIX).unwrap_or(channel);
    // some programs write the marker first and the metal behind it in brackets
    let c = c.strip_suffix(')').and_then(|c| c.rsplit_once('(')).map_or(c, |(_, metal)| metal).replace(['(', ')'], "");
    let Some(c) = c.strip_suffix("Di").or_else(|| c.strip_suffix("Dd")) else { return false };
    let mass = c.trim_start_matches(|x: char| x.is_ascii_alphabetic());
    c.len() > mass.len() && (2..=3).contains(&mass.len()) && mass.bytes().all(|b| b.is_ascii_digit())
}

/// The scale a channel is shown on by default: scatter/time and numbers that name something (image and object
/// numbers, a class) linear, fluorescence logicle.
pub fn default_scale(channel: &str, range: f64) -> ScaleSpec {
    let up = sf_core::paramclass::upper_name(channel);
    if is_mass_channel(channel) {
        return ScaleSpec::Arcsinh { cofactor: 5.0 }; // ion counts: the standard of the field (Bendall et al. 2011)
    }
    // what a mass cytometer writes about each ion cloud besides the metals
    if matches!(up.as_str(), "EVENT_LENGTH" | "CENTER" | "OFFSET") {
        return ScaleSpec::Identity;
    }
    // Beckman Coulter's "SS Log": the log detector is there to be read on a log axis
    let log_scatter = sf_core::paramclass::coulter_scatter(channel).is_some() && channel.to_ascii_uppercase().contains("LOG");
    if log_scatter {
        return ScaleSpec::Logicle { t: range.max(262_144.0), w: 0.5, m: 4.5, a: 0.0 };
    }
    if matches!(up.as_str(), "IMAGE NUMBER" | "OBJECT NUMBER" | "CLASS") || up.starts_with("MAP-") || up.starts_with(&crate::imaging::IMG_PREFIX.to_ascii_uppercase()) || up.contains("FSC") || up.contains("SSC") || up.contains("TIME") || up.contains("WIDTH") || up.ends_with("-W") || up.ends_with("-H") && up.starts_with("FSC") {
        ScaleSpec::Identity
    } else {
        ScaleSpec::Logicle { t: range.max(262_144.0), w: 0.5, m: 4.5, a: 0.0 }
    }
}

/// The span an axis covers for the values on it (display units, finite, at least one). `robust`: the whole population
/// except a few events far beyond the rest (FR-16: one event at -5.5 M squeezed every cell into a line), that is the
/// 0.1..99.9 % range widened by half its span, capped at the real smallest and largest value.
pub fn axis_span(mut v: Vec<f64>, robust: bool) -> (f64, f64) {
    if !robust {
        return v.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), &x| (lo.min(x), hi.max(x)));
    }
    let n = v.len();
    let k = (n - 1) / 1000;
    let mut nth = |i: usize| *v.select_nth_unstable_by(i, f64::total_cmp).1;
    let (min, max, q0, q1) = (nth(0), nth(n - 1), nth(k), nth(n - 1 - k));
    let span = (q1 - q0).max(f64::MIN_POSITIVE);
    ((q0 - 0.5 * span).max(min), (q1 + 0.5 * span).min(max))
}

/// One undoable state of a sample's gating (tree plus per-population view data).
#[derive(Clone)]
struct Snap {
    tree: GateTree,
    meta: HashMap<NodeId, NodeMeta>,
    /// For a step that also changed the sample's compensation: the compensation to go back to (`None` inside =
    /// not compensated). Steps that leave compensation alone carry `None`.
    comp: Option<Option<(CompInfo, Mode)>>,
    /// When the step was made, counted across every sample: the newest step of the whole session is the one with the
    /// largest number (what an agent's undo without a sample takes back).
    seq: u64,
    /// The actions it belongs to: steps of one action on other samples carry the same number (see `shared`).
    acts: Vec<u64>,
}

const HISTORY: usize = 60;

struct SampleState {
    tree: GateTree,
    meta: HashMap<NodeId, NodeMeta>,
    version: u64,
    cache: Option<(u64, Evaluation)>,
    undo: Vec<Snap>,
    redo: Vec<Snap>,
    /// Steps put on the undo list so far, minus those taken off (discarded, undone): an action touching other samples
    /// several times counts them to fold them into one undo step there (see `apply_new_gates`).
    snaps: u64,
}

/// The operation of a Boolean population.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoolOp {
    And,
    Or,
    Not,
}

#[derive(Debug, Clone)]
pub struct GraphWindow {
    pub id: u64,
    pub sample: usize,
    pub node: NodeId,
    pub x_chan: String,
    pub y_chan: String,
    pub x_scale: ScaleSpec,
    pub y_scale: ScaleSpec,
    pub tool: Tool,
    pub drawing: Drawing,
    pub status: String,
    pub kind: PlotKind,
}

/// A fluorescence-minus-one reference level: where the control's signal ends in one channel.
#[derive(Debug, Clone, PartialEq)]
pub struct Fmo {
    /// In raw channel units (the line is drawn at the level's position on whatever scale a plot uses).
    pub level: f64,
    /// Where it came from, e.g. `FMO CD25.fcs · Lymphocytes ▸ CD3+`.
    pub source: String,
    /// Events the percentile was taken over.
    pub n: usize,
    pub percentile: f64,
}

pub struct Session {
    samples: Vec<LoadedSample>,
    states: Vec<SampleState>,
    pub windows: Vec<GraphWindow>,
    next_window: u64,
    pub selected: Option<(usize, NodeId)>,
    /// Messages for the status bar / log (load problems, evaluation warnings...).
    pub log: Vec<String>,
    fmo: BTreeMap<String, Fmo>,
    /// Marker names typed by the user, by channel (`BV711-A` -> `CD45`). An empty name hides the file's own label.
    markers: BTreeMap<String, String>,
    /// Where a population's gate label was dragged to: an offset from its usual place as a fraction of the plot's
    /// width and height (so it lands alike on screen and in an export of any size), by population path (the same on
    /// every sample, as in FlowJo), saved with the workspace.
    pub label_offsets: BTreeMap<Vec<String>, (f32, f32)>,
    /// The statistics shown under each population's gate name, by population path (every sample), saved.
    pub gate_stats: BTreeMap<Vec<String>, Vec<crate::stats_table::GateStat>>,
    /// How the pooled map attached to the samples (`Map-1` / `Map-2`) was made, in words, for the methods text.
    pub map_info: Option<String>,
    /// The markers the map was made from and their arcsinh cofactor (0 = none): what a map population is learned on.
    pub map_features: Vec<String>,
    pub map_cofactor: f64,
    /// Sample groups (besides the built-in All Samples) and the gates they own.
    pub groups: Vec<Group>,
    pub applied: Vec<Applied>,
    /// Where a newly drawn gate goes.
    pub draw_target: DrawTarget,
    /// Whether gates owned by All Samples move together in every sample.
    pub all_synced: bool,
    /// The share of its parent the user expects of a population (path, from %, to %), checked in every sample.
    expected: BTreeMap<Vec<String>, (f64, f64)>,
    spans: cells::Spans,
    /// Asked before any file a workspace (`.sfw` / `.wsp`) refers to is touched; set while an AI agent opens a
    /// workspace so the files it names stay inside the folders the user allows agents to read.
    pub load_guard: Option<LoadGuard>,
    /// The batch normalisation whose `Norm-` channels the samples carry (saved with the workspace).
    pub norm: Option<crate::batch_norm::NormSetup>,
    /// Formula channels (`Fx-`), computed on every sample in this order (one may read an earlier one).
    pub formulas: Vec<crate::formula::Formula>,
    /// The spillover spreading last measured from single-stain controls (the compensation wizard), for virtual FMOs.
    /// Kept for this session only.
    pub spread: Option<Spread>,
    /// The number of the last undo step made on any sample (see `Snap::seq`).
    undo_seq: u64,
    actions: shared::Actions,
    /// Per-event images linked to the samples, image sets and trained image classifiers (plan I1, I7, I8).
    pub images: crate::imaging::Images,
    /// Default scales the scaling rules gave channels of this workspace (plan I4), by channel name; saved with the
    /// workspace so it reopens the same whatever the rules are by then. A channel not here gets [`default_scale`].
    pub scale_defaults: BTreeMap<String, ScaleSpec>,
    /// Channels of `scale_defaults` whose width had too few negatives to be measured: the next file may still set it.
    pub scale_guessed: std::collections::BTreeSet<String>,
    /// What applying the rules worked out or assumed (W from the negatives, a rule skipped), for the user to read.
    pub scale_notes: Vec<String>,
    /// Fitting a plot uses the robust range (0.1-99.9 % of the events, widened) instead of every event's full extent:
    /// one far-off event then no longer squeezes the rest (FR-16). On by default; off shows every event. Saved with
    /// the workspace as `auto_range` ("robust" or "all").
    pub robust_range: bool,
    /// What the user wrote about the samples: columns such as donor or day, each value by sample name.
    pub about: Vec<(String, BTreeMap<String, String>)>,
    /// What the opened workspace holds for samples whose files could not be opened, by sample name and exactly as
    /// saved: written back on saving, and given to the sample when its file is loaded.
    waiting: BTreeMap<String, Json>,
}

/// The parts of a workspace file kept per sample, as (section, name inside [`Session::waiting`]).
const PER_SAMPLE: [(&str, &str); 4] = [("gates", "gates"), ("compensation", "compensation"), ("maps", "map"), ("unmixed", "unmixed")];

/// Spillover spreading coefficients: `values[k * d + j]` is the noise SD detector `k`'s dye adds to detector `j`
/// per square root of its intensity, after compensation (Nguyen et al. 2013).
#[derive(Debug, Clone, PartialEq)]
pub struct Spread {
    pub detectors: Vec<String>,
    pub values: Vec<f64>,
    pub source: String,
}

/// Allows (`Ok`) or refuses (`Err(reason)`) a file a workspace refers to.
pub type LoadGuard = Box<dyn Fn(&Path) -> Result<(), String> + Send + Sync>;

/// True for a path a workspace may make the app open: an absolute path on a local drive (`C:\...`). Never
/// a network share (`\\server\share`, which Windows answers with the user's NTLM credentials), a device
/// path (`\\?\`, `\\.\`) or an NTFS stream (`file:stream`). Decided from the text alone: nothing is
/// touched on disk or on the network.
pub fn is_plain_local_path(p: &Path) -> bool {
    let s = p.to_string_lossy();
    let b = s.as_bytes();
    let sep = |c: u8| c == b'/' || c == b'\\';
    if b.len() >= 2 && sep(b[0]) && sep(b[1]) {
        return false;
    }
    if cfg!(windows) {
        b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && sep(b[2]) && !s[2..].contains(':')
    } else {
        p.is_absolute()
    }
}

impl Session {
    /// `Ok` unless the [`Session::load_guard`] refuses `p`.
    pub fn guard_load(&self, p: &Path) -> Result<(), String> {
        self.load_guard.as_ref().map_or(Ok(()), |g| g(p))
    }
}

impl Default for Session {
    fn default() -> Self {
        Session::new()
    }
}

impl Session {
    pub fn new() -> Session {
        Session { samples: vec![], states: vec![], windows: vec![], next_window: 1, selected: None, log: vec![], fmo: BTreeMap::new(), markers: BTreeMap::new(), label_offsets: BTreeMap::new(), gate_stats: BTreeMap::new(), map_info: None, map_features: vec![], map_cofactor: 150.0, groups: vec![], applied: vec![], draw_target: DrawTarget::default(), all_synced: false, expected: BTreeMap::new(), spans: Default::default(), load_guard: None, norm: None, formulas: vec![], spread: None, undo_seq: 0, actions: Default::default(), images: Default::default(), scale_defaults: BTreeMap::new(), scale_guessed: Default::default(), scale_notes: vec![], robust_range: true, about: vec![], waiting: BTreeMap::new() }
    }

    pub fn samples(&self) -> &[LoadedSample] {
        &self.samples
    }

    /// Every loaded sample but `out`, taken from the session (which is left without samples: see `App::take_out`).
    pub(crate) fn take_samples_but(&mut self, out: usize) -> Vec<LoadedSample> {
        self.states.clear();
        self.windows.clear();
        self.selected = None;
        std::mem::take(&mut self.samples).into_iter().enumerate().filter(|(i, _)| *i != out).map(|(_, s)| s).collect()
    }

    /// Give up what is kept for a sample whose file is not loaded.
    pub(crate) fn forget_waiting(&mut self, name: &str) {
        self.waiting.remove(name);
        for g in &mut self.groups {
            g.members.retain(|m| m != name);
        }
        for a in &mut self.applied {
            a.own.retain(|m| m != name);
        }
        for (_, values) in &mut self.about {
            values.remove(name);
        }
    }

    pub fn add_sample(&mut self, s: LoadedSample) -> usize {
        self.samples.push(s);
        self.states.push(SampleState { tree: GateTree::new("All Events"), meta: HashMap::new(), version: 0, cache: None, undo: vec![], redo: vec![], snaps: 0 });
        let i = self.samples.len() - 1;
        if !self.formulas.is_empty() {
            let _ = self.refresh_formulas(i);
        }
        // the user's scaling rules decide the default scale of channels this workspace has not seen yet
        let rules = crate::scale_rules::current();
        if !rules.is_empty() {
            let notes = self.apply_scale_rules(&rules, i, &[i]);
            self.scale_notes.extend(notes);
        }
        i
    }

    /// Apply scaling rules to sample `i`'s channels that have no measured default yet: the first matching rule gives
    /// each its default scale. A width the rule wants from the data is estimated from the samples of `pool` together
    /// (sorted B cells hold no CD19-negative value; the other tubes do). Returns what was worked out, one line per channel.
    pub fn apply_scale_rules(&mut self, rules: &[sf_core::scalerules::ScaleRule], i: usize, pool: &[usize]) -> Vec<String> {
        let s = &self.samples[i];
        let cyt = s.cytometer();
        let classes = s.param_classes();
        let mut out = Vec::new();
        for (c, name) in s.channels.iter().enumerate() {
            let decided = self.scale_defaults.contains_key(name);
            if decided && (pool.len() > 1 || !self.scale_guessed.contains(name)) {
                continue;
            }
            // evenly spaced events, at most about 200,000 in all, so a large workspace stays quick
            let from: Vec<(&LoadedSample, usize, usize)> = pool.iter().filter_map(|&k| self.samples.get(k)).filter_map(|x| Some((x, x.channels.iter().position(|n| n == name)?, x.channels.len()))).collect();
            let step = from.iter().map(|f| f.0.n_events).sum::<usize>().div_ceil(200_000).max(1);
            let values: Vec<f64> = from.iter().flat_map(|&(x, k, w)| (0..x.n_events).step_by(step).map(move |r| x.events[r * w + k] as f64)).collect();
            if let Some(r) = sf_core::scalerules::resolve(rules, name, &cyt, classes[c], s.ranges[c], Some(&values)) {
                out.push(format!("{name}: rule {} -> {}{}", r.rule + 1, r.spec.to_text(), if r.notes.is_empty() { String::new() } else { format!(" ({})", r.notes.join("; ")) }));
                if r.guessed {
                    if decided {
                        out.pop(); // still nothing to measure it from, and that was said before
                    }
                    self.scale_guessed.insert(name.clone());
                } else {
                    self.scale_guessed.remove(name);
                }
                self.scale_defaults.insert(name.clone(), r.spec);
            }
        }
        out
    }

    /// The scale a channel of sample `i` opens on: the one the scaling rules gave this workspace, else the built-in
    /// [`default_scale`].
    pub fn default_scale_of(&self, i: usize, channel: &str) -> ScaleSpec {
        if let Some(s) = self.scale_defaults.get(channel) {
            return s.clone();
        }
        let range = self.samples.get(i).map_or(262_144.0, |s| s.range_of(channel));
        default_scale(channel, range)
    }

    /// Scatter under Beckman Coulter's names (0.10.0) and metals (0.10.0) stood on a logicle axis in earlier versions.
    /// Where the gates of a workspace were drawn on it, the channel keeps that axis there, so each gate stays in sight
    /// on its own plot and new gates join the old ones.
    pub fn keep_drawn_scales(&mut self) {
        let mut drawn: BTreeMap<String, ScaleSpec> = BTreeMap::new();
        for (i, st) in self.states.iter().enumerate() {
            for n in st.tree.self_and_descendants(GateTree::ROOT).unwrap_or_default() {
                let Ok(NodeKind::Gate(g)) = st.tree.kind(n) else { continue };
                for (c, s) in std::iter::once((&g.x_chan, &g.x_scale)).chain(g.y_chan.as_ref().map(|y| (y, &g.y_scale))) {
                    let was = matches!(s, ScaleSpec::Logicle { w, m, a, .. } if (*w, *m, *a) == (0.5, 4.5, 0.0));
                    let moved = is_mass_channel(c) || sf_core::paramclass::coulter_scatter(c).is_some();
                    if was && moved && self.samples[i].channel_index(c).is_some() && !drawn.contains_key(c) {
                        drawn.insert(c.clone(), s.clone());
                    }
                }
            }
        }
        for (c, s) in drawn {
            self.scale_defaults.entry(c).or_insert(s);
        }
    }

    /// A formula's reference as a column of sample `i`: a channel by name (any case), else the channel of that
    /// marker, preferring the compensated (`Comp-`) or unmixed (`Unmix-`) one when the detector has several.
    pub fn formula_column(&self, i: usize, r: &str) -> Result<usize, String> {
        let s = &self.samples[i];
        if let Some(c) = s.channels.iter().position(|c| c.eq_ignore_ascii_case(r)) {
            return Ok(c);
        }
        let hits: Vec<usize> = (0..s.channels.len()).filter(|&c| self.marker(&s.channels[c]).is_some_and(|m| m.eq_ignore_ascii_case(r))).collect();
        let pick = |pre: &str| hits.iter().copied().filter(|&c| s.channels[c].starts_with(pre)).collect::<Vec<_>>();
        for set in [pick(crate::sample::COMP_PREFIX), pick("Unmix-"), hits.clone()] {
            match set.len() {
                0 => continue,
                1 => return Ok(set[0]),
                _ => return Err(format!("[{r}] is the marker of several channels in {} ({}); name the channel", s.name, set.iter().map(|&c| s.channels[c].as_str()).collect::<Vec<_>>().join(", "))),
            }
        }
        Err(format!("{} has no channel or marker [{r}]", s.name))
    }

    /// Recompute every formula channel of sample `i` from its current channels. Returns one note per formula
    /// that could not be made there (a channel the sample does not have).
    pub fn refresh_formulas(&mut self, i: usize) -> Vec<String> {
        self.samples[i].clear_formulas();
        let mut notes = Vec::new();
        for f in self.formulas.clone() {
            let col = f.evaluate(&self.samples[i], &|r| self.formula_column(i, r));
            match col.and_then(|v| self.samples[i].push_formula(f.channel(), f.expression.clone(), v)) {
                Ok(()) => {}
                Err(e) => notes.push(format!("{}: {} not made: {e}", self.samples[i].name, f.channel())),
            }
        }
        self.touch(i);
        notes
    }

    /// Replace the formula channels of every sample. Returns notes for samples where one could not be made.
    pub fn set_formulas(&mut self, formulas: Vec<crate::formula::Formula>) -> Vec<String> {
        self.formulas = formulas;
        (0..self.samples.len()).flat_map(|i| self.refresh_formulas(i)).collect()
    }

    /// Attach image-feature channels (`Img-...`, names already prefixed) to sample `i`, replacing earlier ones; gates
    /// and formula channels on them follow.
    pub fn set_image_features(&mut self, i: usize, names: Vec<String>, cols: Vec<Vec<f32>>) -> Result<(), String> {
        self.samples[i].set_image_features(names, cols)?;
        self.columns_changed(i);
        Ok(())
    }

    /// Event `row`'s image of sample `i` (cached; "No image data: ..." when it has none).
    pub fn event_image(&mut self, i: usize, row: usize) -> Result<std::sync::Arc<crate::imaging::EventImage>, String> {
        let s = self.samples.get(i).ok_or("no such sample")?;
        self.images.image(s, row)
    }

    /// Event `row`'s image of sample `i` for a pass over many events: from the cache when it is there, otherwise read
    /// without being kept (see [`crate::imaging::Images::image_once`]).
    pub fn event_image_once(&self, i: usize, row: usize) -> Result<std::sync::Arc<crate::imaging::EventImage>, String> {
        let s = self.samples.get(i).ok_or("no such sample")?;
        self.images.image_once(s, row)
    }

    /// A second window on the same population and axes as `from` (an Image Wall beside its plot).
    pub fn open_window_like(&mut self, from: &GraphWindow) -> u64 {
        let id = self.next_window;
        self.next_window += 1;
        self.windows.push(GraphWindow { id, drawing: Drawing::default(), status: String::new(), ..from.clone() });
        id
    }

    /// The image links, sets and every sample's `Img-` channels, for the workspace file.
    fn images_json(&self) -> Json {
        let mut feats = Json::obj();
        for s in &self.samples {
            let cols: Vec<usize> = (0..s.channels.len()).filter(|&c| c >= s.n_base && s.channels[c].starts_with(crate::imaging::IMG_PREFIX)).collect();
            if cols.is_empty() {
                continue;
            }
            let d = s.channels.len();
            let list: Vec<Json> = cols.iter().map(|&c| Json::obj().with("name", Json::Str(s.channels[c].clone())).with("f32le", Json::Str(crate::imaging::encode_f32((0..s.n_events).map(|r| s.events[r * d + c]))))).collect();
            feats = feats.with(&s.name, Json::Arr(list));
        }
        for (name, w) in &self.waiting {
            if let Some(f) = w.get("features") {
                feats = feats.with(name, f.clone());
            }
        }
        self.images.to_json().with("features", feats)
    }

    /// Restore what [`Session::images_json`] wrote; notes for what could not be.
    fn read_images_json(&mut self, doc: Option<&Json>) -> Vec<String> {
        let Some(doc) = doc else {
            self.images = Default::default();
            for i in 0..self.samples.len() {
                self.samples[i].clear_image_features();
            }
            return vec![];
        };
        let mut notes = self.images.read_json(doc, &self.samples);
        for i in 0..self.samples.len() {
            self.samples[i].clear_image_features();
            let name = self.samples[i].name.clone();
            let Some(list) = doc.get("features").and_then(|f| f.get(&name)).and_then(Json::as_arr) else { continue };
            self.image_features_from_json(i, list, &mut notes);
        }
        notes
    }

    /// After a sample's channels change: its formula channels follow, then its gates are re-evaluated.
    fn columns_changed(&mut self, i: usize) {
        if self.formulas.is_empty() {
            self.touch(i);
        } else {
            let _ = self.refresh_formulas(i);
        }
    }

    /// Load an FCS file, or open a folder of images / an Amnis `.cif` or `.rif` as a sample of its own.
    /// `name` is the sample wanted when the file holds several runs.
    pub fn load_any(&mut self, path: &Path, name: &str) -> Result<usize, String> {
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        if !path.is_dir() && ext != "cif" && ext != "rif" {
            return self.load_fcs_named(path, name);
        }
        let is = crate::imaging::open_image_sample(path, &[])?;
        if let Some(i) = self.samples.iter().position(|x| x.name == is.sample.name) {
            return Err(format!("a sample named '{}' is already loaded (#{i})", is.sample.name));
        }
        let name = is.sample.name.clone();
        let i = self.add_sample(is.sample);
        self.images.links.insert(name, is.link);
        self.give_waiting(i);
        Ok(i)
    }

    /// Every run of a file, each as a sample; the index of the first one added.
    pub fn load_fcs(&mut self, path: &Path) -> Result<usize, String> {
        let (all, notes) = LoadedSample::datasets(path)?;
        let first = all[0].name.clone();
        let (mut added, mut refused) = (None, String::new());
        for s in all {
            match self.take_loaded(s) {
                Ok(i) => added = added.or(Some(i)),
                Err(e) => refused = e,
            }
        }
        let i = added.ok_or(refused)?;
        self.log.extend(notes.into_iter().map(|n| format!("{first}: {n}")));
        Ok(i)
    }

    /// One run of a file: the one a saved workspace calls `name`.
    pub fn load_fcs_named(&mut self, path: &Path, name: &str) -> Result<usize, String> {
        self.take_loaded(LoadedSample::from_fcs_named(path, name)?)
    }

    fn take_loaded(&mut self, s: LoadedSample) -> Result<usize, String> {
        if let Some(i) = self.samples.iter().position(|x| x.name == s.name) {
            return Err(format!("a sample named '{}' is already loaded (#{i})", s.name));
        }
        // a repaired file is read, and the repair is said where every later step can see it (plan E3)
        for r in &s.repairs {
            self.log.push(format!("{}: {r}", s.name));
        }
        let i = self.add_sample(s);
        self.give_waiting(i);
        Ok(i)
    }

    /// Samples of the opened workspace whose files are missing: their gates are kept and saved again.
    pub fn waiting_samples(&self) -> Vec<&str> {
        self.waiting.keys().map(String::as_str).collect()
    }

    /// A file the workspace had been missing is now loaded: it gets the compensation, map and gates kept for it.
    fn give_waiting(&mut self, i: usize) {
        let name = self.samples[i].name.clone();
        let Some(w) = self.waiting.remove(&name) else { return };
        let mut notes = Vec::new();
        self.sample_data_from_json(i, &w, &mut notes);
        let list = w.get("features").and_then(Json::as_arr).map(<[Json]>::to_vec);
        if let Some(list) = list {
            self.image_features_from_json(i, &list, &mut notes);
        }
        if let Some(n) = self.norm.clone() {
            notes.extend(self.set_normalization(n));
        }
        if !self.formulas.is_empty() {
            let _ = self.refresh_formulas(i);
        }
        if let Some(g) = w.get("gates") {
            match sf_gating::workspace::gates_from_json(g, "All Events") {
                Ok((sg, warn)) => {
                    notes.extend(warn.into_iter().map(|m| format!("{name}: {m}")));
                    self.states[i].tree = sg.tree;
                    self.states[i].meta = sg.meta;
                    self.touch(i);
                    if w.get("legacy_log").and_then(Json::as_bool) == Some(true) {
                        notes.extend(self.convert_legacy_log_gates(i));
                    }
                    if w.get("legacy_gain").and_then(Json::as_bool) == Some(true) {
                        notes.extend(self.convert_legacy_gain(i));
                    }
                }
                Err(e) => notes.push(format!("{name}: {e}")),
            }
        }
        self.log.push(format!("{name}: the gates the workspace kept for it are back"));
        self.log.extend(notes);
    }

    fn image_features_from_json(&mut self, i: usize, list: &[Json], notes: &mut Vec<String>) {
        let name = self.samples[i].name.clone();
        let (mut names, mut cols) = (Vec::new(), Vec::new());
        for c in list {
            let col = c.get("f32le").and_then(Json::as_str).and_then(crate::imaging::decode_f32);
            match (c.get("name").and_then(Json::as_str), col) {
                (Some(n), Some(v)) if v.len() == self.samples[i].n_events => {
                    names.push(n.to_string());
                    cols.push(v);
                }
                _ => notes.push(format!("{name}: a saved image-feature channel does not fit this file and was left out")),
            }
        }
        if let Err(e) = self.samples[i].set_image_features(names, cols) {
            notes.push(format!("{name}: {e}"));
        }
        self.touch(i);
    }

    /// A sample's saved compensation, unmixing and map (`{"compensation", "unmixed", "map"}`), in the order they build on
    /// each other.
    fn sample_data_from_json(&mut self, i: usize, d: &Json, notes: &mut Vec<String>) {
        let name = self.samples[i].name.clone();
        if let Some(c) = d.get("compensation") {
            let detectors: Option<Vec<String>> = c.get("detectors").and_then(Json::as_arr).map(|a| a.iter().filter_map(|d| d.as_str().map(str::to_string)).collect());
            let spill: Option<Vec<f64>> = c.get("spill").and_then(Json::as_arr).map(|a| a.iter().filter_map(Json::as_f64).collect());
            match (detectors, spill) {
                (Some(detectors), Some(spill)) if spill.len() == detectors.len() * detectors.len() => {
                    let info = CompInfo { detectors, spill, source: c.get("source").and_then(Json::as_str).unwrap_or("workspace").to_string() };
                    // the mode it was saved with (older workspaces did not say: standard)
                    let mode = if c.get("mode").and_then(Json::as_str) == Some("non_negative") { Mode::NonNegative } else { Mode::Standard };
                    if let Err(e) = self.set_compensation(i, &info, mode) {
                        notes.push(format!("{name}: could not re-apply the saved compensation: {e}"));
                    }
                }
                _ => notes.push(format!("{name}: the saved compensation matrix is malformed and was ignored")),
            }
        }
        if let Some(u) = d.get("unmixed") {
            if let Err(e) = crate::spectral_app::unmix_again(self, i, u) {
                notes.push(format!("{name}: could not unmix it again: {e}; gates on Unmix- channels will be empty"));
            }
        }
        if let Some(m) = d.get("map") {
            let nums = |k: &str| -> Vec<f64> { m.get(k).and_then(Json::as_arr).map(|a| a.iter().filter_map(Json::as_f64).collect()).unwrap_or_default() };
            let (rows, x, y) = (nums("rows"), nums("x"), nums("y"));
            let ne = self.samples[i].n_events;
            if rows.len() != x.len() || rows.len() != y.len() || rows.iter().any(|&r| !(r >= 0.0) || r as usize >= ne) {
                notes.push(format!("{name}: the saved map does not fit this file and was ignored; gates on Map-1 / Map-2 will be empty"));
                return;
            }
            let (mut cx, mut cy) = (vec![f32::NAN; ne], vec![f32::NAN; ne]);
            for (k, &r) in rows.iter().enumerate() {
                cx[r as usize] = x[k] as f32;
                cy[r as usize] = y[k] as f32;
            }
            let range = m.get("range").and_then(Json::as_f64).unwrap_or(1.0);
            if let Err(e) = self.set_map(i, cx, cy, range) {
                notes.push(format!("{name}: could not restore the saved map: {e}"));
            }
        }
    }

    /// Bumped by every change to a sample's gating tree; UI caches key on it.
    pub fn version(&self, sample: usize) -> u64 {
        self.states[sample].version
    }

    pub fn tree(&self, sample: usize) -> &GateTree {
        &self.states[sample].tree
    }

    fn touch(&mut self, sample: usize) {
        self.states[sample].version += 1;
        self.states[sample].cache = None;
    }

    /// Evaluate (or reuse) the sample's gating tree. Warnings are appended to the log once per evaluation.
    pub fn evaluation(&mut self, sample: usize) -> Result<&Evaluation, String> {
        let st = &self.states[sample];
        if st.cache.as_ref().map_or(true, |(v, _)| *v != st.version) {
            let s = &self.samples[sample];
            let view = EventView::new(&s.events, s.channels.len(), &s.channels).map_err(|e| e.to_string())?;
            let ev = self.states[sample].tree.evaluate(&view).map_err(|e| e.to_string())?;
            self.keep_evaluation(sample, ev);
        }
        Ok(&self.states[sample].cache.as_ref().unwrap().1)
    }

    /// Keep the gates worked out for a sample as it is now.
    fn keep_evaluation(&mut self, sample: usize, ev: Evaluation) {
        for w in &ev.warnings {
            self.log.push(format!("{}: {} — {}", self.samples[sample].name, w.name, w.message));
        }
        // percentile and tethered gates: keep the edges they have on this sample's parent in the gate, so it is
        // drawn, hit-tested and exported where it really is (not a change of the gating: no version bump)
        for (node, b) in ev.bounds.iter().enumerate() {
            let Some((lo, hi)) = *b else { continue };
            if let Ok(sf_gating::NodeKind::Gate(g)) = self.states[sample].tree.kind(node) {
                if g.xs != [lo, hi] {
                    let mut g = g.clone();
                    g.xs = vec![lo, hi];
                    let _ = self.states[sample].tree.set_gate(node, g);
                }
            }
        }
        let v = self.states[sample].version;
        self.states[sample].cache = Some((v, ev));
    }

    pub fn count(&mut self, sample: usize, node: NodeId) -> usize {
        match self.evaluation(sample) {
            Ok(e) => e.counts.get(node).copied().unwrap_or(0),
            Err(e) => {
                // said once: a 0 that is no count must not pass in silence
                let line = format!("{}: the gates could not be worked out, so its counts read 0: {e}", self.samples[sample].name);
                if !self.log.contains(&line) {
                    self.log.push(line);
                }
                0
            }
        }
    }

    pub fn default_axes(&self, sample: usize) -> (String, String) {
        let s = &self.samples[sample];
        let pick = |want: &str, fallback: usize| {
            s.channels.iter().find(|c| sf_core::paramclass::is_channel(c, want)).cloned().or_else(|| s.channels.get(fallback).cloned()).unwrap_or_default()
        };
        (pick("FSC-A", 0), pick("SSC-A", 1.min(s.channels.len().saturating_sub(1))))
    }

    /// Open (or return the existing) graph window for a population. Works at any nesting depth.
    pub fn open_population(&mut self, sample: usize, node: NodeId) -> Result<u64, String> {
        if sample >= self.samples.len() {
            return Err("no such sample".into());
        }
        if !self.states[sample].tree.is_alive(node) {
            return Err("that population no longer exists".into());
        }
        if let Some(w) = self.windows.iter().find(|w| w.sample == sample && w.node == node) {
            return Ok(w.id);
        }
        // remembered view (BUG-09): the axes this population was last shown on
        let remembered = self.states[sample].meta.get(&node).cloned();
        let (dx, dy) = self.default_axes(sample);
        let (x_chan, y_chan) = match &remembered {
            Some(m) => (m.view_x.clone().filter(|c| self.samples[sample].channel_index(c).is_some()).unwrap_or(dx), m.view_y.clone().filter(|c| self.samples[sample].channel_index(c).is_some()).unwrap_or(dy)),
            None => (dx, dy),
        };
        let (mut x_chan, mut y_chan) = (x_chan, y_chan);
        let kept = |t: &Option<String>| t.as_ref().and_then(|t| ScaleSpec::parse(t).ok()).map(|s| s.0);
        let (mut x_scale, mut y_scale) = (None, None);
        if let Some(m) = &remembered {
            // the scale belongs to the channel it was saved with
            x_scale = kept(&m.view_x_scale).filter(|_| m.view_x.as_ref() == Some(&x_chan));
            y_scale = kept(&m.view_y_scale).filter(|_| m.view_y.as_ref() == Some(&y_chan));
        }
        if remembered.as_ref().is_none_or(|m| m.view_x.is_none()) {
            // never shown before: on the axes most of its own gates are drawn on, else they would be out of sight
            if let Some((x, y, xs, ys)) = self.gated_axes(sample, node) {
                (x_chan, x_scale) = (x, Some(xs));
                if let (Some(y), Some(ys)) = (y, ys) {
                    (y_chan, y_scale) = (y, Some(ys));
                }
            }
        }
        let x_scale = x_scale.unwrap_or_else(|| self.default_scale_of(sample, &x_chan));
        let y_scale = y_scale.unwrap_or_else(|| self.default_scale_of(sample, &y_chan));
        let id = self.next_window;
        self.next_window += 1;
        let new = GraphWindow { id, sample, node, x_chan, y_chan, x_scale, y_scale, tool: Tool::Pointer, drawing: Drawing::default(), status: String::new(), kind: PlotKind::Pseudocolor };
        // beside the graph of its parent, after the graphs already opened from there
        let up = self.states[sample].tree.parent(node).ok().flatten();
        let from = |w: &GraphWindow| w.sample == sample && (Some(w.node) == up || (up.is_some() && self.states[sample].tree.parent(w.node).ok().flatten() == up));
        let at = match self.windows.iter().position(|w| w.sample == sample && Some(w.node) == up) {
            Some(p) => p + self.windows[p..].iter().take_while(|w| from(w)).count(),
            None => self.windows.len(),
        };
        self.windows.insert(at, new);
        self.selected = Some((sample, node));
        Ok(id)
    }

    /// The channels and scales that most gates directly below a population are drawn on (the first drawn wins a tie).
    #[allow(clippy::type_complexity)]
    fn gated_axes(&self, sample: usize, node: NodeId) -> Option<(String, Option<String>, ScaleSpec, Option<ScaleSpec>)> {
        let mut seen: Vec<((String, Option<String>, ScaleSpec, Option<ScaleSpec>), usize)> = Vec::new();
        for &k in self.states[sample].tree.children(node).ok()? {
            let Some(g) = self.gate_of(sample, k) else { continue };
            let here = |c: &String| self.samples[sample].channel_index(c).is_some();
            if matches!(g.kind, sf_gating::GateKind::Indexed(_)) || !here(&g.x_chan) || g.y_chan.as_ref().is_some_and(|c| !here(c)) {
                continue;
            }
            let a = (g.x_chan.clone(), g.y_chan.clone(), g.x_scale.clone(), g.y_chan.as_ref().map(|_| g.y_scale.clone()));
            match seen.iter_mut().find(|s| s.0 == a) {
                Some(s) => s.1 += 1,
                None => seen.push((a, 1)),
            }
        }
        let most = seen.iter().map(|s| s.1).max()?;
        seen.into_iter().find(|s| s.1 == most).map(|s| s.0)
    }

    /// Show another population in a window that is open, on the axes it would open on. Returns the window that shows it:
    /// another one when it is open there already.
    pub fn window_to(&mut self, id: u64, sample: usize, node: NodeId) -> Result<u64, String> {
        if self.window(id).is_none() {
            return Err("no such window".into());
        }
        if let Some(w) = self.windows.iter().find(|w| w.sample == sample && w.node == node) {
            return Ok(w.id);
        }
        self.remember_view(id);
        let made = self.open_population(sample, node)?;
        let k = self.windows.iter().position(|w| w.id == made).unwrap();
        let view = self.windows.remove(k);
        *self.window_mut(id).unwrap() = GraphWindow { id, ..view };
        Ok(id)
    }

    pub fn close_window(&mut self, id: u64) {
        self.windows.retain(|w| w.id != id);
    }

    pub fn window(&self, id: u64) -> Option<&GraphWindow> {
        self.windows.iter().find(|w| w.id == id)
    }

    pub fn window_mut(&mut self, id: u64) -> Option<&mut GraphWindow> {
        self.windows.iter_mut().find(|w| w.id == id)
    }

    /// Remember the axes a window is showing on its population (so reopening restores them).
    pub fn remember_view(&mut self, id: u64) {
        if let Some(w) = self.window(id).cloned() {
            let m = self.states[w.sample].meta.entry(w.node).or_default();
            m.view_x = Some(w.x_chan);
            m.view_y = Some(w.y_chan);
            m.view_x_scale = Some(w.x_scale.to_text());
            m.view_y_scale = Some(w.y_scale.to_text());
        }
    }

    /// Display-space points of the window's population on its current axes.
    pub fn window_points(&mut self, id: u64) -> Result<Vec<(f64, f64)>, String> {
        let w = self.window(id).ok_or("no such window")?.clone();
        self.population_points(w.sample, w.node, &w.x_chan, &w.y_chan, &w.x_scale, &w.y_scale)
    }

    /// Display-space points of any population on any axes (used by graph windows and overview thumbnails).
    pub fn population_points(&mut self, sample: usize, node: NodeId, x_chan: &str, y_chan: &str, xs: &ScaleSpec, ys: &ScaleSpec) -> Result<Vec<(f64, f64)>, String> {
        let ev = self.evaluation(sample)?;
        let rows = ev.masks.get(node).and_then(|m| m.as_ref()).ok_or("population has no events")?.indices();
        let s = &self.samples[sample];
        let xi = s.channel_index(x_chan).ok_or_else(|| format!("channel '{x_chan}' is not in this sample"))?;
        let yi = s.channel_index(y_chan).ok_or_else(|| format!("channel '{y_chan}' is not in this sample"))?;
        let (tx, ty) = (xs.build()?, ys.build()?);
        let d = s.channels.len();
        Ok(rows.into_iter().map(|r| (tx.forward(s.events[r * d + xi] as f64), ty.forward(s.events[r * d + yi] as f64))).collect())
    }

    /// The rows (event numbers in the file) of a population.
    pub fn population_rows(&mut self, sample: usize, node: NodeId) -> Result<Vec<usize>, String> {
        let ev = self.evaluation(sample)?;
        Ok(ev.masks.get(node).and_then(|m| m.as_ref()).map(|m| m.indices()).unwrap_or_default())
    }

    /// Raw values of one channel for the events of a population.
    pub fn population_values(&mut self, sample: usize, node: NodeId, channel: &str) -> Result<Vec<f64>, String> {
        let ev = self.evaluation(sample)?;
        let rows = ev.masks.get(node).and_then(|m| m.as_ref()).ok_or("population has no events")?.indices();
        let s = &self.samples[sample];
        let c = s.channel_index(channel).ok_or_else(|| format!("channel '{channel}' is not in this sample"))?;
        let d = s.channels.len();
        Ok(rows.into_iter().map(|r| s.events[r * d + c] as f64).collect())
    }

    /// `All Events > Lymphocytes > CD3+` as (name, node) pairs, root first. Iterative.
    pub fn breadcrumb(&self, sample: usize, node: NodeId) -> Vec<(String, NodeId)> {
        let t = &self.states[sample].tree;
        let mut out = Vec::new();
        let mut cur = Some(node);
        while let Some(n) = cur {
            out.push((if n == GateTree::ROOT { "All Events".to_string() } else { t.name(n).unwrap_or("?").to_string() }, n));
            cur = t.parent(n).ok().flatten();
        }
        out.reverse();
        out
    }

    /// Show the same population (matched by path) in another sample, keeping the window and its axes.
    pub fn retarget_window(&mut self, id: u64, sample: usize) -> Result<(), String> {
        if sample >= self.samples.len() {
            return Err("no such sample".into());
        }
        let w = self.window(id).ok_or("no such window")?.clone();
        let path = self.states[w.sample].tree.path(w.node).map_err(|e| e.to_string())?;
        let refs: Vec<&str> = path.iter().map(String::as_str).collect();
        let node = if refs.is_empty() { Some(GateTree::ROOT) } else { self.states[sample].tree.find(&refs) };
        let node = node.ok_or_else(|| format!("{} has no population '{}'", self.samples[sample].name, path.join(" > ")))?;
        if let Some(other) = self.windows.iter().find(|o| o.id != id && o.sample == sample && o.node == node) {
            return Err(format!("that population is already open in another tab (#{})", other.id));
        }
        let win = self.window_mut(id).unwrap();
        win.sample = sample;
        win.node = node;
        win.drawing.cancel();
        self.selected = Some((sample, node));
        Ok(())
    }

    /// A display-space range that shows the whole population on the window's axes (1% padding).
    pub fn auto_range(&mut self, id: u64) -> Option<Range> {
        let pts = self.window_points(id).ok()?;
        let finite: Vec<&(f64, f64)> = pts.iter().filter(|p| p.0.is_finite() && p.1.is_finite()).collect();
        if finite.is_empty() {
            return None;
        }
        let fit = |v: Vec<f64>| axis_span(v, self.robust_range);
        let (x0, x1) = fit(finite.iter().map(|p| p.0).collect());
        let (y0, y1) = fit(finite.iter().map(|p| p.1).collect());
        let pad = |lo: f64, hi: f64| {
            let span = if hi > lo { hi - lo } else { 1.0 };
            (lo - 0.01 * span, hi + 0.01 * span)
        };
        let ((x0, x1), (y0, y1)) = (pad(x0, x1), pad(y0, y1));
        Some(Range { x0, x1, y0, y1 })
    }

    /// Add a gate drawn in a window as a child of that window's population.
    pub fn commit_shape(&mut self, id: u64, shape: &Shape, name: &str) -> Result<NodeId, String> {
        self.as_one_step(|s| s.commit_shape_step(id, shape, name))
    }

    fn commit_shape_step(&mut self, id: u64, shape: &Shape, name: &str) -> Result<NodeId, String> {
        let w = self.window(id).ok_or("no such window")?.clone();
        let gate = to_gate(shape, &w.x_chan, &w.y_chan, &w.x_scale, &w.y_scale)?;
        self.snapshot(w.sample);
        let nid = match self.states[w.sample].tree.add_gate(w.node, name, gate) {
            Ok(n) => n,
            Err(e) => {
                self.discard_snapshot(w.sample); // nothing changed, so there is nothing to undo
                return Err(e.to_string());
            }
        };
        self.touch(w.sample);
        self.apply_new_gate(w.sample, nid);
        Ok(nid)
    }


    /// Move or resize a gate: replace its geometry as ONE undoable step. The gate keeps its name and everything
    /// gated below it. Returns the population's new event count.
    pub fn edit_gate(&mut self, sample: usize, node: NodeId, gate: sf_gating::Gate) -> Result<usize, String> {
        self.as_one_step(|s| s.edit_gate_step(sample, node, gate))
    }

    fn edit_gate_step(&mut self, sample: usize, node: NodeId, gate: sf_gating::Gate) -> Result<usize, String> {
        self.snapshot(sample);
        if let Err(e) = self.states[sample].tree.set_gate(node, gate) {
            self.discard_snapshot(sample);
            return Err(e.to_string());
        }
        self.touch(sample);
        self.propagate_if_synced(sample, node);
        Ok(self.count(sample, node))
    }
    /// A unique default name under `parent`: "Population 1", "Population 2", ...
    pub fn next_name(&self, sample: usize, parent: NodeId) -> String {
        let t = &self.states[sample].tree;
        let taken: Vec<String> = t.children(parent).map(|c| c.iter().filter_map(|&k| t.name(k).ok().map(str::to_string)).collect()).unwrap_or_default();
        (1..).map(|i| format!("Population {i}")).find(|n| !taken.contains(n)).unwrap()
    }

    pub fn rename(&mut self, sample: usize, node: NodeId, new_name: &str) -> Result<(), String> {
        let old = self.states[sample].tree.path(node).unwrap_or_default();
        self.as_one_step(|s| {
            s.rename_step(sample, node, new_name)?;
            s.expected_renamed(&old, new_name);
            Ok(())
        })
    }

    fn rename_step(&mut self, sample: usize, node: NodeId, new_name: &str) -> Result<(), String> {
        if self.gate_owner(sample, node).is_some() {
            return self.rename_group_owned(sample, node, new_name);
        }
        let t = &mut self.states[sample].tree;
        let parent = t.parent(node).map_err(|e| e.to_string())?.ok_or("the root cannot be renamed")?;
        if new_name.trim().is_empty() {
            return Err("a population needs a name".into());
        }
        if t.children(parent).map_err(|e| e.to_string())?.iter().any(|&c| c != node && t.name(c).map_or(false, |n| n == new_name)) {
            return Err(format!("'{new_name}' already exists at this level"));
        }
        let _ = t;
        self.snapshot(sample);
        self.states[sample].tree.rename(node, new_name).map_err(|e| e.to_string())?;
        self.touch(sample);
        Ok(())
    }

    /// Delete a population and everything beneath it; windows showing any of them are closed.
    pub fn delete(&mut self, sample: usize, node: NodeId) -> Result<usize, String> {
        if let Some(o) = self.gate_owner(sample, node) {
            return Err(format!("This gate is owned by the group '{}'. Delete it from the group (right-click ▸ Delete from group…) or release it to the samples first.", o.group));
        }
        self.delete_unchecked(sample, node)
    }

    /// Delete without the group-ownership check (used when deleting from the group itself).
    pub(crate) fn delete_unchecked(&mut self, sample: usize, node: NodeId) -> Result<usize, String> {
        self.as_one_step(|s| s.delete_unchecked_step(sample, node))
    }

    /// A Boolean population that stays needs the populations it was built from: without them it would be empty now and
    /// gone from the saved workspace.
    pub(crate) fn not_used_elsewhere(&self, sample: usize, doomed: &[NodeId]) -> Result<(), String> {
        let t = &self.states[sample].tree;
        for n in (0..t.id_bound()).filter(|&n| t.is_alive(n) && !doomed.contains(&n)) {
            let Ok(NodeKind::Boolean(e)) = t.kind(n) else { continue };
            let mut refs = Vec::new();
            e.refs(&mut refs);
            if let Some(&r) = refs.iter().find(|r| doomed.contains(r)) {
                let name = |n: NodeId| t.name(n).unwrap_or("?").to_string();
                return Err(format!("'{}' is built from '{}' ({}). Delete '{}' first.", name(n), name(r), self.samples[sample].name, name(n)));
            }
        }
        Ok(())
    }

    fn delete_unchecked_step(&mut self, sample: usize, node: NodeId) -> Result<usize, String> {
        let doomed = self.states[sample].tree.self_and_descendants(node).map_err(|e| e.to_string())?;
        self.not_used_elsewhere(sample, &doomed)?;
        self.snapshot(sample);
        let n = match self.states[sample].tree.remove(node) {
            Ok(n) => n,
            Err(e) => {
                self.discard_snapshot(sample);
                return Err(e.to_string());
            }
        };
        self.windows.retain(|w| !(w.sample == sample && doomed.contains(&w.node)));
        if self.selected.map_or(false, |(s, nd)| s == sample && doomed.contains(&nd)) {
            self.selected = None;
        }
        self.states[sample].meta.retain(|k, _| !doomed.contains(k));
        self.touch(sample);
        self.prune_applied();
        Ok(n)
    }

    /// Copy a population's gate to every other sample at the same path. A same-named sibling is REPLACED, so
    /// running it twice leaves one copy (BUG-15). Returns how many samples received it; samples that lack
    /// the parent path are skipped with a log message.
    pub fn apply_to_all(&mut self, sample: usize, node: NodeId) -> Result<usize, String> {
        self.apply_to_group(sample, node, ALL_SAMPLES)
    }

    // ---- undo / redo ----------------------------------------------------------------------------

    /// Record the sample's current gating so the next change can be undone. Any redo history is dropped.
    fn snapshot(&mut self, sample: usize) {
        self.undo_seq += 1;
        let seq = self.undo_seq;
        let acts = vec![self.actions.step()];
        let st = &mut self.states[sample];
        st.undo.push(Snap { tree: st.tree.clone(), meta: st.meta.clone(), comp: None, seq, acts });
        st.snaps += 1;
        if st.undo.len() > HISTORY {
            st.undo.remove(0);
        }
        st.redo.clear();
    }

    /// A snapshot for a step that may also change the sample's compensation: undo puts the current one back.
    pub(crate) fn snapshot_with_comp(&mut self, sample: usize) {
        self.snapshot(sample);
        let now = self.comp_state(sample);
        if let Some(s) = self.states[sample].undo.last_mut() {
            s.comp = Some(now);
        }
    }

    fn comp_state(&self, sample: usize) -> Option<(CompInfo, Mode)> {
        self.samples[sample].comp.clone().map(|c| (c, self.samples[sample].comp_mode))
    }

    /// Take back the last undo step of each of `samples`: for an action across samples that failed part way, so every
    /// sample is exactly as before it (all or none), with nothing left to redo.
    pub fn roll_back(&mut self, samples: &[usize]) {
        for &s in samples {
            if self.undo(s) {
                self.states[s].redo.clear();
            }
        }
    }

    /// Drop the snapshot taken for an operation that then failed without changing anything.
    fn discard_snapshot(&mut self, sample: usize) {
        if self.states[sample].undo.pop().is_some() {
            self.states[sample].snaps = self.states[sample].snaps.saturating_sub(1);
        }
    }

    /// Fold the last `steps` undo steps of a sample into one (the earliest of them stays: the state before them all),
    /// for an action made of several edits, like pasting a gate with the gates below it.
    pub fn squash_undo(&mut self, sample: usize, steps: usize) {
        let st = &mut self.states[sample];
        if steps > 1 && st.undo.len() >= steps {
            // the folded step is as new as the newest step folded into it
            let newest = st.undo[st.undo.len() - steps..].iter().map(|s| s.seq).max().unwrap_or(0);
            let mut acts: Vec<u64> = st.undo[st.undo.len() - steps..].iter().flat_map(|s| s.acts.iter().copied()).collect();
            acts.dedup();
            st.undo.truncate(st.undo.len() - (steps - 1));
            if let Some(last) = st.undo.last_mut() {
                last.acts = acts;
                last.seq = newest;
            }
            st.snaps = st.snaps.saturating_sub(steps as u64 - 1);
        }
    }

    /// The sample whose last undo step is the newest of the session, if any sample has one.
    pub fn last_changed_sample(&self) -> Option<usize> {
        self.states.iter().enumerate().filter_map(|(i, s)| s.undo.last().map(|u| (u.seq, i))).max().map(|(_, i)| i)
    }

    pub fn can_undo(&self, sample: usize) -> bool {
        self.states.get(sample).map_or(false, |s| !s.undo.is_empty())
    }

    pub fn can_redo(&self, sample: usize) -> bool {
        self.states.get(sample).map_or(false, |s| !s.redo.is_empty())
    }

    /// Take back every undo step newer than number `seq`, on every sample: one action of the user, however many samples
    /// it touched. Returns how many steps were taken back.
    pub fn undo_since(&mut self, seq: u64) -> usize {
        let mut n = 0;
        for s in 0..self.states.len() {
            while self.states[s].undo.last().is_some_and(|u| u.seq > seq) && self.undo(s) {
                n += 1;
            }
        }
        n
    }

    /// Whether some sample has an undo step newer than number `seq`.
    pub fn changed_since(&self, seq: u64) -> bool {
        self.states.iter().any(|s| s.undo.last().is_some_and(|u| u.seq > seq))
    }

    /// The number of the newest undo step made on any sample (it only grows; undo never lowers it).
    pub fn undo_seq(&self) -> u64 {
        self.undo_seq
    }

    /// How many of a sample's undo steps were made after undo step number `seq`.
    pub fn undo_steps_after(&self, sample: usize, seq: u64) -> usize {
        self.states.get(sample).map_or(0, |s| s.undo.iter().filter(|u| u.seq > seq).count())
    }

    /// The number of the step Undo (or Redo) would take next on a sample.
    pub fn next_step(&self, sample: usize, redo: bool) -> Option<u64> {
        self.states.get(sample).and_then(|s| if redo { s.redo.last() } else { s.undo.last() }).map(|u| u.seq)
    }

    /// How many steps a sample has to redo.
    pub fn redo_len(&self, sample: usize) -> usize {
        self.states.get(sample).map_or(0, |s| s.redo.len())
    }

    fn restore(&mut self, sample: usize, snap: Snap) {
        let comp_changes = snap.comp.is_some();
        match snap.comp {
            Some(Some((info, mode))) => {
                // the matrix applied before; it was valid on this sample then, so it is now
                let _ = self.samples[sample].set_compensation(&info, mode);
            }
            Some(None) => self.samples[sample].clear_compensation(),
            None => {}
        }
        if comp_changes {
            self.norm_follows(sample);
        }
        if !self.formulas.is_empty() {
            let _ = self.refresh_formulas(sample);
        }
        self.states[sample].tree = snap.tree;
        self.states[sample].meta = snap.meta;
        // windows whose population no longer exists in the restored state are closed
        let alive: Vec<NodeId> = (0..self.states[sample].tree.id_bound()).filter(|&n| self.states[sample].tree.is_alive(n)).collect();
        self.windows.retain(|w| w.sample != sample || alive.contains(&w.node));
        if self.selected.map_or(false, |(s, n)| s == sample && !alive.contains(&n)) {
            self.selected = None;
        }
        self.touch(sample);
    }

    // ---- gate operations from the right-click menus ------------------------------------------------

    /// The settings a population was found with (a HyperFinder `HyFi-` gate's search), if any.
    pub fn node_settings(&self, sample: usize, node: NodeId) -> Option<String> {
        self.states.get(sample)?.meta.get(&node).and_then(|m| m.settings.clone())
    }

    /// Keep the settings a population was found with on it (saved with the workspace). Part of the step that made it:
    /// no undo step of its own.
    pub fn set_node_settings(&mut self, sample: usize, node: NodeId, settings: Option<String>) {
        if let Some(st) = self.states.get_mut(sample) {
            st.meta.entry(node).or_default().settings = settings;
        }
    }

    /// How an index-set population was made ("qc: PeacoQC", "cluster: whole files"), if it says.
    pub fn node_made(&self, sample: usize, node: NodeId) -> Option<&str> {
        self.states.get(sample)?.meta.get(&node)?.made.as_deref()
    }

    /// Note how a population was made. Part of the step that made it: no undo step of its own.
    pub fn set_node_made(&mut self, sample: usize, node: NodeId, made: Option<String>) {
        if let Some(st) = self.states.get_mut(sample) {
            st.meta.entry(node).or_default().made = made;
        }
    }

    /// The gate of a population, if it is a real gate (not the root, a Boolean or a quadrant sector).
    pub fn gate_of(&self, sample: usize, node: NodeId) -> Option<sf_gating::Gate> {
        match self.states.get(sample)?.tree.kind(node) {
            Ok(NodeKind::Gate(g)) => Some(g.clone()),
            _ => None,
        }
    }

    /// Turn a rectangle or an ellipse into the polygon with the same outline (an ellipse becomes a 48-sided one),
    /// so its corners can then be moved one by one. One undo step; the population and what is gated below it stay.
    pub fn convert_to_polygon(&mut self, sample: usize, node: NodeId) -> Result<usize, String> {
        self.as_one_step(|s| s.convert_to_polygon_step(sample, node))
    }

    fn convert_to_polygon_step(&mut self, sample: usize, node: NodeId) -> Result<usize, String> {
        let g = self.gate_of(sample, node).ok_or("That population is not a gate")?;
        let (xs, ys) = match g.kind {
            GateKind::Rectangle => {
                let (x0, x1, y0, y1) = (g.xs.iter().cloned().fold(f64::MAX, f64::min), g.xs.iter().cloned().fold(f64::MIN, f64::max), g.ys.iter().cloned().fold(f64::MAX, f64::min), g.ys.iter().cloned().fold(f64::MIN, f64::max));
                (vec![x0, x1, x1, x0], vec![y0, y0, y1, y1])
            }
            GateKind::Ellipse => {
                let (x0, x1, y0, y1) = (g.xs.iter().cloned().fold(f64::MAX, f64::min), g.xs.iter().cloned().fold(f64::MIN, f64::max), g.ys.iter().cloned().fold(f64::MAX, f64::min), g.ys.iter().cloned().fold(f64::MIN, f64::max));
                let (cx, cy, rx, ry) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0, (x1 - x0) / 2.0, (y1 - y0) / 2.0);
                let (c, s) = (g.angle.cos(), g.angle.sin());
                (0..48)
                    .map(|k| {
                        let t = k as f64 * std::f64::consts::TAU / 48.0;
                        let (dx, dy) = (rx * t.cos(), ry * t.sin());
                        (cx + dx * c - dy * s, cy + dx * s + dy * c)
                    })
                    .unzip()
            }
            GateKind::Polygon => return Err("It is already a polygon".into()),
            _ => return Err("Only rectangle and ellipse gates can be converted to a polygon".into()),
        };
        let mut poly = sf_gating::Gate::new(GateKind::Polygon, &g.x_chan, g.y_chan.as_deref(), xs, ys).map_err(|e| e.to_string())?;
        poly.invert = g.invert;
        poly.x_scale = g.x_scale.clone();
        poly.y_scale = g.y_scale.clone();
        self.snapshot(sample);
        if let Err(e) = self.states[sample].tree.convert_to_polygon(node, poly) {
            self.discard_snapshot(sample);
            return Err(e.to_string());
        }
        self.touch(sample);
        self.propagate_if_synced(sample, node);
        Ok(self.count(sample, node))
    }

    /// Add a corner to a polygon gate, on the edge nearest to `at` (display-space coordinates). One undo step.
    pub fn add_polygon_node(&mut self, sample: usize, node: NodeId, at: (f64, f64)) -> Result<usize, String> {
        let mut g = self.gate_of(sample, node).ok_or("That population is not a gate")?;
        if !matches!(g.kind, GateKind::Polygon) {
            return Err("Only polygon gates have corners to add".into());
        }
        let n = g.xs.len();
        let mut best = (f64::MAX, 0usize, (0.0, 0.0));
        for i in 0..n {
            let (a, b) = ((g.xs[i], g.ys[i]), (g.xs[(i + 1) % n], g.ys[(i + 1) % n]));
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let l2 = dx * dx + dy * dy;
            let t = if l2 > 0.0 { (((at.0 - a.0) * dx + (at.1 - a.1) * dy) / l2).clamp(0.0, 1.0) } else { 0.0 };
            let p = (a.0 + t * dx, a.1 + t * dy);
            let d = (p.0 - at.0).powi(2) + (p.1 - at.1).powi(2);
            if d < best.0 {
                best = (d, i, p);
            }
        }
        g.xs.insert(best.1 + 1, best.2 .0);
        g.ys.insert(best.1 + 1, best.2 .1);
        self.edit_gate(sample, node, g)
    }

    /// Make the population an exclusion gate (everything the gate does NOT contain) or undo that. One undo step.
    pub fn toggle_exclusion(&mut self, sample: usize, node: NodeId) -> Result<bool, String> {
        let g = self.gate_of(sample, node).ok_or("That population is not a gate")?;
        let now = !g.invert;
        self.edit_gate(sample, node, g.inverted())?;
        Ok(now)
    }

    /// A Boolean population under `parent`: AND / OR of `ids`, or NOT of one. One undo step. Its name must be new.
    pub fn add_boolean(&mut self, sample: usize, parent: NodeId, name: &str, op: BoolOp, ids: &[NodeId]) -> Result<NodeId, String> {
        let t = &self.states[sample].tree;
        if !t.is_alive(parent) {
            return Err("that population no longer exists".into());
        }
        if t.children(parent).map_err(|e| e.to_string())?.iter().any(|&c| t.name(c).ok() == Some(name)) {
            return Err(format!("'{name}' already exists at this level"));
        }
        if op == BoolOp::Not && ids.len() != 1 || ids.is_empty() {
            return Err(if op == BoolOp::Not { "NOT takes exactly one population".into() } else { "choose at least two populations".into() });
        }
        self.snapshot(sample);
        let r = match op {
            BoolOp::And => self.states[sample].tree.add_and(parent, name, ids),
            BoolOp::Or => self.states[sample].tree.add_or(parent, name, ids),
            BoolOp::Not => self.states[sample].tree.add_not(parent, name, ids[0]),
        };
        match r {
            Ok(n) => {
                self.touch(sample);
                Ok(n)
            }
            Err(e) => {
                self.discard_snapshot(sample);
                Err(e.to_string())
            }
        }
    }

    /// A population defined by a Boolean expression of others, under `parent`. One undo step. Its name must be new.
    pub fn add_expression(&mut self, sample: usize, parent: NodeId, name: &str, expr: sf_gating::BoolExpr) -> Result<NodeId, String> {
        self.snapshot(sample);
        match self.states[sample].tree.add_boolean(parent, name, expr) {
            Ok(n) => {
                self.touch(sample);
                Ok(n)
            }
            Err(e) => {
                self.discard_snapshot(sample);
                Err(e.to_string())
            }
        }
    }

    /// FlowJo's "Create Combination Gates": one AND population per +/- pattern of `ids` under `parent` (e.g. the
    /// 2^3 cytokine combinations of IFNg, TNF, IL-2). One undo step.
    pub fn add_combinations(&mut self, sample: usize, parent: NodeId, ids: &[NodeId], include_all_negative: bool) -> Result<Vec<NodeId>, String> {
        if !self.states[sample].tree.is_alive(parent) {
            return Err("that population no longer exists".into());
        }
        self.snapshot(sample);
        match self.states[sample].tree.add_combination_gates(parent, ids, include_all_negative) {
            Ok(v) => {
                self.touch(sample);
                Ok(v)
            }
            Err(e) => {
                // all or none: some combinations may already be in the tree, so put it back exactly as it was
                self.undo(sample);
                self.states[sample].redo.clear();
                Err(e.to_string())
            }
        }
    }

    /// Add a copy of `gate` under `parent` of `sample` (the pasted gate keeps its channels and scales). One undo step.
    pub fn paste_gate(&mut self, sample: usize, parent: NodeId, gate: sf_gating::Gate, name: &str) -> Result<NodeId, String> {
        if matches!(gate.kind, GateKind::Indexed(_)) {
            return Err("Subsample and plugin populations hold event numbers of one file and cannot be pasted".into());
        }
        if !self.states[sample].tree.is_alive(parent) {
            return Err("That population no longer exists".into());
        }
        let have = self.sample(sample).channels.clone();
        for c in std::iter::once(&gate.x_chan).chain(gate.y_chan.iter()) {
            if !have.contains(c) {
                return Err(format!("This file has no channel '{c}', so the gate cannot be pasted here"));
            }
        }
        self.snapshot(sample);
        match self.states[sample].tree.replace_gate(parent, name, gate) {
            Ok(n) => {
                self.touch(sample);
                Ok(n)
            }
            Err(e) => {
                self.discard_snapshot(sample);
                Err(e.to_string())
            }
        }
    }

    /// A chain of gates, each under the one before, starting under `parent`: ONE undo step. A population of the same
    /// name already at a place in the chain is replaced. Returns the new populations, outermost first.
    pub fn paste_gate_chain(&mut self, sample: usize, parent: NodeId, chain: &[(String, sf_gating::Gate)]) -> Result<Vec<NodeId>, String> {
        if !self.states[sample].tree.is_alive(parent) {
            return Err("That population no longer exists".into());
        }
        let have = self.sample(sample).channels.clone();
        for (_, g) in chain {
            if let Some(c) = std::iter::once(&g.x_chan).chain(g.y_chan.iter()).find(|c| !have.contains(c)) {
                return Err(format!("This file has no channel '{c}'"));
            }
        }
        self.snapshot(sample);
        let mut at = parent;
        let mut made = Vec::new();
        for (name, g) in chain {
            match self.states[sample].tree.replace_gate(at, name, g.clone()) {
                Ok(n) => {
                    made.push(n);
                    at = n;
                }
                Err(e) => {
                    self.undo(sample);
                    self.states[sample].redo.clear();
                    return Err(e.to_string());
                }
            }
        }
        self.touch(sample);
        Ok(made)
    }

    /// A random subsample of `n` events of a population, as a new population named `name` (seeded, so the same
    /// request gives the same events). One undo step.
    pub fn subsample(&mut self, sample: usize, node: NodeId, n: usize, seed: u64, name: &str) -> Result<NodeId, String> {
        if n == 0 {
            return Err("Choose at least one event".into());
        }
        let rows: Vec<usize> = {
            let ev = self.evaluation(sample)?;
            ev.masks.get(node).and_then(|m| m.as_ref()).ok_or("That population no longer exists")?.indices()
        };
        if n >= rows.len() {
            return Err(format!("The population has only {} events; choose fewer", rows.len()));
        }
        let pick = sf_core::rng::Rng::new(seed).choose_sorted(rows.len(), n);
        let ids: Vec<u32> = pick.into_iter().map(|i| rows[i] as u32).collect();
        let made = self.add_index_populations(sample, node, vec![(name.to_string(), ids)])?;
        Ok(made[0])
    }

    /// Swap a window's X and Y axes (channels and scales). Gates drawn on the old axes stay put and are hidden while the
    /// plot shows other axes. A histogram has only one axis, so there is nothing to swap.
    pub fn transpose_axes(&mut self, id: u64) -> Result<(), String> {
        let w = self.window_mut(id).ok_or("No such plot")?;
        if w.kind == PlotKind::Histogram {
            return Err("A histogram has one axis; switch to a 2-D plot to transpose".into());
        }
        std::mem::swap(&mut w.x_chan, &mut w.y_chan);
        std::mem::swap(&mut w.x_scale, &mut w.y_scale);
        w.drawing.cancel();
        Ok(())
    }

    /// Move one axis to the next (`dir > 0`) or previous channel of the sample, wrapping round, and give it that
    /// channel's default scale. Time-like channels are not skipped: the list is the file's own order.
    pub fn step_axis(&mut self, id: u64, x_axis: bool, dir: i32) -> Result<String, String> {
        let sample = self.window(id).ok_or("No such plot")?.sample;
        let (channels, ranges) = {
            let s = self.sample(sample);
            (s.channels.clone(), s.ranges.clone())
        };
        if channels.is_empty() {
            return Err("This file has no channels".into());
        }
        let w = self.window_mut(id).ok_or("No such plot")?;
        if !x_axis && w.kind == PlotKind::Histogram {
            return Err("A histogram has no Y parameter".into());
        }
        let cur = if x_axis { &w.x_chan } else { &w.y_chan };
        let i = channels.iter().position(|c| c == cur).unwrap_or(0) as i64;
        let n = channels.len() as i64;
        let j = ((i + dir.signum() as i64) % n + n) % n;
        let name = channels[j as usize].clone();
        let scale = default_scale(&name, ranges[j as usize]);
        if x_axis {
            w.x_chan = name.clone();
            w.x_scale = scale;
        } else {
            w.y_chan = name.clone();
            w.y_scale = scale;
        }
        w.drawing.cancel();
        Ok(name)
    }

    pub fn undo(&mut self, sample: usize) -> bool {
        let Some(prev) = self.states.get_mut(sample).and_then(|s| s.undo.pop()) else { return false };
        let comp = prev.comp.as_ref().map(|_| self.comp_state(sample));
        let st = &mut self.states[sample];
        st.snaps = st.snaps.saturating_sub(1);
        st.redo.push(Snap { tree: st.tree.clone(), meta: st.meta.clone(), comp, seq: prev.seq, acts: prev.acts.clone() });
        let acts = prev.acts.clone();
        self.restore(sample, prev);
        self.shared_undone(&acts);
        true
    }

    pub fn redo(&mut self, sample: usize) -> bool {
        let Some(next) = self.states.get_mut(sample).and_then(|s| s.redo.pop()) else { return false };
        let comp = next.comp.as_ref().map(|_| self.comp_state(sample));
        self.undo_seq += 1;
        let seq = self.undo_seq;
        let st = &mut self.states[sample];
        st.snaps += 1;
        st.undo.push(Snap { tree: st.tree.clone(), meta: st.meta.clone(), comp, seq, acts: next.acts.clone() });
        let acts = next.acts.clone();
        self.restore(sample, next);
        self.shared_redone(&acts);
        true
    }

    /// Set the events of the index-set population `name` under `parent`, as one undoable step. An existing one is
    /// updated IN PLACE, so the gates drawn below it stay; otherwise it is added.
    pub fn set_index_population(&mut self, sample: usize, parent: NodeId, name: &str, rows: Vec<u32>) -> Result<NodeId, String> {
        if !self.states[sample].tree.is_alive(parent) {
            return Err("that population no longer exists".into());
        }
        let t = &self.states[sample].tree;
        let old = t.children(parent).map_err(|e| e.to_string())?.iter().copied().find(|&k| t.name(k).ok() == Some(name));
        self.snapshot(sample);
        let gate = sf_gating::Gate::indexed(rows);
        let r = match old {
            Some(k) => self.states[sample].tree.reset_gate(k, gate).map(|_| k),
            None => self.states[sample].tree.add_gate(parent, name, gate),
        };
        match r {
            Ok(n) => {
                // other events now: what the note said about the old ones no longer holds
                self.set_node_made(sample, n, None);
                self.touch(sample);
                Ok(n)
            }
            Err(e) => {
                self.discard_snapshot(sample);
                Err(e.to_string())
            }
        }
    }

    /// Add several index-set populations under `parent` as ONE undoable step; same-named siblings get the new events
    /// IN PLACE (never stacked), so the gates drawn below them stay.
    pub fn add_index_populations(&mut self, sample: usize, parent: NodeId, groups: Vec<(String, Vec<u32>)>) -> Result<Vec<NodeId>, String> {
        if !self.states[sample].tree.is_alive(parent) {
            return Err("that population no longer exists".into());
        }
        self.snapshot(sample);
        let mut ids = Vec::new();
        for (name, rows) in groups {
            let gate = sf_gating::Gate::indexed(rows);
            let t = &self.states[sample].tree;
            let old = t.children(parent).ok().and_then(|c| c.iter().copied().find(|&k| t.name(k).ok() == Some(&name) && matches!(t.kind(k), Ok(NodeKind::Gate(_)))));
            let made = match old {
                Some(k) => self.states[sample].tree.reset_gate(k, gate).map(|_| k),
                None => self.states[sample].tree.replace_gate(parent, &name, gate),
            };
            match made {
                Ok(n) => {
                    self.set_node_made(sample, n, None);
                    ids.push(n);
                }
                Err(e) => {
                    // the populations placed before this one are taken back too: all or none
                    self.roll_back(&[sample]);
                    return Err(e.to_string());
                }
            }
        }
        self.touch(sample);
        Ok(ids)
    }

    // ---- quadrant gates -------------------------------------------------------------------------

    /// A quadrant gate: four populations around `(cx, cy)` in the window's display space, named after the
    /// channels (`CD3+ CD4-` ...). All four are added together or none are.
    pub fn commit_quadrants(&mut self, id: u64, cx: f64, cy: f64) -> Result<Vec<NodeId>, String> {
        let w = self.window(id).ok_or("no such window")?.clone();
        self.add_quadrants(w.sample, w.node, (&w.x_chan, &w.x_scale), (&w.y_chan, &w.y_scale), cx, cy)
    }

    /// FlowJo's bisector: a "-" and a "+" population under `parent`, split on `chan` at `cx` (display space of
    /// `scale`). Together they hold every event of the parent. One undo step.
    pub fn add_bisector(&mut self, sample: usize, parent: NodeId, chan: &str, scale: &ScaleSpec, cx: f64) -> Result<Vec<NodeId>, String> {
        self.as_one_step(|s| s.add_bisector_step(sample, parent, chan, scale, cx))
    }

    fn add_bisector_step(&mut self, sample: usize, parent: NodeId, chan: &str, scale: &ScaleSpec, cx: f64) -> Result<Vec<NodeId>, String> {
        if sample >= self.states.len() || !self.states[sample].tree.is_alive(parent) {
            return Err("that population no longer exists".into());
        }
        let s = self.gate_word(chan);
        let names = [format!("{s}-"), format!("{s}+")];
        let t = &self.states[sample].tree;
        if let Some(n) = names.iter().find(|n| t.children(parent).map_or(false, |c| c.iter().any(|&k| t.name(k).ok() == Some(n.as_str())))) {
            return Err(format!("'{n}' already exists at this level"));
        }
        let open = 1e300;
        // both gates are made (and checked) before anything changes: a refusal leaves no undo step behind
        let gates = [sf_gating::Gate::interval(chan, -open, cx), sf_gating::Gate::interval(chan, cx, open)];
        let gates: Vec<sf_gating::Gate> = gates.into_iter().map(|g| g.map(|g| g.with_scales(scale.clone(), ScaleSpec::Identity)).map_err(|e| e.to_string())).collect::<Result<_, _>>()?;
        self.snapshot(sample);
        let mut ids = Vec::new();
        for (name, g) in names.iter().zip(gates) {
            match self.states[sample].tree.add_gate(parent, name, g) {
                Ok(n) => ids.push(n),
                Err(e) => {
                    self.undo(sample);
                    self.states[sample].redo.clear();
                    return Err(e.to_string());
                }
            }
        }
        self.touch(sample);
        self.apply_new_gates(sample, &ids);
        Ok(ids)
    }

    /// Four quadrant populations under `parent`, crossing at `(cx, cy)` in the axes' display space. One undo step.
    pub fn add_quadrants(&mut self, sample: usize, parent: NodeId, xa: (&str, &ScaleSpec), ya: (&str, &ScaleSpec), cx: f64, cy: f64) -> Result<Vec<NodeId>, String> {
        self.as_one_step(|s| s.add_quadrants_step(sample, parent, xa, ya, cx, cy))
    }

    fn add_quadrants_step(&mut self, sample: usize, parent: NodeId, xa: (&str, &ScaleSpec), ya: (&str, &ScaleSpec), cx: f64, cy: f64) -> Result<Vec<NodeId>, String> {
        if sample >= self.states.len() || !self.states[sample].tree.is_alive(parent) {
            return Err("that population no longer exists".into());
        }
        let w = GraphWindow { id: 0, sample, node: parent, x_chan: xa.0.to_string(), y_chan: ya.0.to_string(), x_scale: xa.1.clone(), y_scale: ya.1.clone(), tool: Tool::Pointer, drawing: Drawing::default(), status: String::new(), kind: PlotKind::Pseudocolor };
        let (x, y) = (self.gate_word(&w.x_chan), self.gate_word(&w.y_chan));
        let specs = [(sf_gating::Quad::Q1, format!("{x}+ {y}+")), (sf_gating::Quad::Q2, format!("{x}- {y}+")), (sf_gating::Quad::Q3, format!("{x}- {y}-")), (sf_gating::Quad::Q4, format!("{x}+ {y}-"))];
        let existing: Vec<String> = self.states[w.sample].tree.children(w.node).map_err(|e| e.to_string())?.iter().filter_map(|&c| self.states[w.sample].tree.name(c).ok().map(str::to_string)).collect();
        if let Some((_, n)) = specs.iter().find(|(_, n)| existing.contains(n)) {
            return Err(format!("'{n}' already exists at this level"));
        }
        // the four gates are made (and checked) before anything changes
        let gates: Vec<(String, sf_gating::Gate)> = specs.into_iter().map(|(q, name)| sf_gating::Gate::quadrant(&w.x_chan, &w.y_chan, q, cx, cy).map(|g| (name, g.with_scales(w.x_scale.clone(), w.y_scale.clone()))).map_err(|e| e.to_string())).collect::<Result<_, _>>()?;
        self.snapshot(w.sample);
        let mut ids = Vec::new();
        for (name, g) in gates {
            match self.states[w.sample].tree.add_gate(w.node, &name, g) {
                Ok(n) => ids.push(n),
                Err(e) => {
                    // all four or none: put the tree back exactly as it was
                    self.undo(w.sample);
                    self.states[w.sample].redo.clear();
                    return Err(e.to_string());
                }
            }
        }
        self.touch(w.sample);
        self.apply_new_gates(w.sample, &ids);
        Ok(ids)
    }

    /// The populations made together with `node` by one quadrant gate (itself included): the quadrant sectors under
    /// the same parent that share its axes, scales and crosshair.
    pub fn quadrant_set(&self, sample: usize, node: NodeId) -> Vec<NodeId> {
        let t = &self.states[sample].tree;
        let Some(g) = self.gate_of(sample, node).filter(|g| matches!(g.kind, GateKind::Quadrant(_)) && g.xs.len() == 1) else { return vec![] };
        let Some(parent) = t.parent(node).ok().flatten() else { return vec![] };
        t.children(parent)
            .map(|c| c.to_vec())
            .unwrap_or_default()
            .into_iter()
            .filter(|&k| matches!(t.kind(k), Ok(NodeKind::Gate(h)) if matches!(h.kind, GateKind::Quadrant(_)) && h.xs.len() == 1 && h.x_chan == g.x_chan && h.y_chan == g.y_chan && h.x_scale == g.x_scale && h.y_scale == g.y_scale && h.xs[0] == g.xs[0] && h.ys[0] == g.ys[0]))
            .collect()
    }

    /// Move a quadrant gate's crosshair to `(cx, cy)` (display space). The four populations it made move together,
    /// as ONE undoable step, and keep their names and everything gated below them. Returns how many moved.
    pub fn move_quadrants(&mut self, sample: usize, node: NodeId, cx: f64, cy: f64) -> Result<usize, String> {
        self.as_one_step(|s| s.move_quadrants_step(sample, node, cx, cy))
    }

    fn move_quadrants_step(&mut self, sample: usize, node: NodeId, cx: f64, cy: f64) -> Result<usize, String> {
        if !(cx.is_finite() && cy.is_finite()) {
            return Err("The crosshair must stay on the plot".into());
        }
        let set = self.quadrant_set(sample, node);
        if set.is_empty() {
            return Err("That population is not part of a quadrant gate".into());
        }
        self.snapshot(sample);
        for &k in &set {
            let Some(mut g) = self.gate_of(sample, k) else { continue };
            g.xs[0] = cx;
            g.ys[0] = cy;
            if let Err(e) = self.states[sample].tree.set_gate(k, g) {
                // all or none: put the tree back
                self.undo(sample);
                self.states[sample].redo.clear();
                return Err(e.to_string());
            }
        }
        self.touch(sample);
        for &k in &set {
            self.propagate_if_synced(sample, k);
        }
        Ok(set.len())
    }

    // ---- compensation ---------------------------------------------------------------------------

    /// Apply a spillover matrix to one sample. Gates and windows that use `Comp-` channels follow.
    pub fn set_compensation(&mut self, sample: usize, info: &CompInfo, mode: Mode) -> Result<(), String> {
        self.samples[sample].set_compensation(info, mode)?;
        self.norm_follows(sample);
        self.columns_changed(sample);
        Ok(())
    }

    /// The user's (or an agent's) own act of compensating: one undo step, on every sample it reached. Returns the
    /// samples it could not be done on, with why.
    pub fn compensate(&mut self, samples: &[usize], info: &CompInfo, mode: Mode) -> Vec<String> {
        self.as_one_step(|s| {
            let mut failed = Vec::new();
            for &i in samples {
                s.snapshot_with_comp(i);
                if let Err(e) = s.set_compensation(i, info, mode) {
                    s.discard_snapshot(i);
                    failed.push(format!("{}: {e}", s.samples[i].name));
                }
            }
            failed
        })
    }

    /// Take the compensation off, as one undo step.
    pub fn uncompensate(&mut self, samples: &[usize]) {
        self.as_one_step(|s| {
            for &i in samples.iter().filter(|&&i| s.samples[i].comp.is_some()).copied().collect::<Vec<_>>().iter() {
                s.snapshot_with_comp(i);
                s.clear_compensation(i);
            }
        })
    }

    /// The `Norm-` channels made from `Comp-` channels follow a change of the compensation.
    fn norm_follows(&mut self, i: usize) {
        let Some(n) = self.norm.clone().filter(|n| n.channels.iter().any(|c| c.starts_with(crate::sample::COMP_PREFIX))) else { return };
        if let crate::batch_norm::How::Combat { .. } = n.how {
            // it corrects every file from all of them together: one changed file makes the whole of it old
            self.clear_normalization();
            self.log.push("The batch correction was worked out on the compensation before this change, so its Norm- channels were removed. Run it again.".into());
            return;
        }
        match n.columns_for(&self.samples[i]) {
            Ok(Some((names, cols, _))) => {
                let ranges: Vec<f64> = n.channels.iter().map(|c| self.samples[i].channel_index(c).map_or(262_144.0, |k| self.samples[i].ranges[k])).collect();
                let _ = self.samples[i].set_normalized(names, cols, ranges);
                self.log.push(format!("{}: its Norm- channels were worked out again from the new compensation; the batch correction itself was learned before it, so run it again for final numbers", self.samples[i].name));
            }
            Ok(None) => {}
            Err(e) => {
                self.samples[i].clear_normalized();
                self.log.push(format!("Its Norm- channels were removed: {e}"));
            }
        }
    }

    /// Drop the undo and redo steps of a sample whose gates are drawn on channels starting with `prefix` (and the steps
    /// beyond them), when those channels are about to mean something else.
    pub(crate) fn forget_steps_on(&mut self, sample: usize, prefix: &str) {
        let drawn_on = |t: &GateTree| {
            (0..t.id_bound()).any(|n| t.is_alive(n) && matches!(t.kind(n), Ok(NodeKind::Gate(g)) if !matches!(g.kind, GateKind::Indexed(_)) && (g.x_chan.starts_with(prefix) || g.y_chan.as_deref().is_some_and(|y| y.starts_with(prefix)))))
        };
        let st = &mut self.states[sample];
        for list in [&mut st.undo, &mut st.redo] {
            if let Some(k) = list.iter().rposition(|s| drawn_on(&s.tree)) {
                list.drain(..=k);
            }
        }
    }

    /// Attach `Unmix-` channels (`data[c][event]`) to a sample, replacing earlier ones. Gates and axes on them follow.
    pub fn set_unmixed(&mut self, sample: usize, names: Vec<String>, data: Vec<Vec<f32>>, range: f64) -> Result<(), String> {
        self.samples[sample].set_unmixed(names, data, range)?;
        self.columns_changed(sample);
        Ok(())
    }

    /// Turn every geometric gate drawn on channels starting with `prefix` into the fixed set of events it holds
    /// now (one undoable step per sample; names, children and places in the tree are kept). Used before a map's
    /// coordinates are replaced: a rectangle drawn on the old map would otherwise silently select other cells on
    /// the new one. Group ownership of such gates ends, since their shape no longer means anything.
    pub fn freeze_gates_on(&mut self, sample: usize, prefix: &str) -> Result<usize, String> {
        let on_map = |g: &sf_gating::Gate| !matches!(g.kind, GateKind::Indexed(_)) && (g.x_chan.starts_with(prefix) || g.y_chan.as_deref().map_or(false, |y| y.starts_with(prefix)));
        let mut nodes: Vec<NodeId> = Vec::new();
        {
            let t = &self.states[sample].tree;
            let mut stack = vec![GateTree::ROOT];
            while let Some(n) = stack.pop() {
                if let Ok(kids) = t.children(n) {
                    stack.extend(kids.iter().copied());
                }
                if matches!(t.kind(n), Ok(NodeKind::Gate(g)) if on_map(g)) {
                    nodes.push(n);
                }
            }
        }
        if nodes.is_empty() {
            return Ok(0);
        }
        let frozen: Vec<(NodeId, Vec<u32>)> = {
            let ev = self.evaluation(sample)?;
            nodes.iter().map(|&n| (n, ev.masks.get(n).and_then(|m| m.as_ref()).map(|m| m.indices().into_iter().map(|r| r as u32).collect()).unwrap_or_default())).collect()
        };
        self.snapshot(sample);
        for (n, rows) in frozen {
            self.states[sample].tree.reset_gate(n, sf_gating::Gate::indexed(rows)).map_err(|e| e.to_string())?;
        }
        self.applied.retain(|a| !on_map(&a.gate));
        self.touch(sample);
        Ok(nodes.len())
    }

    /// Attach a pooled map's coordinates to a sample as `Map-1` / `Map-2` (see [`LoadedSample::set_map`]).
    pub fn set_map(&mut self, sample: usize, x: Vec<f32>, y: Vec<f32>, range: f64) -> Result<(), String> {
        self.samples[sample].set_map(x, y, range)?;
        self.columns_changed(sample);
        Ok(())
    }

    /// What the sample was unmixed with, for the workspace file (see `spectral_app::unmix_again`).
    pub(crate) fn keep_unmix_recipe(&mut self, sample: usize, r: Json) {
        self.samples[sample].unmix_recipe = Some(std::sync::Arc::new(r));
    }

    pub fn clear_map(&mut self, sample: usize) {
        self.samples[sample].clear_map();
        self.columns_changed(sample);
    }

    pub fn clear_unmixed(&mut self, sample: usize) {
        self.samples[sample].clear_unmixed();
        self.columns_changed(sample);
    }

    /// Put a batch normalisation's `Norm-` channels on every sample of its batches (other samples lose theirs).
    /// Returns notes (events left unchanged, samples that could not be normalised).
    pub fn set_normalization(&mut self, setup: crate::batch_norm::NormSetup) -> Vec<String> {
        let mut notes = Vec::new();
        let mut together = None;
        if let crate::batch_norm::How::Combat { .. } = setup.how {
            match setup.combat_columns(&self.samples) {
                Ok((cols, n)) => {
                    notes.extend(n);
                    together = Some(cols.into_iter().collect::<std::collections::BTreeMap<_, _>>());
                }
                Err(e) => {
                    self.clear_normalization();
                    return vec![format!("not normalised: {e}")];
                }
            }
        }
        for i in 0..self.samples.len() {
            let res = match &mut together {
                Some(t) => Ok(t.remove(&i).map(|c| (setup.channels.iter().map(|ch| format!("{}{ch}", crate::batch_norm::NORM_PREFIX)).collect(), c, Vec::new()))),
                None => setup.columns_for(&self.samples[i]),
            };
            match res {
                Ok(Some((names, cols, n))) => {
                    let ranges: Vec<f64> = setup.channels.iter().map(|c| self.samples[i].channel_index(c).map_or(262_144.0, |k| self.samples[i].ranges[k])).collect();
                    if let Err(e) = self.samples[i].set_normalized(names, cols, ranges) {
                        notes.push(format!("{}: {e}", self.samples[i].name));
                    }
                    notes.extend(n);
                }
                Ok(None) => self.samples[i].clear_normalized(),
                Err(e) => {
                    self.samples[i].clear_normalized();
                    notes.push(e);
                }
            }
            self.columns_changed(i);
        }
        self.norm = Some(setup);
        notes
    }

    pub fn clear_normalization(&mut self) {
        for i in 0..self.samples.len() {
            self.samples[i].clear_normalized();
            self.columns_changed(i);
        }
        self.norm = None;
    }

    pub fn clear_compensation(&mut self, sample: usize) {
        self.samples[sample].clear_compensation();
        self.norm_follows(sample);
        self.columns_changed(sample);
    }

    /// Apply the same matrix to every sample that has all its detectors; returns the names of the samples
    /// it could not be applied to.
    pub fn set_compensation_all(&mut self, info: &CompInfo, mode: Mode) -> Vec<String> {
        self.compensate(&(0..self.samples.len()).collect::<Vec<_>>(), info, mode)
    }

    /// Mutable access to the raw samples is deliberately not offered; modules read through this.
    pub fn sample(&self, i: usize) -> &LoadedSample {
        &self.samples[i]
    }

    // ---- FMO reference levels --------------------------------------------------------------------

    /// The marker on a channel: the name the user gave it, else the label the FCS files carry (`$PnS`).
    /// Compensated channels share the name of the detector they come from.
    pub fn marker(&self, channel: &str) -> Option<String> {
        let base = channel.strip_prefix(crate::sample::COMP_PREFIX).unwrap_or(channel);
        for key in [channel, base] {
            if let Some(m) = self.markers.get(key) {
                return Some(m.trim().to_string()).filter(|m| !m.is_empty());
            }
        }
        for key in [channel, base] {
            for s in &self.samples {
                if let Some(i) = s.channels.iter().position(|c| c == key) {
                    let l = s.labels.get(i).map(|l| l.trim()).unwrap_or("");
                    if !l.is_empty() && !l.eq_ignore_ascii_case(key) {
                        return Some(l.to_string());
                    }
                }
            }
        }
        // no $PnS: a marker written into the channel's own name ("CD8 PerCP-Cy55 FLR-A", S08-3)
        crate::panel_check::marker_in_name(base)
    }

    /// What the user typed for a channel, if anything (see [`Session::marker`] for what is shown).
    pub fn marker_override(&self, channel: &str) -> Option<&str> {
        self.markers.get(channel).map(|s| s.as_str())
    }

    /// The word a bisector's or quadrant's populations are named with: the channel's marker (CD4 for BV711-A when
    /// it carries CD4, so the halves are CD4- and CD4+), else the channel without its -A/-H/-W.
    pub fn gate_word(&self, channel: &str) -> String {
        self.marker(channel).unwrap_or_else(|| short_name(channel))
    }

    /// Name a channel's marker for the whole session. `None` goes back to the label in the FCS files.
    pub fn set_marker(&mut self, channel: &str, name: Option<&str>) {
        match name {
            Some(n) => self.markers.insert(channel.to_string(), n.trim().to_string()),
            None => self.markers.remove(channel),
        };
    }

    /// A channel as it is shown on axes and in menus: `BV711-A :: CD45`, or just the channel.
    pub fn channel_label(&self, channel: &str) -> String {
        match self.marker(channel) {
            Some(m) => format!("{channel} :: {m}"),
            None => channel.to_string(),
        }
    }

    pub fn fmo(&self, channel: &str) -> Option<&Fmo> {
        self.fmo.get(channel)
    }

    pub fn fmo_all(&self) -> &BTreeMap<String, Fmo> {
        &self.fmo
    }

    pub fn clear_fmo(&mut self, channel: &str) {
        self.fmo.remove(channel);
    }

    /// Move an existing level (dragging its line); the source and percentile it was set with are kept.
    pub fn move_fmo(&mut self, channel: &str, level: f64) {
        if let (Some(f), true) = (self.fmo.get_mut(channel), level.is_finite()) {
            f.level = level;
        }
    }

    /// Record the `percentile` of the window's population as the FMO level of the channel(s) it shows (the Y channel
    /// only when the plot is not a histogram). Returns `(channel, level)` for each one set.
    pub fn set_fmo_from_window(&mut self, id: u64, percentile: f64) -> Result<Vec<(String, f64)>, String> {
        let w = self.window(id).ok_or("no such window")?.clone();
        if !(0.0..=100.0).contains(&percentile) {
            return Err("the percentile must be between 0 and 100".into());
        }
        let mut channels = vec![w.x_chan.clone()];
        if w.kind != PlotKind::Histogram && w.y_chan != w.x_chan {
            channels.push(w.y_chan.clone());
        }
        let source = format!("{} · {}", self.samples[w.sample].name, self.states[w.sample].tree.path(w.node).map(|p| if p.is_empty() { "All Events".to_string() } else { p.join(" ▸ ") }).unwrap_or_default());
        let mut done = Vec::new();
        for ch in channels {
            let vals: Vec<f64> = self.population_values(w.sample, w.node, &ch)?.into_iter().filter(|v| v.is_finite()).collect();
            if vals.is_empty() {
                return Err(format!("there are no events with a value for {ch} in this population"));
            }
            let level = sf_core::stats::percentile(&vals, percentile);
            self.fmo.insert(ch.clone(), Fmo { level, source: source.clone(), n: vals.len(), percentile });
            done.push((ch, level));
        }
        Ok(done)
    }

    /// Record the `percentile` of a population's values on `channel` as the channel's FMO level (the same record the
    /// window's "Set FMO" makes): read from an FMO tube that lacks that marker's dye.
    pub fn set_fmo_from_population(&mut self, sample: usize, node: NodeId, channel: &str, percentile: f64) -> Result<f64, String> {
        if !(0.0..=100.0).contains(&percentile) {
            return Err("the percentile must be between 0 and 100".into());
        }
        let vals: Vec<f64> = self.population_values(sample, node, channel)?.into_iter().filter(|v| v.is_finite()).collect();
        if vals.is_empty() {
            return Err(format!("there are no events with a value for {channel} in this population"));
        }
        let level = sf_core::stats::percentile(&vals, percentile);
        let source = format!("{} · {}", self.samples[sample].name, self.states[sample].tree.path(node).map(|p| if p.is_empty() { "All Events".to_string() } else { p.join(" ▸ ") }).unwrap_or_default());
        self.fmo.insert(channel.to_string(), Fmo { level, source, n: vals.len(), percentile });
        Ok(level)
    }

    /// Record a level computed elsewhere (a virtual FMO) as the channel's FMO level.
    pub fn set_fmo_level(&mut self, channel: &str, level: f64, source: String, n: usize, percentile: f64) {
        if level.is_finite() {
            self.fmo.insert(channel.to_string(), Fmo { level, source, n, percentile });
        }
    }

    /// Fraction (0..=1) of a population's events at or above the channel's FMO level.
    pub fn fraction_above_fmo(&mut self, sample: usize, node: NodeId, channel: &str) -> Option<f64> {
        let level = self.fmo.get(channel)?.level;
        let vals = self.population_values(sample, node, channel).ok()?;
        let finite: Vec<f64> = vals.into_iter().filter(|v| v.is_finite()).collect();
        (!finite.is_empty()).then(|| finite.iter().filter(|&&v| v >= level).count() as f64 / finite.len() as f64)
    }

    // ---- workspace persistence ------------------------------------------------------------------

    pub fn to_workspace_json(&self) -> Json {
        let mut gates = BTreeMap::new();
        for (s, st) in self.samples.iter().zip(&self.states) {
            gates.insert(s.name.clone(), SampleGates { tree: st.tree.clone(), meta: st.meta.clone() });
        }
        let samples: Vec<Json> = self
            .samples
            .iter()
            .map(|s| Json::obj().with("name", Json::Str(s.name.clone())).with("file", s.path.as_ref().map_or(Json::Null, |p| Json::Str(p.display().to_string()))))
            .chain(self.waiting.iter().map(|(n, w)| w.get("sample").cloned().unwrap_or_else(|| Json::obj().with("name", Json::Str(n.clone())).with("file", Json::Null))))
            .collect();
        let mut unmixed = Json::obj();
        for s in &self.samples {
            if let Some(u) = &s.unmix_recipe {
                unmixed = unmixed.with(&s.name, (**u).clone());
            }
        }
        let mut comp = Json::obj();
        for s in &self.samples {
            if let Some(c) = &s.comp {
                let det = Json::Arr(c.detectors.iter().map(|d| Json::Str(d.clone())).collect());
                let sp = Json::Arr(c.spill.iter().map(|v| Json::num(*v)).collect());
                let mode = if s.comp_mode == Mode::NonNegative { "non_negative" } else { "standard" };
                comp = comp.with(&s.name, Json::obj().with("detectors", det).with("spill", sp).with("source", Json::Str(c.source.clone())).with("mode", Json::Str(mode.into())));
            }
        }
        let mut fmo = Json::obj();
        for (ch, f) in &self.fmo {
            fmo = fmo.with(ch, Json::obj().with("level", Json::num(f.level)).with("source", Json::Str(f.source.clone())).with("n", Json::num(f.n as f64)).with("percentile", Json::num(f.percentile)));
        }
        // the pooled map: each sample's pooled events and their positions, so map gates reopen exactly
        let mut maps = Json::obj();
        for s in &self.samples {
            let (Some(cx), Some(cy)) = (s.channel_index("Map-1"), s.channel_index("Map-2")) else { continue };
            let d = s.channels.len();
            let rows: Vec<usize> = (0..s.n_events).filter(|&r| s.events[r * d + cx].is_finite() && s.events[r * d + cy].is_finite()).collect();
            let col = |c: usize| Json::Arr(rows.iter().map(|&r| Json::num(s.events[r * d + c] as f64)).collect());
            maps = maps.with(&s.name, Json::obj().with("rows", Json::Arr(rows.iter().map(|&r| Json::num(r as f64)).collect())).with("x", col(cx)).with("y", col(cy)).with("range", Json::num(s.ranges[cx])));
        }
        let mut markers = Json::obj();
        for (ch, m) in &self.markers {
            markers = markers.with(ch, Json::Str(m.clone()));
        }
        let labels = Json::Arr(
            self.label_offsets
                .iter()
                .map(|(p, (dx, dy))| Json::obj().with("population", Json::Arr(p.iter().map(|n| Json::Str(n.clone())).collect())).with("dx", Json::num(*dx as f64)).with("dy", Json::num(*dy as f64)))
                .collect(),
        );
        let mut gates = workspace_to_json(&gates);
        let (mut old_kind, mut undivided) = (Vec::new(), Vec::new());
        for (name, w) in &self.waiting {
            for (section, key) in PER_SAMPLE {
                let Some(v) = w.get(key) else { continue };
                let slot = match section {
                    "gates" => &mut gates,
                    "compensation" => &mut comp,
                    "maps" => &mut maps,
                    _ => &mut unmixed,
                };
                *slot = std::mem::replace(slot, Json::Null).with(name, v.clone());
            }
            if w.get("legacy_log").is_some() {
                old_kind.push(Json::Str(name.clone()));
            }
            if w.get("legacy_gain").is_some() {
                undivided.push(Json::Str(name.clone()));
            }
        }
        let doc = Json::obj();
        let doc = if old_kind.is_empty() { doc } else { doc.with("legacy_log_samples", Json::Arr(old_kind)) };
        let doc = if undivided.is_empty() { doc } else { doc.with("legacy_gain_samples", Json::Arr(undivided)) };
        doc.with("unmixed", unmixed).with("format", Json::Str(legacy_log::WORKSPACE_FORMAT.into())).with("samples", Json::Arr(samples)).with("gates", gates).with("compensation", comp).with("fmo", fmo).with("markers", markers).with("label_offsets", labels).with("gate_stats", self.gate_stats_json()).with("maps", maps).with("map_info", self.map_info.clone().map_or(Json::Null, Json::Str)).with("map_features", Json::Arr(self.map_features.iter().map(|f| Json::Str(f.clone())).collect())).with("map_cofactor", Json::num(self.map_cofactor)).with("groups", self.groups_to_json()).with("normalization", self.norm.as_ref().map_or(Json::Null, |n| n.to_json())).with("formulas", Json::Arr(self.formulas.iter().map(|f| Json::obj().with("name", Json::Str(f.name.clone())).with("expression", Json::Str(f.expression.clone()))).collect())).with("images", self.images_json())
            .with("scale_defaults", Json::Obj(self.scale_defaults.iter().map(|(c, s)| (c.clone(), Json::Str(s.to_text()))).collect()))
            .with("expected", self.expected_json(|_| true))
            .with("auto_range", Json::Str(if self.robust_range { "robust" } else { "all" }.into()))
            .with("about_samples", Json::Arr(self.about.iter().map(|(c, v)| Json::obj().with("column", Json::Str(c.clone())).with("values", Json::Obj(v.iter().filter(|x| !x.1.trim().is_empty()).map(|(k, x)| (k.clone(), Json::Str(x.clone()))).collect()))).collect()))
    }

    fn gate_stats_json(&self) -> Json {
        Json::Arr(
            self.gate_stats
                .iter()
                .map(|(p, list)| {
                    let stats = list.iter().filter_map(|g| g.metric.code().map(|c| Json::obj().with("metric", Json::Str(c)).with("channel", Json::Str(g.channel.clone())))).collect();
                    Json::obj().with("population", Json::Arr(p.iter().map(|n| Json::Str(n.clone())).collect())).with("stats", Json::Arr(stats))
                })
                .collect(),
        )
    }

    fn read_gate_stats(&mut self, doc: &Json) {
        self.gate_stats.clear();
        for e in doc.get("gate_stats").and_then(Json::as_arr).unwrap_or(&[]) {
            let path: Vec<String> = e.get("population").and_then(Json::as_arr).map(|a| a.iter().filter_map(|n| n.as_str().map(str::to_string)).collect()).unwrap_or_default();
            let list: Vec<crate::stats_table::GateStat> = e
                .get("stats")
                .and_then(Json::as_arr)
                .unwrap_or(&[])
                .iter()
                .filter_map(|s| Some(crate::stats_table::GateStat { metric: crate::stats_table::Metric::from_code(s.get("metric")?.as_str()?).ok()?, channel: s.get("channel").and_then(Json::as_str).unwrap_or("").to_string() }))
                .collect();
            if !path.is_empty() && !list.is_empty() {
                self.gate_stats.insert(path, list);
            }
        }
    }

    /// Replace the gating trees of the currently loaded samples with those in a saved workspace (matched by
    /// sample name). Returns warnings: gates for samples that are not loaded, and any repair the loader made.
    pub fn apply_workspace_json(&mut self, doc: &Json) -> Result<Vec<String>, String> {
        let gates = doc.get("gates").ok_or("this file has no 'gates' section")?;
        // saved before log-amplified channels were decoded: its gates there hold channel numbers (converted below)
        let legacy_log = doc.get("format").and_then(Json::as_str) == Some(legacy_log::LEGACY_FORMAT);
        // saved before the gain was divided out
        let undivided = legacy_log || doc.get("format").and_then(Json::as_str) == Some(legacy_log::UNDIVIDED_FORMAT);
        let mut notes = Vec::new();
        // the pooled map goes back on first, so the gates drawn on Map-1 / Map-2 find their channels
        self.map_info = doc.get("map_info").and_then(Json::as_str).map(str::to_string);
        self.map_features = doc.get("map_features").and_then(Json::as_arr).map(|a| a.iter().filter_map(|f| f.as_str().map(str::to_string)).collect()).unwrap_or_default();
        self.map_cofactor = doc.get("map_cofactor").and_then(Json::as_f64).unwrap_or(150.0);
        for i in 0..self.samples.len() {
            self.samples[i].clear_map();
        }
        for i in 0..self.samples.len() {
            let name = self.samples[i].name.clone();
            // a sample the workspace holds without compensation or unmixing was gated without them
            let had = |section: &str| doc.get(section).is_some_and(|s| s.get(&name).is_some());
            if had("gates") {
                if self.samples[i].comp.is_some() && !had("compensation") {
                    self.samples[i].clear_compensation();
                }
                if self.samples[i].unmixed && !had("unmixed") {
                    self.samples[i].clear_unmixed();
                }
            }
            let mut d = Json::obj();
            for (section, key) in PER_SAMPLE {
                if let Some(v) = doc.get(section).and_then(|s| s.get(&name)).filter(|_| key != "gates") {
                    d = d.with(key, v.clone());
                }
            }
            self.sample_data_from_json(i, &d, &mut notes);
        }
        // batch normalisation after compensation (it may be computed on Comp- channels), before the gates on Norm- channels
        match doc.get("normalization") {
            Some(n @ Json::Obj(_)) => match crate::batch_norm::NormSetup::from_json(n) {
                Ok(setup) => notes.extend(self.set_normalization(setup)),
                Err(e) => notes.push(format!("the saved batch normalisation could not be restored: {e}")),
            },
            _ => self.clear_normalization(),
        }
        // linked images and the Img- feature channels: before the formulas (which may read them) and the gates
        notes.extend(self.read_images_json(doc.get("images")));
        // formula channels last: they may read Comp-, Unmix- or Norm- channels; before the gates drawn on them
        let mut fx = Vec::new();
        for f in doc.get("formulas").and_then(Json::as_arr).unwrap_or(&[]) {
            let (n, e) = (f.get("name").and_then(Json::as_str).unwrap_or(""), f.get("expression").and_then(Json::as_str).unwrap_or(""));
            match crate::formula::Formula::parse(n, e) {
                Ok(f) => fx.push(f),
                Err(err) => notes.push(format!("the saved formula channel {n} ({e}) could not be read: {err}")),
            }
        }
        notes.extend(self.set_formulas(fx));
        let (mut loaded, mut warnings) = workspace_from_json(gates, "All Events").map_err(|e| e.to_string())?;
        warnings.extend(notes);
        self.markers.clear();
        if let Some(Json::Obj(markers)) = doc.get("markers") {
            for (ch, m) in markers {
                if let Some(m) = m.as_str() {
                    self.markers.insert(ch.clone(), m.to_string());
                }
            }
        }
        self.read_gate_stats(doc);
        self.expected.clear();
        self.add_expected(doc);
        self.scale_defaults.clear();
        self.scale_guessed.clear();
        if let Some(Json::Obj(sd)) = doc.get("scale_defaults") {
            for (ch, t) in sd {
                match t.as_str().map(ScaleSpec::parse) {
                    Some(Ok((spec, _))) => {
                        self.scale_defaults.insert(ch.clone(), spec);
                    }
                    _ => warnings.push(format!("the saved default scale of {ch} could not be read")),
                }
            }
        }
        // the older "robust_range" key was saved but never read (always false, the robust range was used anyway): ignored
        self.robust_range = doc.get("auto_range").and_then(Json::as_str) != Some("all");
        self.about = doc.get("about_samples").and_then(Json::as_arr).unwrap_or(&[]).iter().filter_map(|c| {
            let v = c.get("values")?.as_obj()?.iter().filter_map(|(k, x)| Some((k.clone(), x.as_str()?.to_string()))).collect();
            Some((c.get("column")?.as_str()?.to_string(), v))
        }).collect();
        self.label_offsets.clear();
        for l in doc.get("label_offsets").and_then(Json::as_arr).unwrap_or(&[]) {
            let path: Vec<String> = l.get("population").and_then(Json::as_arr).map(|a| a.iter().filter_map(|n| n.as_str().map(str::to_string)).collect()).unwrap_or_default();
            if let (false, Some(dx), Some(dy)) = (path.is_empty(), l.get("dx").and_then(Json::as_f64), l.get("dy").and_then(Json::as_f64)) {
                self.label_offsets.insert(path, (dx as f32, dy as f32));
            }
        }
        self.fmo.clear();
        if let Some(Json::Obj(fmo)) = doc.get("fmo") {
            for (ch, f) in fmo {
                match f.get("level").and_then(Json::as_f64).filter(|v| v.is_finite()) {
                    Some(level) => {
                        let source = f.get("source").and_then(Json::as_str).unwrap_or("workspace").to_string();
                        let n = f.get("n").and_then(Json::as_f64).unwrap_or(0.0) as usize;
                        let percentile = f.get("percentile").and_then(Json::as_f64).unwrap_or(95.0);
                        self.fmo.insert(ch.clone(), Fmo { level, source, n, percentile });
                    }
                    None => warnings.push(format!("the saved FMO level for {ch} is not a number and was ignored")),
                }
            }
        }
        let mut from_doc = Vec::new();
        for i in 0..self.samples.len() {
            let name = self.samples[i].name.clone();
            if let Some(sg) = loaded.remove(&name) {
                self.states[i].tree = sg.tree;
                self.states[i].meta = sg.meta;
                self.states[i].undo.clear();
                self.states[i].redo.clear();
                self.touch(i);
                from_doc.push(i);
            }
        }
        // what belongs to files that are not loaded is kept as it was saved, so saving again does not lose it
        self.waiting.clear();
        let old_kind: Vec<&str> = doc.get("legacy_log_samples").and_then(Json::as_arr).unwrap_or(&[]).iter().filter_map(Json::as_str).collect();
        let old_gain: Vec<&str> = doc.get("legacy_gain_samples").and_then(Json::as_arr).unwrap_or(&[]).iter().filter_map(Json::as_str).collect();
        let mut away: std::collections::BTreeSet<String> = loaded.keys().cloned().collect();
        away.extend(doc.get("samples").and_then(Json::as_arr).unwrap_or(&[]).iter().filter_map(|s| s.get("name").and_then(Json::as_str)).filter(|n| !self.samples.iter().any(|s| s.name == *n)).map(str::to_string));
        for name in away {
            let mut w = Json::obj();
            for (section, key) in PER_SAMPLE {
                if let Some(v) = doc.get(section).and_then(|s| s.get(&name)) {
                    w = w.with(key, v.clone());
                }
            }
            if let Some(f) = doc.get("images").and_then(|i| i.get("features")).and_then(|f| f.get(&name)) {
                w = w.with("features", f.clone());
            }
            if let Some(s) = doc.get("samples").and_then(Json::as_arr).unwrap_or(&[]).iter().find(|s| s.get("name").and_then(Json::as_str) == Some(name.as_str())) {
                w = w.with("sample", s.clone());
            }
            if legacy_log || old_kind.contains(&name.as_str()) {
                w = w.with("legacy_log", Json::Bool(true));
            }
            if undivided || old_gain.contains(&name.as_str()) {
                w = w.with("legacy_gain", Json::Bool(true));
            }
            if loaded.contains_key(&name) {
                warnings.push(format!("the workspace has gates for '{name}', which is not loaded: they are kept, saved with the workspace, and come back when its file is opened"));
            }
            self.waiting.insert(name, w);
        }
        let sharing = doc.get("groups").cloned().unwrap_or_else(Json::obj);
        warnings.extend(self.groups_from_json(&sharing));
        if legacy_log {
            for &i in &from_doc {
                warnings.extend(self.convert_legacy_log_gates(i));
            }
            warnings.extend(self.convert_legacy_log_shared());
        }
        if undivided {
            for i in from_doc {
                warnings.extend(self.convert_legacy_gain(i));
            }
            warnings.extend(self.convert_legacy_gain_shared());
        }
        self.windows.clear();
        self.selected = None;
        Ok(warnings)
    }
}

// ---- FlowJo workspace import ----------------------------------------------------------------------

/// What an import did, in terms a user can check.
#[derive(Debug, Clone, Default)]
pub struct ImportReport {
    /// Samples whose gating tree was imported.
    pub imported: Vec<String>,
    /// FCS files that were not already loaded and were opened from next to the workspace.
    pub opened: Vec<String>,
    /// Workspace samples that were skipped (FCS file not found, ...), with the reason.
    pub skipped: Vec<String>,
    pub warnings: Vec<String>,
    pub populations: usize,
    /// Populations (user-drawn gates only) compared against the counts FlowJo saved, and their mean relative difference.
    pub compared: usize,
    pub mean_diff_pct: f64,
}

impl ImportReport {
    pub fn summary(&self) -> String {
        let mut s = format!("Imported {} sample(s), {} population(s)", self.imported.len(), self.populations);
        if self.compared > 0 {
            s.push_str(&format!("; counts agree with FlowJo's saved counts to {:.2}% on average ({} populations)", self.mean_diff_pct, self.compared));
        }
        if !self.skipped.is_empty() {
            s.push_str(&format!("; {} skipped ({})", self.skipped.len(), self.skipped.join("; ")));
        }
        if !self.warnings.is_empty() {
            s.push_str(&format!("; {} note(s) in the Analysis Log", self.warnings.len()));
        }
        s.push('.');
        s
    }
}

/// FlowJo's tree rebuilt with each gate's axes tagged with their scales, the map from FlowJo's nodes to the new
/// ones, and a note for each population that could not be carried over. Gates come first; a Boolean waits until the
/// populations it combines are there (FlowJo may list a Boolean before a gate it uses, depth first), so it is never
/// dropped for its place in the tree. A node whose parent was not carried over is not carried over either (never
/// re-hung under the root), and every population left out is named.
fn rebuild_wsp_tree(src: &GateTree, transforms: &HashMap<String, ScaleSpec>) -> Result<(GateTree, HashMap<NodeId, NodeId>, Vec<String>), String> {
    let order = src.self_and_descendants(GateTree::ROOT).map_err(|e| e.to_string())?;
    let mut tree = GateTree::new("All Events");
    let mut map: HashMap<NodeId, NodeId> = HashMap::new();
    map.insert(GateTree::ROOT, GateTree::ROOT);
    let mut notes = Vec::new();
    let mut failed: Vec<NodeId> = Vec::new();
    let mut pending: Vec<NodeId> = order.into_iter().skip(1).collect();
    loop {
        let mut progress = false;
        let mut still = Vec::new();
        for n in pending {
            let parent_src = src.parent(n).map_err(|e| e.to_string())?;
            if parent_src.is_some_and(|p| failed.contains(&p)) {
                failed.push(n); // below a population that was left out: goes with it
                progress = true;
                continue;
            }
            let Some(parent) = parent_src.and_then(|p| map.get(&p).copied()) else {
                still.push(n);
                continue;
            };
            let name = src.name(n).map_err(|e| e.to_string())?.to_string();
            let made = match src.kind(n).map_err(|e| e.to_string())? {
                NodeKind::Gate(g) => {
                    let scale = |chan: &str| transforms.get(chan).cloned().unwrap_or(ScaleSpec::Identity);
                    let (xs, ys) = (scale(&g.x_chan), g.y_chan.as_deref().map_or(ScaleSpec::Identity, scale));
                    tree.add_gate(parent, &name, g.clone().with_scales(xs, ys)).map_err(|e| e.to_string())
                }
                // FlowJo's Boolean nodes: the same expression over the carried-over populations
                NodeKind::Boolean(e) => match remap_expr(e, &map) {
                    Some(e) => tree.add_boolean(parent, &name, e).map_err(|e| e.to_string()),
                    None => {
                        still.push(n); // an operand is not carried over yet
                        continue;
                    }
                },
                NodeKind::Root => Err("a second root".into()),
            };
            progress = true;
            match made {
                Ok(id) => {
                    map.insert(n, id);
                }
                Err(e) => {
                    notes.push(format!("population '{}' not imported, with what is below it: {e}", src.path(n).unwrap_or_default().join(" > ")));
                    failed.push(n);
                }
            }
        }
        pending = still;
        if pending.is_empty() || !progress {
            break;
        }
    }
    // what could never be placed: a Boolean whose populations are not there (and what is below it)
    for &n in &pending {
        if src.parent(n).ok().flatten().is_some_and(|p| pending.contains(&p)) {
            continue;
        }
        notes.push(format!("population '{}' not imported, with what is below it: a population it combines was not imported", src.path(n).unwrap_or_default().join(" > ")));
    }
    Ok((tree, map, notes))
}

impl Session {
    /// Import a FlowJo `.wsp`: for every workspace sample whose FCS file is loaded (or sits in `dir`), apply the
    /// workspace's compensation and replace that sample's gating tree with FlowJo's. Gate coordinates stay in
    /// FlowJo's display space, so each gate records the scale of each axis (see `Gate::x_scale`).
    pub fn import_wsp(&mut self, text: &str, dir: &Path) -> Result<ImportReport, String> {
        let wsamples = sf_gating::wsp::parse_wsp(text).map_err(|e| e.to_string())?;
        let mut rep = ImportReport::default();
        let mut diff_sum = 0.0;
        // the folders searched: the workspace's own, then each folder directly inside it (FlowKit keeps the files in
        // `fcs_files/`, a lab often in a run folder); never a folder the workspace's text names
        let mut folders = vec![dir.to_path_buf()];
        if let Ok(rd) = std::fs::read_dir(dir) {
            let mut subs: Vec<std::path::PathBuf> = rd.filter_map(Result::ok).filter(|e| e.file_type().map_or(false, |t| t.is_dir())).map(|e| e.path()).collect();
            subs.sort();
            folders.extend(subs);
        }
        for ws in wsamples {
            // Only a bare file name, looked for next to the workspace: the workspace's own text (a URI with a
            // decoded `%5C`, a sample name with a drive or `..`) never chooses a folder, let alone a network share.
            let Some(label) = ws.file_name.clone().or_else(|| sf_gating::wsp::bare_file_name(&ws.name)) else {
                rep.skipped.push(format!("{}: the workspace names no usable file", ws.name));
                continue;
            };
            // a "+" in FlowJo's URI may have become a space in the file's name on disk (as FlowKit reads it)
            let spaced = label.replace('+', " ");
            let idx = match self.samples.iter().position(|s| s.name.eq_ignore_ascii_case(&label) || s.name.eq_ignore_ascii_case(&ws.name) || s.name.eq_ignore_ascii_case(&spaced)) {
                Some(i) => i,
                None => {
                    // next to the workspace first; else the one folder directly inside it that holds the file
                    let found: Vec<std::path::PathBuf> = folders.iter().filter_map(|f| [f.join(&label), f.join(&spaced)].into_iter().find(|c| c.is_file())).collect();
                    // which rule found it is said in the report (VAL-M1): beside the workspace, a folder inside its
                    // folder, or the full path FlowJo recorded (a plain local path only; the agent-folder rules apply)
                    let from_uri = ws.uri_path.as_ref().map(std::path::PathBuf::from).filter(|u| is_plain_local_path(u) && u.file_name().is_some_and(|f| f.to_string_lossy().eq_ignore_ascii_case(&label) || f.to_string_lossy().eq_ignore_ascii_case(&spaced)) && (self.guard_load(u).is_err() || u.is_file()));
                    let (p, rule) = match (found.first(), found.len()) {
                        (Some(first), _) if first.parent() == Some(dir) => (first.clone(), "beside the workspace".to_string()),
                        (Some(only), 1) => (only.clone(), format!("in {}", only.parent().map(|f| f.display().to_string()).unwrap_or_default())),
                        (Some(_), n) => {
                            rep.skipped.push(format!("{label}: {n} folders inside the workspace's folder hold a file of this name; move the right one next to the workspace"));
                            continue;
                        }
                        (None, _) => match &from_uri {
                            Some(u) => (u.clone(), "at the path the workspace recorded".to_string()),
                            None => (dir.join(&label), String::new()),
                        },
                    };
                    if let Err(e) = self.guard_load(&p) {
                        rep.skipped.push(format!("{label}: not opened: {e}"));
                        continue;
                    }
                    if p.is_file() {
                        match self.load_fcs_named(&p, "") {
                            Ok(i) => {
                                rep.opened.push(if rule.is_empty() { label.clone() } else { format!("{label} ({rule})") });
                                i
                            }
                            Err(e) => {
                                rep.skipped.push(format!("{label}: {e}"));
                                continue;
                            }
                        }
                    } else {
                        rep.skipped.push(format!("{label}: FCS file not found next to the workspace, in a folder directly inside its folder, or at the path the workspace recorded{}", ws.uri_path.as_ref().map(|u| format!(" ({u})")).unwrap_or_default()));
                        continue;
                    }
                }
            };
            for w in &ws.warnings {
                rep.warnings.push(format!("{label}: {w}"));
            }
            // rebuild FlowJo's tree with each gate's axes tagged with their scales (first: a tree that cannot be rebuilt
            // leaves the sample as it was, and the other samples are still imported)
            let (tree, map, notes) = match rebuild_wsp_tree(&ws.tree, &ws.transforms) {
                Ok(t) => t,
                Err(e) => {
                    rep.skipped.push(format!("{label}: {e}"));
                    continue;
                }
            };
            // one undo step per sample: the tree and the compensation it is gated on
            self.snapshot_with_comp(idx);
            if let Some(c) = &ws.comp {
                let info = CompInfo { detectors: c.detectors.clone(), spill: c.spill.clone(), source: "FlowJo workspace".into() };
                if let Err(e) = self.set_compensation(idx, &info, Mode::Standard) {
                    rep.warnings.push(format!("{label}: compensation not applied: {e}"));
                }
            }
            for n in notes {
                rep.warnings.push(format!("{label}: {n}"));
            }
            rep.populations += map.len() - 1;
            self.states[idx].tree = tree;
            self.states[idx].meta.clear();
            self.touch(idx);
            rep.imported.push(label.clone());
            // check against the counts FlowJo itself saved (user-drawn gates only; FlowJo's automatic gates differ)
            let checked: Vec<(NodeId, f64)> = ws.flowjo_counts.iter().filter(|(old, want)| **old != GateTree::ROOT && !ws.auto_gates.contains(old) && **want >= 50).filter_map(|(old, want)| Some((*map.get(old)?, *want as f64))).collect();
            let off = |counts: &[usize]| checked.iter().map(|(n, want)| (counts[*n] as f64 - want).abs() / want).sum::<f64>();
            let mut diff = off(&self.evaluation(idx)?.counts);
            // gates drawn where the gain of the file was not divided out: FlowJo's own counts tell
            if !checked.is_empty() && diff > 0.0 && legacy_gain::has_gain(&self.samples[idx]) {
                let (tree, comp, mode) = (self.states[idx].tree.clone(), self.samples[idx].comp.clone(), self.samples[idx].comp_mode);
                self.convert_legacy_gain(idx);
                let other = off(&self.evaluation(idx)?.counts);
                if other < diff {
                    diff = other;
                    rep.warnings.push(format!("{label}: its gates were drawn on values not divided by the gain in the file ($PnG), as the counts FlowJo saved show; they were converted"));
                } else {
                    if let Some(c) = &comp {
                        self.set_compensation(idx, c, mode)?;
                    }
                    self.states[idx].tree = tree;
                    self.touch(idx);
                }
            }
            diff_sum += diff;
            rep.compared += checked.len();
        }
        if rep.compared > 0 {
            rep.mean_diff_pct = 100.0 * diff_sum / rep.compared as f64;
        }
        for w in &rep.warnings {
            self.log.push(w.clone());
        }
        self.windows.clear();
        self.selected = None;
        if rep.imported.is_empty() {
            return Err(format!("no sample of the workspace could be matched to an FCS file ({})", rep.skipped.join("; ")));
        }
        Ok(rep)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sf_core::rng::Rng;

    fn sample(name: &str, n: usize, seed: u64) -> LoadedSample {
        let mut rng = Rng::new(seed);
        let events = (0..n).flat_map(|_| [(rng.next_f64() * 200_000.0) as f32, (rng.next_f64() * 100_000.0) as f32, (rng.next_f64() * 20_000.0 - 500.0) as f32, (rng.next_f64() * 20_000.0 - 500.0) as f32]).collect();
        LoadedSample::synthetic(name, &["FSC-A", "SSC-A", "CD3", "CD4"], vec![262_144.0; 4], events)
    }

    fn rect(s: &mut Session, win: u64, x0: f64, x1: f64, y0: f64, y1: f64, name: &str) -> NodeId {
        s.commit_shape(win, &Shape::Rect { x0, x1, y0, y1 }, name).unwrap()
    }

    #[test]
    fn metal_channels_open_on_the_mass_cytometry_axis() {
        for c in ["(Pd102)Di", "Ir191Di", "Yb176Dd", "BCKG190Di", "Comp-(Nd142)Di", "106Pd_S100B_(Pd106Di)", "113Cd_EGFR_D38B1_(Cd113Di)"] {
            assert_eq!(default_scale(c, 5000.0), ScaleSpec::Arcsinh { cofactor: 5.0 }, "{c}");
        }
        for c in ["FITC-A", "Di", "CD45Dye", "V450Di5", "PE-Cy7-A", "CD3 (FITC)", "(BUV395)"] {
            assert!(matches!(default_scale(c, 5000.0), ScaleSpec::Logicle { .. }), "{c}");
        }
        assert_eq!(default_scale("Event_length", 150.0), ScaleSpec::Identity);
    }

    #[test]
    fn default_scales_follow_the_channel_kind() {
        // Beckman Coulter's names for scatter; its log side scatter stays on a log-like axis
        for c in ["FS", "SS", "FS-A", "FS INT LIN", "SS INT LIN", "FS PEAK LIN", "FS TOF LIN", "FS Lin"] {
            assert!(default_scale(c, 1_048_576.0).is_identity(), "{c}");
        }
        assert!(!default_scale("SS Log", 1024.0).is_identity() && !default_scale("FL1 INT LOG", 1024.0).is_identity());
        assert!(default_scale("FSC-A", 262144.0).is_identity() && default_scale("SSC-H", 1.0).is_identity() && default_scale("Time", 1.0).is_identity());
        assert!(matches!(default_scale("FITC-A", 262144.0), ScaleSpec::Logicle { .. }));
        assert!(default_scale("Image Number", 5e4).is_identity() && default_scale("Class", 7.0).is_identity() && default_scale("Object Number", 420.0).is_identity());
    }

    #[test]
    fn golden_invariant_any_depth_opens_in_a_graph_window() {
        let mut s = Session::new();
        let i = s.add_sample(sample("a.fcs", 3000, 1));
        let w0 = s.open_population(i, GateTree::ROOT).unwrap();
        // five levels like Lymphocytes -> CD3+ -> CD4+ -> CD25+ -> FoxP3+, each keeping most events
        let mut win = w0;
        let mut nodes = vec![];
        for lvl in 0..5 {
            let node = rect(&mut s, win, -1e9, 1e9, -1e9, 1e9, &format!("L{lvl}"));
            nodes.push(node);
            win = s.open_population(i, node).unwrap();
        }
        assert_eq!(s.windows.len(), 6);
        assert!(s.tree(i).depth(*nodes.last().unwrap()).unwrap() == 5);
        // and 300 levels (no depth guard anywhere)
        let mut cur = *nodes.last().unwrap();
        for lvl in 0..300 {
            let w = s.open_population(i, cur).unwrap();
            cur = rect(&mut s, w, -1e9, 1e9, -1e9, 1e9, &format!("deep{lvl}"));
            s.close_window(w);
        }
        let w = s.open_population(i, cur).unwrap();
        assert!(s.window_points(w).unwrap().len() > 2000, "the deepest population still has its events");
        assert_eq!(s.open_population(i, cur).unwrap(), w, "opening again focuses the same window");
    }

    #[test]
    fn drawing_a_gate_updates_counts_and_the_child_is_gated_inside_its_parent() {
        let mut s = Session::new();
        let i = s.add_sample(sample("a.fcs", 4000, 2));
        let w = s.open_population(i, GateTree::ROOT).unwrap();
        assert_eq!((s.window(w).unwrap().x_chan.as_str(), s.window(w).unwrap().y_chan.as_str()), ("FSC-A", "SSC-A"));
        let half = rect(&mut s, w, 0.0, 100_000.0, -1e9, 1e9, "Half");
        let n_half = s.count(i, half);
        let expect = s.samples()[i].events.chunks(4).filter(|r| r[0] >= 0.0 && r[0] < 100_000.0).count();
        assert_eq!(n_half, expect);
        let w2 = s.open_population(i, half).unwrap();
        let sub = rect(&mut s, w2, -1e9, 1e9, 0.0, 50_000.0, "Sub");
        assert!(s.count(i, sub) < n_half && s.count(i, sub) > 0);
        assert_eq!(s.window_points(w2).unwrap().len(), n_half, "a window shows only its own population");
        assert!(s.commit_shape(w, &Shape::Rect { x0: 0.0, x1: 1.0, y0: 0.0, y1: 1.0 }, "Half").is_err(), "duplicate sibling name refused");
        assert_eq!(s.next_name(i, GateTree::ROOT), "Population 1");
    }

    #[test]
    fn a_gate_on_a_scaled_axis_selects_by_display_space() {
        let mut s = Session::new();
        let i = s.add_sample(sample("a.fcs", 4000, 3));
        let w = s.open_population(i, GateTree::ROOT).unwrap();
        {
            let win = s.window_mut(w).unwrap();
            win.x_chan = "CD3".into();
            win.y_chan = "CD4".into();
            win.x_scale = ScaleSpec::Logicle { t: 262_144.0, w: 0.5, m: 4.5, a: 0.0 };
            win.y_scale = ScaleSpec::Identity;
        }
        let t = s.window(w).unwrap().x_scale.build().unwrap();
        let g = rect(&mut s, w, t.forward(1000.0), t.forward(10_000.0), -1e9, 1e9, "Mid");
        let want = s.samples()[i].events.chunks(4).filter(|r| (1000.0..10_000.0).contains(&(r[2] as f64))).count();
        assert!((s.count(i, g) as i64 - want as i64).abs() <= 2, "{} vs {want}", s.count(i, g));
    }

    #[test]
    fn apply_to_all_replaces_instead_of_stacking_and_reports_missing_parents() {
        let mut s = Session::new();
        let a = s.add_sample(sample("a.fcs", 500, 4));
        let b = s.add_sample(sample("b.fcs", 500, 5));
        let c = s.add_sample(sample("c.fcs", 500, 6));
        let wa = s.open_population(a, GateTree::ROOT).unwrap();
        let p = rect(&mut s, wa, 0.0, 1e5, 0.0, 1e5, "P");
        let wp = s.open_population(a, p).unwrap();
        let child = rect(&mut s, wp, 0.0, 5e4, 0.0, 5e4, "Child");
        // b has P, c does not
        assert_eq!(s.apply_to_all(a, p).unwrap(), 2);
        assert_eq!(s.apply_to_all(a, p).unwrap(), 2, "idempotent");
        for o in [b, c] {
            assert_eq!(s.tree(o).children(GateTree::ROOT).unwrap().len(), 1, "no duplicate stacked");
        }
        let log_before = s.log.len();
        // remove P from c, then the child cannot be applied there
        let cp = s.tree(c).find(&["P"]).unwrap();
        s.release_gate(c, cp).unwrap(); // a group-owned gate is released before this sample can drop it
        s.delete(c, cp).unwrap();
        assert_eq!(s.apply_to_all(a, child).unwrap(), 1);
        assert!(s.log[log_before..].iter().any(|m| m.contains("c.fcs") && m.contains("skipped")), "{:?}", s.log);
        assert!(s.apply_to_all(a, GateTree::ROOT).is_err());
    }

    #[test]
    fn deleting_closes_windows_beneath_and_rename_checks_siblings() {
        let mut s = Session::new();
        let i = s.add_sample(sample("a.fcs", 500, 7));
        let w = s.open_population(i, GateTree::ROOT).unwrap();
        let a = rect(&mut s, w, 0.0, 1e5, 0.0, 1e5, "A");
        let b = rect(&mut s, w, 0.0, 1e5, 0.0, 1e5, "B");
        let wa = s.open_population(i, a).unwrap();
        let kid = rect(&mut s, wa, 0.0, 5e4, 0.0, 5e4, "Kid");
        s.open_population(i, kid).unwrap();
        assert_eq!(s.windows.len(), 3);
        assert_eq!(s.delete(i, a).unwrap(), 2);
        assert_eq!(s.windows.len(), 1, "windows on A and Kid are closed, the root window stays");
        assert!(s.open_population(i, kid).is_err(), "a deleted population cannot be opened");
        assert!(s.rename(i, b, "").is_err() && s.rename(i, GateTree::ROOT, "x").is_err());
        s.rename(i, b, "Renamed").unwrap();
        assert_eq!(s.tree(i).name(b).unwrap(), "Renamed");
    }

    #[test]
    fn a_gate_on_a_missing_channel_warns_without_breaking_siblings() {
        let mut s = Session::new();
        let i = s.add_sample(sample("a.fcs", 500, 8));
        let w = s.open_population(i, GateTree::ROOT).unwrap();
        s.window_mut(w).unwrap().x_chan = "PE-A".into(); // not in this sample
        let bad = rect(&mut s, w, 0.0, 1.0, 0.0, 1.0, "Bad");
        s.window_mut(w).unwrap().x_chan = "FSC-A".into();
        let good = rect(&mut s, w, 0.0, 1e5, 0.0, 1e5, "Good");
        assert_eq!(s.count(i, bad), 0);
        assert!(s.count(i, good) > 0);
        assert!(s.log.iter().any(|m| m.contains("Bad") && m.contains("PE-A")), "{:?}", s.log);
    }

    #[test]
    fn workspace_round_trip_restores_gates_scales_and_remembered_views() {
        let mut s = Session::new();
        let i = s.add_sample(sample("a.fcs", 800, 9));
        let w = s.open_population(i, GateTree::ROOT).unwrap();
        {
            let win = s.window_mut(w).unwrap();
            win.x_chan = "CD3".into();
            win.x_scale = ScaleSpec::Arcsinh { cofactor: 150.0 };
        }
        let g = rect(&mut s, w, 2.0, 4.0, 0.0, 1e5, "T");
        let w2 = s.open_population(i, g).unwrap();
        s.window_mut(w2).unwrap().y_chan = "CD4".into();
        s.remember_view(w2);
        let before = s.count(i, g);
        let text = s.to_workspace_json().write();

        let mut s2 = Session::new();
        let j = s2.add_sample(sample("a.fcs", 800, 9));
        let warns = s2.apply_workspace_json(&Json::parse(&text).unwrap()).unwrap();
        assert!(warns.is_empty(), "{warns:?}");
        let g2 = s2.tree(j).find(&["T"]).unwrap();
        assert_eq!(s2.count(j, g2), before);
        let w3 = s2.open_population(j, g2).unwrap();
        assert_eq!(s2.window(w3).unwrap().y_chan, "CD4", "the remembered axes come back");
        // gates for a sample that is not loaded are reported, not silently dropped
        let mut s3 = Session::new();
        s3.add_sample(sample("other.fcs", 10, 1));
        let w4 = s3.apply_workspace_json(&Json::parse(&text).unwrap()).unwrap();
        assert!(w4.iter().any(|m| m.contains("a.fcs") && m.contains("not loaded")), "{w4:?}");
        assert!(s3.apply_workspace_json(&Json::parse("{}").unwrap()).is_err());
    }

    #[test]
    fn a_width_from_the_data_is_measured_where_the_negatives_are() {
        // sorted B cells (every CD19 value high) are opened first, the tube with CD19 negatives second
        let rules = sf_core::scalerules::rules_from_json(&Json::parse(r#"[{"condition":"contains","value":"BUV661","transform":{"kind":"logicle","w":"auto","m":"auto"}}]"#).unwrap()).unwrap();
        let tube = |name: &str, f: &dyn Fn(usize) -> f32| crate::sample::LoadedSample::synthetic(name, &["BUV661-A"], vec![316_227.0], (0..2000).map(f).collect());
        let width = |s: &Session| match s.scale_defaults["BUV661-A"] {
            ScaleSpec::Logicle { w, .. } => w,
            _ => panic!("not logicle"),
        };
        for together in [true, false] {
            let mut s = Session::new();
            let b = s.add_sample(tube("B.fcs", &|i| 20_000.0 + i as f32));
            if !together {
                assert_eq!(s.apply_scale_rules(&rules, b, &[b]).len(), 1);
                assert_eq!(width(&s), 0.5, "nothing to measure it from yet");
            }
            let t = s.add_sample(tube("T.fcs", &|i| i as f32 - 1000.0));
            let said = if together { s.apply_scale_rules(&rules, b, &[b, t]) } else { s.apply_scale_rules(&rules, t, &[t]) };
            assert!(said.len() == 1 && said[0].contains("5th percentile"), "{said:?}");
            let w = width(&s);
            assert!(w > 0.9, "{w}");
            // once measured, a later file leaves it alone
            assert!(s.apply_scale_rules(&rules, b, &[b]).is_empty());
            assert_eq!(width(&s), w);
        }
    }

    #[test]
    fn auto_range_leaves_out_an_event_far_beyond_the_rest() {
        let mut ev: Vec<f32> = (0..5000).flat_map(|i| [1000.0 + (i % 100) as f32 * 10.0, 2000.0 + (i % 37) as f32 * 10.0]).collect();
        ev[0] = -5_500_000.0;
        let mut s = Session::new();
        let i = s.add_sample(crate::sample::LoadedSample::synthetic("x.fcs", &["FSC-A", "SSC-A"], vec![262_144.0; 2], ev));
        let w = s.open_population(i, GateTree::ROOT).unwrap();
        let r = s.auto_range(w).unwrap();
        assert!(r.x0 > -10_000.0 && r.x1 >= 1990.0, "{:?}", (r.x0, r.x1));
        // turned off (scale_rules robust_range on=false), the range covers every event, and that is saved
        s.robust_range = false;
        let all = s.auto_range(w).unwrap();
        assert!(all.x0 <= -5_500_000.0, "{:?}", (all.x0, all.x1));
        let doc = s.to_workspace_json();
        let mut back = Session::new();
        back.add_sample(crate::sample::LoadedSample::synthetic("x.fcs", &["FSC-A", "SSC-A"], vec![262_144.0; 2], vec![0.0; 2]));
        back.apply_workspace_json(&Json::parse(&doc.write()).unwrap()).unwrap();
        assert!(!back.robust_range);
        // a workspace saved before the setting worked ("robust_range": false, never read) opens on the robust range
        let mut old = Session::new();
        old.add_sample(crate::sample::LoadedSample::synthetic("x.fcs", &["FSC-A", "SSC-A"], vec![262_144.0; 2], vec![0.0; 2]));
        let legacy = Json::parse(&doc.write().replace("\"auto_range\":\"all\"", "\"robust_range\":false")).unwrap();
        old.apply_workspace_json(&legacy).unwrap();
        assert!(old.robust_range);
    }

    #[test]
    fn auto_range_covers_the_population() {
        let mut s = Session::new();
        let i = s.add_sample(sample("a.fcs", 1000, 10));
        let w = s.open_population(i, GateTree::ROOT).unwrap();
        let r = s.auto_range(w).unwrap();
        assert!(r.is_valid());
        let pts = s.window_points(w).unwrap();
        assert!(pts.iter().all(|p| p.0 >= r.x0 && p.0 <= r.x1 && p.1 >= r.y0 && p.1 <= r.y1));
    }
}

#[cfg(test)]
mod wsp_rebuild_tests {
    use super::*;
    use sf_gating::Gate;

    #[test]
    fn a_flowjo_boolean_listed_before_the_gate_it_uses_is_imported_with_its_children() {
        let mut t = GateTree::new("All Events");
        let a = t.add_gate(GateTree::ROOT, "A", Gate::interval("FSC-A", 0.0, 10.0).unwrap()).unwrap();
        let b = t.add_gate(GateTree::ROOT, "B", Gate::interval("SSC-A", 0.0, 10.0).unwrap()).unwrap();
        // under A (first, depth first), combining B (later)
        let both = t.add_and(a, "A and B", &[a, b]).unwrap();
        t.add_gate(both, "Small", Gate::interval("FSC-A", 0.0, 1.0).unwrap()).unwrap();
        // a Boolean at the root over a population further down
        let c = t.add_gate(b, "C", Gate::interval("FSC-A", 0.0, 2.0).unwrap()).unwrap();
        t.add_not(GateTree::ROOT, "not C", c).unwrap();
        let (tree, map, notes) = rebuild_wsp_tree(&t, &HashMap::new()).unwrap();
        assert!(tree.find(&["A", "A and B", "Small"]).is_some(), "{notes:?}");
        assert!(matches!(tree.kind(tree.find(&["A", "A and B"]).unwrap()), Ok(NodeKind::Boolean(_))));
        assert_eq!(map.len(), t.len(), "every population carried over: {notes:?}");
        assert!(notes.is_empty(), "{notes:?}");
        // the same Boolean with its operand missing from the import: named in the notes
        let mut u = GateTree::new("All Events");
        let a = u.add_gate(GateTree::ROOT, "A", Gate::interval("FSC-A", 0.0, 10.0).unwrap()).unwrap();
        let bad = u.add_gate(GateTree::ROOT, "Bad", Gate::interval("FSC-A", 0.0, 10.0).unwrap()).unwrap();
        u.add_and(a, "A and Bad", &[a, bad]).unwrap();
        u.add_gate(bad, "Under bad", Gate::interval("FSC-A", 0.0, 1.0).unwrap()).unwrap();
        u.remove(bad).unwrap();
        let (tree, _, notes) = rebuild_wsp_tree(&u, &HashMap::new()).unwrap();
        assert!(tree.find(&["A"]).is_some() && tree.find(&["A", "A and Bad"]).is_none());
        assert!(notes.iter().any(|n| n.contains("A > A and Bad") && n.contains("not imported")), "{notes:?}");
    }
}

#[cfg(test)]
mod split_gate_undo_tests {
    use super::*;

    fn s3() -> Session {
        let mut s = Session::new();
        for k in 0..3 {
            let ev: Vec<f32> = (0..300).flat_map(|i| [i as f32 * 10.0, (i % 7) as f32 * 100.0]).collect();
            s.add_sample(LoadedSample::synthetic(&format!("s{k}.fcs"), &["CD3-A", "CD4-A"], vec![262_144.0; 2], ev));
        }
        s.draw_target = DrawTarget::app_default();
        s
    }

    #[test]
    fn a_bisector_or_quadrant_gate_on_a_group_is_one_undo_step_in_every_sample() {
        let mut s = s3();
        s.add_bisector(0, GateTree::ROOT, "CD3-A", &ScaleSpec::Identity, 1500.0).unwrap();
        s.add_quadrants(0, GateTree::ROOT, ("CD3-A", &ScaleSpec::Identity), ("CD4-A", &ScaleSpec::Identity), 1500.0, 300.0).unwrap();
        for k in 0..3 {
            assert_eq!(s.tree(k).children(GateTree::ROOT).unwrap().len(), 6, "sample {k}");
            assert_eq!(s.states[k].undo.len(), 2, "sample {k}: one step for the bisector, one for the quadrants");
            assert!(s.undo(k));
            assert_eq!(s.tree(k).children(GateTree::ROOT).unwrap().len(), 2, "sample {k}: the quadrants go in one undo");
        }
    }

    #[test]
    fn a_refused_bisector_leaves_no_empty_undo_step() {
        let mut s = s3();
        assert!(s.add_bisector(0, GateTree::ROOT, "CD3-A", &ScaleSpec::Identity, f64::NAN).is_err());
        assert!(s.add_quadrants(0, GateTree::ROOT, ("CD3-A", &ScaleSpec::Identity), ("CD4-A", &ScaleSpec::Identity), f64::INFINITY, 1.0).is_err());
        assert!(!s.can_undo(0) && s.tree(0).children(GateTree::ROOT).unwrap().is_empty());
    }
}

#[cfg(test)]
mod history_and_comp_tests {
    use super::*;
    use crate::drawing::Shape;
    use sf_core::rng::Rng;

    fn session_with(n: usize) -> (Session, usize, u64) {
        let mut rng = Rng::new(5);
        let events = (0..n).flat_map(|_| [(rng.next_f64() * 200_000.0) as f32, (rng.next_f64() * 100_000.0) as f32, (rng.next_f64() * 20_000.0) as f32, (rng.next_f64() * 20_000.0) as f32]).collect();
        let mut s = Session::new();
        let i = s.add_sample(LoadedSample::synthetic("a.fcs", &["FSC-A", "SSC-A", "FITC-A", "PE-A"], vec![262_144.0; 4], events));
        let w = s.open_population(i, GateTree::ROOT).unwrap();
        (s, i, w)
    }

    fn rect(s: &mut Session, w: u64, name: &str) -> NodeId {
        s.commit_shape(w, &Shape::Rect { x0: 0.0, x1: 1e5, y0: 0.0, y1: 1e5 }, name).unwrap()
    }

    #[test]
    fn undo_and_redo_walk_back_and_forth_through_every_kind_of_edit() {
        let (mut s, i, w) = session_with(500);
        assert!(!s.can_undo(i) && !s.undo(i) && !s.redo(i));
        let a = rect(&mut s, w, "A");
        let b = rect(&mut s, w, "B");
        s.rename(i, a, "A2").unwrap();
        s.delete(i, b).unwrap();
        let names = |s: &Session| s.tree(i).children(GateTree::ROOT).unwrap().iter().map(|&c| s.tree(i).name(c).unwrap().to_string()).collect::<Vec<_>>();
        assert_eq!(names(&s), vec!["A2"]);
        assert!(s.undo(i)); // un-delete
        assert_eq!(names(&s), vec!["A2", "B"]);
        assert!(s.undo(i)); // un-rename
        assert_eq!(names(&s), vec!["A", "B"]);
        assert!(s.redo(i));
        assert_eq!(names(&s), vec!["A2", "B"]);
        // a new edit after undo drops the redo branch
        s.undo(i);
        rect(&mut s, w, "C");
        assert!(!s.can_redo(i));
        assert_eq!(names(&s), vec!["A", "B", "C"]);
        // undo everything
        while s.undo(i) {}
        assert!(names(&s).is_empty() && !s.can_undo(i));
    }

    #[test]
    fn failed_operations_leave_no_phantom_undo_step() {
        let (mut s, i, w) = session_with(200);
        rect(&mut s, w, "A");
        assert!(s.can_undo(i));
        assert!(s.commit_shape(w, &Shape::Rect { x0: 0.0, x1: 1.0, y0: 0.0, y1: 1.0 }, "A").is_err(), "duplicate refused");
        assert!(s.delete(i, GateTree::ROOT).is_err(), "root cannot be deleted");
        s.undo(i); // undoes the ONE real edit, not a phantom
        assert!(s.tree(i).children(GateTree::ROOT).unwrap().is_empty());
        assert!(!s.can_undo(i), "only one step existed");
    }

    #[test]
    fn undo_closes_windows_on_populations_that_no_longer_exist() {
        let (mut s, i, w) = session_with(300);
        let a = rect(&mut s, w, "A");
        let wa = s.open_population(i, a).unwrap();
        assert!(s.window(wa).is_some());
        s.undo(i); // the gate is gone
        assert!(s.window(wa).is_none() && s.window(w).is_some());
        assert!(s.selected.is_none());
        s.redo(i);
        assert!(s.open_population(i, a).is_ok(), "ids are restored with the tree");
    }

    #[test]
    fn quadrants_make_four_partitioning_populations_atomically() {
        let (mut s, i, w) = session_with(2000);
        {
            let win = s.window_mut(w).unwrap();
            win.x_chan = "FITC-A".into();
            win.y_chan = "PE-A".into();
            win.x_scale = ScaleSpec::Identity;
            win.y_scale = ScaleSpec::Identity;
        }
        let ids = s.commit_quadrants(w, 10_000.0, 10_000.0).unwrap();
        assert_eq!(ids.len(), 4);
        let names: Vec<String> = ids.iter().map(|&n| s.tree(i).name(n).unwrap().to_string()).collect();
        assert_eq!(names, vec!["FITC+ PE+", "FITC- PE+", "FITC- PE-", "FITC+ PE-"]);
        let total: usize = ids.iter().map(|&n| s.count(i, n)).sum();
        assert_eq!(total, 2000, "the quadrants partition the population exactly");
        assert!(ids.iter().all(|&n| s.count(i, n) > 300));
        // asking again would collide: nothing is added, and one undo removes the original four
        assert!(s.commit_quadrants(w, 5_000.0, 5_000.0).is_err());
        assert_eq!(s.tree(i).children(GateTree::ROOT).unwrap().len(), 4);
        s.undo(i);
        assert!(s.tree(i).children(GateTree::ROOT).unwrap().is_empty());
    }

    #[test]
    fn compensation_adds_channels_gates_follow_and_it_survives_save_load() {
        let (mut s, i, w) = session_with(1500);
        let info = CompInfo { detectors: vec!["FITC-A".into(), "PE-A".into()], spill: vec![1.0, 0.25, 0.0, 1.0], source: "test".into() };
        s.set_compensation(i, &info, Mode::Standard).unwrap();
        assert!(s.sample(i).channel_index("Comp-PE-A").is_some());
        // a gate drawn on the compensated channel works and is persisted by name
        {
            let win = s.window_mut(w).unwrap();
            win.x_chan = "Comp-FITC-A".into();
            win.y_chan = "Comp-PE-A".into();
            win.x_scale = ScaleSpec::Identity;
            win.y_scale = ScaleSpec::Identity;
        }
        let g = s.commit_shape(w, &Shape::Rect { x0: 0.0, x1: 10_000.0, y0: -1e9, y1: 5_000.0 }, "Dim").unwrap();
        let before = s.count(i, g);
        assert!(before > 0 && before < 1500);
        let text = s.to_workspace_json().write();
        // reload into a fresh session that has NO compensation yet
        let (mut s2, j, _) = session_with(1500);
        let warns = s2.apply_workspace_json(&Json::parse(&text).unwrap()).unwrap();
        assert!(warns.is_empty(), "{warns:?}");
        assert_eq!(s2.sample(j).comp.as_ref().map(|c| c.spill.clone()), Some(info.spill.clone()));
        let g2 = s2.tree(j).find(&["Dim"]).unwrap();
        assert_eq!(s2.count(j, g2), before, "same gate, same compensated numbers");
        // clearing compensation makes the Comp- gate report a missing channel instead of silently using raw data
        s2.clear_compensation(j);
        assert_eq!(s2.count(j, g2), 0);
        assert!(s2.log.iter().any(|m| m.contains("Dim") && m.contains("Comp-")), "{:?}", s2.log);
        // applying to all reports samples that lack the detectors
        let failed = s2.set_compensation_all(&CompInfo { detectors: vec!["BV421-A".into()], spill: vec![1.0], source: "x".into() }, Mode::Standard);
        assert_eq!(failed.len(), 1);
    }
}

#[cfg(test)]
mod navigation_and_plot_tests {
    use super::*;
    use crate::density::{bin, histogram, render_dots, PlotKind, Range};
    use crate::drawing::{Drawing, Shape, Tool};
    use crate::sample::LoadedSample;
    use sf_core::rng::Rng;

    fn two_samples() -> (Session, usize, usize) {
        let mk = |seed: u64| {
            let mut rng = Rng::new(seed);
            let ev: Vec<f32> = (0..600).flat_map(|_| [(rng.next_f64() * 200_000.0) as f32, (rng.next_f64() * 100_000.0) as f32]).collect();
            LoadedSample::synthetic(&format!("s{seed}.fcs"), &["FSC-A", "SSC-A"], vec![262_144.0; 2], ev)
        };
        let mut s = Session::new();
        let a = s.add_sample(mk(1));
        let b = s.add_sample(mk(2));
        (s, a, b)
    }

    #[test]
    fn breadcrumb_lists_the_path_root_first_at_any_depth() {
        let (mut s, a, _) = two_samples();
        let mut w = s.open_population(a, GateTree::ROOT).unwrap();
        let mut node = GateTree::ROOT;
        for i in 0..50 {
            node = s.commit_shape(w, &Shape::Rect { x0: -1e9, x1: 1e9, y0: -1e9, y1: 1e9 }, &format!("L{i}")).unwrap();
            s.close_window(w);
            w = s.open_population(a, node).unwrap();
        }
        let bc = s.breadcrumb(a, node);
        assert_eq!(bc.len(), 51);
        assert_eq!((bc[0].0.as_str(), bc[1].0.as_str(), bc[50].0.as_str()), ("All Events", "L0", "L49"));
        assert_eq!(bc.last().unwrap().1, node);
    }

    #[test]
    fn a_window_can_hop_to_the_same_population_in_another_sample() {
        let (mut s, a, b) = two_samples();
        let wa = s.open_population(a, GateTree::ROOT).unwrap();
        let g = s.commit_shape(wa, &Shape::Rect { x0: 0.0, x1: 1e5, y0: 0.0, y1: 1e5 }, "P").unwrap();
        let w = s.open_population(a, g).unwrap();
        let err = s.retarget_window(w, b).unwrap_err();
        assert!(err.contains("s2.fcs") && err.contains("'P'"), "{err}");
        assert_eq!(s.window(w).unwrap().sample, a, "a failed hop changes nothing");
        s.apply_to_all(a, g).unwrap();
        s.retarget_window(w, b).unwrap();
        assert_eq!((s.window(w).unwrap().sample, s.selected.map(|x| x.0)), (b, Some(b)));
        assert_eq!(s.tree(b).name(s.window(w).unwrap().node).unwrap(), "P");
        // hopping onto a population another tab already shows is refused rather than duplicating a tab
        let other = s.open_population(a, g).unwrap();
        assert!(s.retarget_window(other, b).unwrap_err().contains("already open"));
        assert!(s.retarget_window(w, 9).is_err());
    }

    #[test]
    fn the_quadrant_tool_returns_a_centre_and_cannot_be_turned_into_a_single_gate() {
        let mut d = Drawing::default();
        d.press(Tool::Quadrant, (1.0, 2.0));
        assert_eq!(d.release(Tool::Quadrant, (3.0, 4.0)), Some(Shape::Quadrant { cx: 3.0, cy: 4.0 }));
        let e = crate::drawing::to_gate(&Shape::Quadrant { cx: 0.0, cy: 0.0 }, "X", "Y", &ScaleSpec::Identity, &ScaleSpec::Identity);
        assert!(e.is_err());
        assert_eq!(Tool::ALL.len(), 9, "the six drawing tools, the bisector, the wand and the lasso");
    }

    #[test]
    fn histogram_and_dot_rendering() {
        let h = histogram([0.0, 0.5, 1.0, 1.0, 2.0, f64::NAN, -1.0, 9.0].into_iter(), 0.0, 2.0, 4);
        assert_eq!(h, vec![1, 1, 2, 1], "0.0 -> bin0, 0.5 -> bin1, 1.0 x2 -> bin2, 2.0 (upper edge) -> last bin");
        let g = bin([(0.5, 0.5), (0.6, 0.5)].into_iter(), Range { x0: 0.0, x1: 1.0, y0: 0.0, y1: 1.0 }, 10, 10);
        let px = render_dots(&g, [10, 20, 30]);
        assert_eq!(px.iter().filter(|p| p[3] == 255).count(), 2);
        assert!(px.iter().filter(|p| p[3] == 255).all(|p| p[..3] == [10, 20, 30]));
        assert_eq!(PlotKind::default(), PlotKind::Pseudocolor);
    }

    #[test]
    fn population_points_work_for_any_sample_without_a_window() {
        let (mut s, a, b) = two_samples();
        let id = ScaleSpec::Identity;
        let pa = s.population_points(a, GateTree::ROOT, "FSC-A", "SSC-A", &id, &id).unwrap();
        let pb = s.population_points(b, GateTree::ROOT, "FSC-A", "SSC-A", &id, &id).unwrap();
        assert_eq!((pa.len(), pb.len()), (600, 600));
        assert!(pa != pb);
        assert!(s.population_points(a, GateTree::ROOT, "CD3", "SSC-A", &id, &id).is_err());
    }
}

#[cfg(test)]
mod gate_op_tests {
    use super::*;
    use sf_gating::{Gate, GateKind};

    fn session_with_sample() -> (Session, usize) {
        let mut s = Session::new();
        let channels: Vec<String> = ["FSC-A", "SSC-A"].iter().map(|c| c.to_string()).collect();
        let n = 2000;
        let data: Vec<f32> = (0..n).flat_map(|i| [((i * 37) % 1000) as f32, ((i * 11) % 500) as f32]).collect();
        let _ = &channels;
        let idx = s.add_sample(crate::sample::LoadedSample::synthetic("t.fcs", &["FSC-A", "SSC-A"], vec![1000.0, 1000.0], data));
        (s, idx)
    }

    fn add(s: &mut Session, si: usize, g: Gate, name: &str) -> NodeId {
        s.paste_gate(si, GateTree::ROOT, g, name).unwrap()
    }

    #[test]
    fn rectangles_and_ellipses_become_polygons_with_the_same_members() {
        let (mut s, si) = session_with_sample();
        let r = add(&mut s, si, Gate::new(GateKind::Rectangle, "FSC-A", Some("SSC-A"), vec![100.0, 600.0], vec![50.0, 300.0]).unwrap(), "R");
        let before = s.count(si, r);
        assert!(before > 0);
        s.convert_to_polygon(si, r).unwrap();
        assert!(matches!(s.gate_of(si, r).unwrap().kind, GateKind::Polygon));
        // a polygon with the rectangle's corners is half-open-agnostic: allow only events on the border to differ
        let after = s.count(si, r);
        assert!((after as i64 - before as i64).abs() < before as i64 / 20 + 5, "{before} vs {after}");
        let e = add(&mut s, si, Gate::new(GateKind::Ellipse, "FSC-A", Some("SSC-A"), vec![200.0, 800.0], vec![100.0, 400.0]).unwrap(), "E");
        let eb = s.count(si, e);
        s.convert_to_polygon(si, e).unwrap();
        let ea = s.count(si, e);
        assert!((ea as i64 - eb as i64).abs() < eb as i64 / 10 + 5, "48-gon ~ ellipse: {eb} vs {ea}");
        assert!(s.convert_to_polygon(si, e).unwrap_err().contains("already"));
        // one undo step each
        assert!(s.undo(si));
        assert!(matches!(s.gate_of(si, e).unwrap().kind, GateKind::Ellipse));
        assert!(s.convert_to_polygon(si, GateTree::ROOT).is_err());
    }

    #[test]
    fn a_node_is_inserted_on_the_nearest_edge_and_changes_nothing_else() {
        let (mut s, si) = session_with_sample();
        let p = add(&mut s, si, Gate::new(GateKind::Polygon, "FSC-A", Some("SSC-A"), vec![0.0, 400.0, 400.0, 0.0], vec![0.0, 0.0, 300.0, 300.0]).unwrap(), "P");
        let n0 = s.count(si, p);
        s.add_polygon_node(si, p, (200.0, -30.0)).unwrap();
        let g = s.gate_of(si, p).unwrap();
        assert_eq!(g.xs, vec![0.0, 200.0, 400.0, 400.0, 0.0]);
        assert_eq!(g.ys, vec![0.0, 0.0, 0.0, 300.0, 300.0], "the new corner sits on the bottom edge");
        assert_eq!(s.count(si, p), n0, "a corner on a straight edge changes no membership");
        s.add_polygon_node(si, p, (0.0, 250.0)).unwrap();
        assert_eq!(s.gate_of(si, p).unwrap().xs.len(), 6);
        assert!(s.undo(si) && s.undo(si));
        assert_eq!(s.gate_of(si, p).unwrap().xs.len(), 4);
        let r = add(&mut s, si, Gate::new(GateKind::Rectangle, "FSC-A", Some("SSC-A"), vec![0.0, 10.0], vec![0.0, 10.0]).unwrap(), "R");
        assert!(s.add_polygon_node(si, r, (1.0, 1.0)).is_err());
    }

    #[test]
    fn exclusion_flips_the_population_to_its_complement_and_back() {
        let (mut s, si) = session_with_sample();
        let r = add(&mut s, si, Gate::new(GateKind::Rectangle, "FSC-A", Some("SSC-A"), vec![100.0, 600.0], vec![50.0, 300.0]).unwrap(), "R");
        let inside = s.count(si, r);
        assert_eq!(s.toggle_exclusion(si, r), Ok(true));
        assert_eq!(s.count(si, r) + inside, 2000, "inside and outside partition the parent");
        assert_eq!(s.toggle_exclusion(si, r), Ok(false));
        assert_eq!(s.count(si, r), inside);
    }

    #[test]
    fn a_pasted_gate_lands_under_the_chosen_population_in_any_sample_and_checks_its_channels() {
        let (mut s, si) = session_with_sample();
        let g = Gate::new(GateKind::Rectangle, "FSC-A", Some("SSC-A"), vec![0.0, 500.0], vec![0.0, 250.0]).unwrap();
        let a = s.paste_gate(si, GateTree::ROOT, g.clone(), "A").unwrap();
        let b = s.paste_gate(si, a, g.clone(), "B").unwrap();
        assert_eq!(s.tree(si).parent(b).unwrap(), Some(a));
        let missing = Gate::new(GateKind::Interval, "CD3-A", None, vec![0.0, 1.0], vec![]).unwrap();
        assert!(s.paste_gate(si, a, missing, "C").unwrap_err().contains("CD3-A"));
        assert!(s.paste_gate(si, a, Gate::indexed(vec![1, 2]), "I").unwrap_err().contains("cannot be pasted"));
        assert!(s.undo(si));
        assert!(!s.tree(si).is_alive(b));
    }

    #[test]
    fn a_subsample_is_seeded_sorted_inside_the_population_and_undoable() {
        let (mut s, si) = session_with_sample();
        let r = add(&mut s, si, Gate::new(GateKind::Rectangle, "FSC-A", Some("SSC-A"), vec![0.0, 600.0], vec![0.0, 300.0]).unwrap(), "R");
        let total = s.count(si, r);
        let a = s.subsample(si, r, 100, 7, "100 events").unwrap();
        assert_eq!(s.count(si, a), 100);
        let rows = |s: &mut Session, n: NodeId| match s.gate_of(si, n).unwrap().kind {
            GateKind::Indexed(v) => v,
            _ => panic!(),
        };
        let first = rows(&mut s, a);
        assert!(first.windows(2).all(|w| w[0] < w[1]), "ascending, distinct");
        let parent_rows: std::collections::HashSet<usize> = s.evaluation(si).unwrap().masks[r].as_ref().unwrap().indices().into_iter().collect();
        assert!(first.iter().all(|i| parent_rows.contains(&(*i as usize))), "all events come from the parent");
        let b = s.subsample(si, r, 100, 7, "again").unwrap();
        assert_eq!(rows(&mut s, b), first, "same seed, same events");
        let c = s.subsample(si, r, 100, 8, "other").unwrap();
        assert_ne!(rows(&mut s, c), first);
        assert!(s.subsample(si, r, 0, 1, "x").is_err());
        assert!(s.subsample(si, r, total, 1, "x").unwrap_err().contains("only"));
        assert!(s.undo(si));
        assert!(!s.tree(si).is_alive(c));
    }

    fn two_dyes(name: &str) -> LoadedSample {
        let ev: Vec<f32> = (0..200).flat_map(|i| [i as f32 * 10.0, 50.0 + i as f32]).collect();
        LoadedSample::synthetic(name, &["FITC-A", "PE-A"], vec![262_144.0; 2], ev)
    }

    #[test]
    fn compensating_is_one_undo_step_on_every_sample_and_the_batch_corrected_channels_follow() {
        let mut s = Session::new();
        s.add_sample(two_dyes("a.fcs"));
        s.add_sample(two_dyes("b.fcs"));
        let m = |v: f64| CompInfo { detectors: vec!["FITC-A".into(), "PE-A".into()], spill: vec![1.0, v, 0.0, 1.0], source: "x".into() };
        let pe = |s: &mut Session| s.population_values(1, GateTree::ROOT, "Comp-PE-A").unwrap()[100];
        assert!(s.set_compensation_all(&m(0.1), Mode::Standard).is_empty());
        let first = pe(&mut s);
        s.set_compensation_all(&m(0.02), Mode::Standard);
        assert!((pe(&mut s) - first).abs() > 1.0);
        let at = s.undo_seq();
        assert_eq!(s.undo_since(at - 2), 2, "both samples go back together");
        assert!((pe(&mut s) - first).abs() < 1e-6);
        s.uncompensate(&[0, 1]);
        assert!(s.sample(1).comp.is_none());
        s.undo(1);
        assert!((pe(&mut s) - first).abs() < 1e-6, "undo brings the matrix back");
        // a matrix that does not fit leaves no step behind
        let seq = (s.can_undo(0), s.undo_steps_after(0, 0));
        assert_eq!(s.compensate(&[0], &CompInfo { detectors: vec!["BV421-A".into()], spill: vec![1.0], source: "x".into() }, Mode::Standard).len(), 1);
        assert_eq!(seq, (s.can_undo(0), s.undo_steps_after(0, 0)));
    }

    #[test]
    fn a_renamed_population_keeps_what_is_written_on_its_gate() {
        let mut s = Session::new();
        s.add_sample(two_dyes("a.fcs"));
        let n = s.states[0].tree.add_gate(GateTree::ROOT, "Old", Gate::interval("FITC-A", 0.0, 500.0).unwrap()).unwrap();
        s.label_offsets.insert(vec!["Old".into()], (0.1, 0.2));
        s.label_offsets.insert(vec!["Old".into(), "Below".into()], (0.3, 0.4));
        s.rename(0, n, "New").unwrap();
        assert_eq!(s.label_offsets.get(&vec!["New".to_string()]), Some(&(0.1, 0.2)));
        assert_eq!(s.label_offsets.get(&vec!["New".to_string(), "Below".to_string()]), Some(&(0.3, 0.4)));
    }

    #[test]
    fn a_population_a_boolean_is_built_from_is_not_deleted_under_it() {
        let mut s = Session::new();
        s.add_sample(two_dyes("a.fcs"));
        let t = &mut s.states[0].tree;
        let a = t.add_gate(GateTree::ROOT, "A", Gate::interval("FITC-A", 0.0, 500.0).unwrap()).unwrap();
        let b = t.add_gate(GateTree::ROOT, "B", Gate::interval("PE-A", 0.0, 100.0).unwrap()).unwrap();
        let both = t.add_boolean(GateTree::ROOT, "Both", sf_gating::BoolExpr::And(vec![sf_gating::BoolExpr::Ref(a), sf_gating::BoolExpr::Ref(b)])).unwrap();
        let e = s.delete(0, a).unwrap_err();
        assert!(e.contains("'Both' is built from 'A'"), "{e}");
        assert!(s.tree(0).is_alive(a) && !s.can_undo(0));
        s.delete(0, both).unwrap();
        s.delete(0, a).unwrap();
    }

    #[test]
    fn undo_does_not_bring_back_gates_drawn_on_an_earlier_map() {
        let mut s = Session::new();
        s.add_sample(two_dyes("a.fcs"));
        s.snapshot(0);
        let g = s.states[0].tree.add_gate(GateTree::ROOT, "Island", Gate::interval(&format!("{}1", crate::sample::MAP_PREFIX), 0.0, 5.0).unwrap()).unwrap();
        s.snapshot(0);
        let _ = s.states[0].tree.remove(g);
        assert_eq!(s.undo_steps_after(0, 0), 2);
        s.forget_steps_on(0, crate::sample::MAP_PREFIX);
        assert_eq!(s.undo_steps_after(0, 0), 0);
    }
}
