//! Dimensionality reduction, clustering and rule-based discovery over a pooled set of events, and the
//! step that turns approved results into populations of the gating tree.
//!
//! Pooling follows the engine's convention: every sample is downsampled to the SAME number of events
//! (seeded), because t-SNE/UMAP coordinates are per-run and a big sample would otherwise dominate. Clusters
//! are computed on the MARKER values, never on the 2-D coordinates (their distances are not metric).
//! Everything here is plain data in / plain data out so it can run on a worker thread.

use std::sync::Arc;
use crate::sample::LoadedSample;
use crate::session::Session;
use sf_core::cluster::{flowsom, FlowSom, Scale, Scaler};
use sf_core::discovery::{self, Rule};
use sf_core::graphcluster::phenograph;
use sf_core::kmeans::kmeans;
use sf_core::rng::Rng;
use sf_core::tsne::{tsne, TsneParams};
use sf_core::umap::{umap, UmapParams};
use sf_gating::{GateTree, NodeId};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq)]
pub enum Method {
    Umap { n_neighbors: usize, min_dist: f64 },
    /// `opt_sne`: Belkina et al. (2019) stopping, the run ends both phases itself instead of 250 + 500 iterations.
    Tsne { perplexity: f64, opt_sne: bool },
    /// UMAP with the densMAP density term (Narayan, Berger & Cho 2021): a population's spread on the map follows
    /// its spread in the data, so a tight population stays small and a diffuse one large.
    Densmap { n_neighbors: usize, min_dist: f64 },
    /// PaCMAP (Wang et al. 2021, JMLR): near, mid-near and far pairs keep both the local and the global layout;
    /// `local` = LocalMAP (Wang et al. 2024), which sharpens the boundaries between neighbouring clusters.
    Pacmap { local: bool },
    /// TriMap (Amid & Warmuth 2019, `sf_core::trimap`): triplets "i is nearer j than k", weighted by how clearly they
    /// hold; keeps the global layout between populations.
    Trimap,
    /// EmbedSOM (Kratochvíl et al. 2019, `sf_core::embedsom`): a 10 x 10 self-organizing map, every event placed
    /// between the map positions of its nearest nodes; fast on many events.
    EmbedSom,
    /// PHATE (Moon et al. 2019, `sf_core::phate`): distances along random walks between neighbours, so cells that
    /// change gradually (activation, differentiation) stay on one path.
    Phate,
}

impl Method {
    pub fn label(&self) -> &'static str {
        match self {
            Method::Umap { .. } => "UMAP",
            Method::Tsne { .. } => "t-SNE",
            Method::Densmap { .. } => "densMAP",
            Method::Pacmap { local: false } => "PaCMAP",
            Method::Pacmap { local: true } => "LocalMAP",
            Method::Trimap => "TriMap",
            Method::EmbedSom => "EmbedSOM",
            Method::Phate => "PHATE",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FeatureTransform {
    None,
    Arcsinh(f64),
    /// The standard logicle the old engine used for maps (FlowKit `LogicleTransform(T=262144, W=0.5, M=4.5, A=0)`):
    /// spreads compensated data with negative values the way the gating plots do.
    Logicle,
}

/// Parameters of [`FeatureTransform::Logicle`]: T, W, M, A.
pub const LOGICLE_STD: (f64, f64, f64, f64) = (262_144.0, 0.5, 4.5, 0.0);

/// How a transform is stored as one number in the workspace (`map_cofactor`, kept for older workspaces):
/// > 0 = arcsinh cofactor, 0 = none, this value = the standard logicle.
pub const LOGICLE_CODE: f64 = -1.0;

fn std_logicle() -> &'static sf_core::logicle::Logicle {
    static L: std::sync::OnceLock<sf_core::logicle::Logicle> = std::sync::OnceLock::new();
    L.get_or_init(|| sf_core::logicle::Logicle::new(LOGICLE_STD.0, LOGICLE_STD.1, LOGICLE_STD.2, LOGICLE_STD.3).expect("standard logicle parameters are valid"))
}

impl FeatureTransform {
    pub fn apply(self, v: f64) -> f64 {
        match self {
            FeatureTransform::None => v,
            FeatureTransform::Arcsinh(c) => (v / c).asinh(),
            FeatureTransform::Logicle => std_logicle().scale(v),
        }
    }
    /// Back to raw channel units (`apply` is strictly increasing, so this is exact).
    pub fn invert(self, t: f64) -> f64 {
        match self {
            FeatureTransform::None => t,
            FeatureTransform::Arcsinh(c) => t.sinh() * c,
            FeatureTransform::Logicle => std_logicle().inverse(t),
        }
    }
    /// The one-number form stored in workspaces (see [`LOGICLE_CODE`]).
    pub fn code(self) -> f64 {
        match self {
            FeatureTransform::None => 0.0,
            FeatureTransform::Arcsinh(c) => c,
            FeatureTransform::Logicle => LOGICLE_CODE,
        }
    }
    pub fn from_code(c: f64) -> FeatureTransform {
        if c == LOGICLE_CODE {
            FeatureTransform::Logicle
        } else if c > 0.0 {
            FeatureTransform::Arcsinh(c)
        } else {
            FeatureTransform::None
        }
    }
    /// The same transform as a plot axis scale (for gates drawn in the map's units).
    pub fn scale_spec(self) -> sf_core::scale::ScaleSpec {
        use sf_core::scale::ScaleSpec;
        match self {
            FeatureTransform::None => ScaleSpec::Identity,
            FeatureTransform::Arcsinh(c) => ScaleSpec::Arcsinh { cofactor: c },
            FeatureTransform::Logicle => ScaleSpec::Logicle { t: LOGICLE_STD.0, w: LOGICLE_STD.1, m: LOGICLE_STD.2, a: LOGICLE_STD.3 },
        }
    }
    /// In words, for the methods text and captions.
    pub fn describe(self) -> String {
        match self {
            FeatureTransform::None => "no transform".to_string(),
            FeatureTransform::Arcsinh(c) => format!("arcsinh, cofactor {c}"),
            FeatureTransform::Logicle => format!("logicle (T {}, W {}, M {}, A {})", LOGICLE_STD.0, LOGICLE_STD.1, LOGICLE_STD.2, LOGICLE_STD.3),
        }
    }
}

/// An arcsinh cofactor for spectral (unmixed) data, from the data, with how it was chosen; None for conventional data
/// (where the usual 150 stays). Spectral: a channel already unmixed or compensated in the file, a spectral cytometer in
/// $CYT, or fluorescence channels with a range of millions. The cofactor is three times the spread of the negative
/// values (1.4826 x their median distance below 0, a half-normal's SD), the median over the markers, to two
/// significant digits, 150..20000; 6000 when too few negative values are there to measure.
///
/// Metal channels of a mass cytometer always get 5, the standard for ion counts.
pub fn suggest_cofactor(samples: &[&LoadedSample], features: &[String]) -> Option<(f64, String)> {
    if !features.is_empty() && features.iter().all(|f| crate::session::is_mass_channel(f)) {
        return Some((5.0, "the usual one for mass cytometry".into()));
    }
    let fluor = |c: &str| {
        let u = sf_core::paramclass::upper_name(c);
        !u.contains("FSC") && !u.contains("SSC") && !u.contains("TIME")
    };
    let spectral = samples.iter().any(|s| {
        let cyt = s.keywords.iter().find(|(k, _)| k.trim_start_matches('$').eq_ignore_ascii_case("CYT")).map(|(_, v)| v.to_ascii_lowercase()).unwrap_or_default();
        !s.precompensated().is_empty()
            || ["aurora", "northern lights", "id7000", "sp6800", "cytek", "symphony a5 se", "discover s8"].iter().any(|k| cyt.contains(k))
            || s.channels.iter().zip(&s.ranges).any(|(c, &r)| fluor(c) && r >= 1_000_000.0)
    });
    if !spectral {
        return None;
    }
    let mut spreads = Vec::new();
    for f in features.iter().filter(|f| fluor(f)) {
        let mut neg: Vec<f64> = Vec::new();
        for s in samples {
            let Some(c) = s.channels.iter().position(|x| x == f) else { continue };
            let d = s.channels.len();
            let step = (s.n_events / 20_000).max(1);
            neg.extend((0..s.n_events).step_by(step).map(|r| s.events[r * d + c] as f64).filter(|v| *v < 0.0 && v.is_finite()).map(f64::abs));
        }
        if neg.len() >= 200 {
            spreads.push(1.4826 * sf_core::stats::median(&neg));
        }
    }
    if spreads.is_empty() {
        return Some((6000.0, "the usual value for spectral data: too few negative values to measure their spread".to_string()));
    }
    let raw = (3.0 * sf_core::stats::median(&spreads)).clamp(150.0, 20_000.0);
    let mag = 10f64.powf(raw.log10().floor() - 1.0);
    let c = (raw / mag).round() * mag;
    Some((c, format!("chosen for spectral data: 3 x the spread of the negative values ({:.0}, median over {} marker(s))", sf_core::stats::median(&spreads), spreads.len())))
}

#[derive(Debug, Clone, PartialEq)]
pub struct EmbedRequest {
    pub samples: Vec<usize>,
    /// Population path to restrict to in every sample (empty = all events).
    pub restrict: Vec<String>,
    pub per_sample: usize,
    pub features: Vec<String>,
    pub transform: FeatureTransform,
    pub method: Method,
    pub seed: u64,
    /// Technical noise removed from every sample before events are drawn.
    pub clean: crate::qc_clean::CleanSpec,
}

/// The pooled events, ready to embed.
#[derive(Debug, Clone)]
pub struct EmbedInput {
    /// `(sample index, row in that sample's file)` of every pooled event.
    pub rows: Arc<Vec<(usize, u32)>>,
    /// Transformed marker values, `rows.len() x features.len()`. Shared, as `rows`: the map, its clusters, the list of
    /// earlier maps and the running jobs all look at one copy.
    pub feats: Arc<Vec<f64>>,
    pub request: EmbedRequest,
    pub notes: Vec<String>,
}

impl EmbedInput {
    pub fn n(&self) -> usize {
        self.rows.len()
    }
    pub fn d(&self) -> usize {
        self.request.features.len()
    }
    pub fn column(&self, j: usize) -> Vec<f64> {
        let d = self.d();
        (0..self.n()).map(|i| self.feats[i * d + j]).collect()
    }
}

#[derive(Debug, Clone)]
pub struct Embedding {
    pub input: EmbedInput,
    /// `n x 2`.
    pub xy: Arc<Vec<f64>>,
    /// How faithfully the map keeps each event's neighbours ([`assess`]); `None` until assessed or when too few events.
    pub quality: Option<sf_core::embedmetrics::MapQuality>,
}

impl Embedding {
    /// A map with its quality assessed (CPU-heavy; call from a worker thread).
    pub fn assessed(input: EmbedInput, xy: Vec<f64>) -> Embedding {
        let quality = assess(&input, &xy);
        Embedding { input, xy: Arc::new(xy), quality }
    }
}

/// Judge the map against the marker data: neighbourhood trustworthiness and continuity, kNN preservation against
/// chance, per-event reliability and (with 2+ samples) how well the samples mix on the map versus in the data.
pub fn assess(input: &EmbedInput, xy: &[f64]) -> Option<sf_core::embedmetrics::MapQuality> {
    let labels: Vec<usize> = input.rows.iter().map(|r| r.0).collect();
    let several = labels.iter().any(|&l| l != labels[0]);
    sf_core::embedmetrics::map_quality(&input.feats, input.d(), xy, input.n(), several.then_some(&labels[..]), input.request.seed).ok()
}

/// One paragraph on the map's quality, for the status line and agents.
pub fn quality_text(q: &sf_core::embedmetrics::MapQuality) -> String {
    let mut t = format!(
        "Map quality (k = {}, {} events checked): trustworthiness {:.3}, continuity {:.3}, {:.0}% of each event's {} nearest neighbours kept (chance {:.1}%); {:.0}% of events have unreliable neighbourhoods.",
        q.k, q.queries, q.trustworthiness, q.continuity, 100.0 * q.preservation, q.k, 100.0 * q.chance, 100.0 * q.unreliable_share
    );
    if let Some((map, data)) = q.mixing {
        t.push_str(&format!(" Sample mixing (LISI, 0 = apart, 1 = fully mixed): {map:.2} on the map, {data:.2} in the data."));
    }
    for n in &q.notes {
        t.push(' ');
        t.push_str(n);
    }
    t
}

pub(crate) fn restrict_node(session: &Session, sample: usize, path: &[String]) -> Option<NodeId> {
    if path.is_empty() {
        return Some(GateTree::ROOT);
    }
    let refs: Vec<&str> = path.iter().map(String::as_str).collect();
    session.tree(sample).find(&refs)
}

/// Pool `per_sample` events from every sample (equal N, seeded), restricted to a population if asked, and
/// extract the transformed marker matrix. Events with a non-finite marker value are dropped and counted.
pub fn build_input(session: &mut Session, req: &EmbedRequest) -> Result<EmbedInput, String> {
    if req.samples.is_empty() {
        return Err("choose at least one sample".into());
    }
    if req.features.len() < 2 {
        return Err("choose at least two marker channels".into());
    }
    if req.per_sample == 0 {
        return Err("events per sample must be at least 1".into());
    }
    if req.clean.dead.as_ref().is_some_and(|d| d.channel.is_empty()) {
        return Err("'Dead cells' is ticked but no viability-dye channel is chosen: choose it, or untick it".into());
    }
    let (mut rows, mut feats, mut notes) = (Vec::new(), Vec::new(), Vec::new());
    let mut dropped = 0usize;
    for (k, &si) in req.samples.iter().enumerate() {
        let name = session.sample(si).name.clone();
        let Some(node) = restrict_node(session, si, &req.restrict) else {
            notes.push(format!("{name}: has no population '{}', skipped", req.restrict.join(" > ")));
            continue;
        };
        let cols: Vec<usize> = req
            .features
            .iter()
            .map(|f| session.sample(si).channel_index(f).ok_or_else(|| format!("{name}: channel '{f}' is not in this sample")))
            .collect::<Result<_, _>>()?;
        let mut eligible: Vec<usize> = session.evaluation(si)?.masks.get(node).and_then(|m| m.as_ref()).ok_or("population has no events")?.indices();
        if req.clean.any() {
            if let Some(d) = req.clean.dead.as_ref().filter(|d| session.sample(si).channel_index(&d.channel).is_none()) {
                notes.push(format!("{name}: has no channel {}, so its dead cells were NOT removed", d.channel));
            }
            let (keep, steps) = crate::qc_clean::keep_mask(session.sample(si), &req.clean);
            eligible.retain(|&r| keep[r]);
            if let Some(m) = crate::qc_clean::summary(&steps) {
                notes.push(format!("{name}: {m}"));
            }
            let heavy = crate::qc_clean::heavy_steps(&steps, session.sample(si).n_events);
            if !heavy.is_empty() {
                notes.push(format!("{name}: CHECK THIS: {} removed more than half of the file; untick that clean-up step if it is wrong for this sample", heavy.join(" and ")));
            }
        }
        if eligible.is_empty() {
            notes.push(format!("{name}: the population is empty, skipped"));
            continue;
        }
        let mut rng = Rng::new(req.seed.wrapping_add(0x9E37_79B9u64.wrapping_mul(k as u64 + 1)));
        let pick = rng.choose_sorted(eligible.len(), req.per_sample);
        let s = session.sample(si);
        let d = s.channels.len();
        for p in pick {
            let r = eligible[p];
            let vals: Vec<f64> = cols.iter().map(|&c| req.transform.apply(s.events[r * d + c] as f64)).collect();
            if vals.iter().all(|v| v.is_finite()) {
                rows.push((si, r as u32));
                feats.extend(vals);
            } else {
                dropped += 1;
            }
        }
    }
    if dropped > 0 {
        notes.push(format!("{dropped} event(s) with a non-finite marker value were dropped"));
    }
    if rows.len() < 50 {
        return Err(format!("only {} usable events: too few to embed", rows.len()));
    }
    if matches!(req.method, Method::Umap { .. } | Method::Densmap { .. } | Method::Trimap) && rows.len() > sf_core::nndescent::EXACT_UP_TO {
        notes.push(format!("the map's neighbour graph uses {} ({} events)", sf_core::nndescent::knn_method(rows.len()), rows.len()));
    }
    Ok(EmbedInput { rows: Arc::new(rows), feats: Arc::new(feats), request: req.clone(), notes })
}

/// Run the embedding (CPU-heavy; call from a worker thread). Returns `n x 2` coordinates.
pub fn run_embedding(input: &EmbedInput) -> Result<Vec<f64>, String> {
    let (n, d) = (input.n(), input.d());
    match &input.request.method {
        Method::Umap { n_neighbors, min_dist } => umap(&input.feats, n, d, &UmapParams { n_neighbors: *n_neighbors, min_dist: *min_dist, seed: input.request.seed, ..Default::default() }),
        Method::Tsne { perplexity, opt_sne } => {
            // opt-SNE may run longer than the fixed schedule when it is still improving, up to 3000 iterations
            let params = if *opt_sne { TsneParams { perplexity: *perplexity, seed: input.request.seed, opt_sne: true, n_iter: 3000, ..Default::default() } } else { TsneParams { perplexity: *perplexity, seed: input.request.seed, ..Default::default() } };
            tsne(&input.feats, n, d, &params).map(|r| r.y)
        }
        Method::Densmap { n_neighbors, min_dist } => umap(&input.feats, n, d, &UmapParams { n_neighbors: *n_neighbors, min_dist: *min_dist, seed: input.request.seed, ..UmapParams::densmap() }),
        Method::Pacmap { local } => {
            let base = if *local { sf_core::pacmap::PacmapParams::localmap() } else { sf_core::pacmap::PacmapParams::default() };
            sf_core::pacmap::pacmap(&input.feats, n, d, &sf_core::pacmap::PacmapParams { seed: input.request.seed, ..base })
        }
        Method::Trimap => sf_core::trimap::trimap(&input.feats, n, d, &sf_core::trimap::TrimapParams { seed: input.request.seed, ..Default::default() }).map(|r| r.embedding),
        Method::EmbedSom => {
            // the SOM grid FlowSOM uses (10 x 10 from 2000 events); positions are in grid units
            let grid = if n >= 2000 { 10 } else { 6 };
            sf_core::embedsom::embedsom(&input.feats, n, d, grid, grid, 10, input.request.seed, &Default::default()).map(|e| e.embedding)
        }
        Method::Phate => {
            if n > sf_core::phate::MAX_EVENTS {
                return Err(format!("PHATE maps up to {} events ({n} pooled): pool fewer events per sample", sf_core::phate::MAX_EVENTS));
            }
            // landmarks from 1000 events on: the same map within seconds instead of most of a minute
            sf_core::phate::phate(&input.feats, n, d, &sf_core::phate::PhateOptions { seed: input.request.seed, exact_max: 1000, ..Default::default() }).map(|r| r.embedding)
        }
    }
}

// ---- the map as channels ------------------------------------------------------------------------------

/// Name of the population that holds the events of a pooled map in each sample.
pub const MAP_POPULATION: &str = "Map events";

/// What [`attach_map`] did.
#[derive(Debug, Clone, PartialEq)]
pub struct MapAttached {
    pub samples: usize,
    pub events: usize,
    /// `(sample, population)` of the first sample's map events, to open a plot on.
    pub first: Option<(usize, NodeId)>,
    /// Gates drawn on an EARLIER map that were turned into fixed event sets because the positions changed.
    pub frozen: usize,
}

/// Make a pooled map part of the gating system: every pooled sample gets the channels `Map-1` / `Map-2` (its
/// events' positions; NaN for events that were not pooled) and a population "Map events" holding exactly the
/// pooled events, under the population the map was made from. A plot of that population on the two map channels
/// IS the map, so every gate tool, group, comparison and export works on it. Attaching again replaces the earlier
/// map and its event list; gates drawn under "Map events" stay.
pub fn attach_map(session: &mut Session, emb: &Embedding) -> Result<MapAttached, String> {
    let input = &emb.input;
    let n = input.n();
    if emb.xy.len() != 2 * n {
        return Err("the map does not match its events".into());
    }
    let range = emb.xy.iter().fold(1.0_f64, |a, v| a.max(v.abs()));
    // the new positions of every pooled sample
    let mut plan: Vec<(usize, NodeId, Vec<(usize, u32)>, Vec<f32>, Vec<f32>)> = Vec::new();
    for &si in &input.request.samples {
        let rows: Vec<(usize, u32)> = input.rows.iter().enumerate().filter(|(_, r)| r.0 == si).map(|(i, r)| (i, r.1)).collect();
        if rows.is_empty() {
            continue;
        }
        let Some(parent) = restrict_node(session, si, &input.request.restrict) else { continue };
        let ne = session.sample(si).n_events;
        let (mut x, mut y) = (vec![f32::NAN; ne], vec![f32::NAN; ne]);
        for &(i, r) in &rows {
            x[r as usize] = emb.xy[2 * i] as f32;
            y[r as usize] = emb.xy[2 * i + 1] as f32;
        }
        plan.push((si, parent, rows, x, y));
    }
    // Is this the map the samples already carry? If any position differs (another seed, other markers, a map of
    // another population), gates drawn on the old map must not move onto the new one: freeze them first.
    let same = |s: &crate::sample::LoadedSample, x: &[f32], y: &[f32]| match (s.channel_index("Map-1"), s.channel_index("Map-2")) {
        (Some(cx), Some(cy)) => {
            let d = s.channels.len();
            (0..s.n_events).all(|r| s.events[r * d + cx].to_bits() == x[r].to_bits() && s.events[r * d + cy].to_bits() == y[r].to_bits())
        }
        _ => true, // no map yet: nothing to protect
    };
    let unchanged = plan.iter().all(|(si, _, _, x, y)| same(session.sample(*si), x, y)) && (0..session.samples().len()).all(|s| !session.sample(s).has_map() || plan.iter().any(|p| p.0 == s));
    let mut frozen = 0;
    if !unchanged {
        for s in 0..session.samples().len() {
            if session.sample(s).has_map() {
                frozen += session.freeze_gates_on(s, crate::sample::MAP_PREFIX)?;
                if !plan.iter().any(|p| p.0 == s) {
                    session.clear_map(s); // this sample is not part of the new map
                }
            }
        }
    }
    if !unchanged {
        // an earlier state of the gates holds shapes drawn on the old map: undo must not put them on this one
        for s in 0..session.samples().len() {
            session.forget_steps_on(s, crate::sample::MAP_PREFIX);
        }
    }
    let (mut done, mut first) = (0, None);
    for (si, _, rows, x, y) in plan {
        // the population may have moved in the tree arena while gates were frozen: look it up again
        let Some(parent) = restrict_node(session, si, &input.request.restrict) else { continue };
        session.set_map(si, x, y, range)?;
        let node = session.set_index_population(si, parent, MAP_POPULATION, rows.iter().map(|r| r.1).collect())?;
        if first.is_none() {
            first = Some((si, node));
        }
        done += 1;
    }
    if done == 0 {
        return Err("none of the pooled samples is loaded any more".into());
    }
    let r = &input.request;
    session.map_features = r.features.clone();
    session.map_cofactor = r.transform.code();
    session.map_info = Some(format!(
        "{} of {n} events pooled from {done} sample(s) ({} per sample{}), on {} ({}), seed {}",
        r.method.label(),
        r.per_sample,
        if r.restrict.is_empty() { String::new() } else { format!(", within {}", r.restrict.join(" > ")) },
        r.features.join(", "),
        r.transform.describe(),
        r.seed
    ));
    Ok(MapAttached { samples: done, events: n, first, frozen })
}

// ---- clustering -------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ClusterMethod {
    FlowSom,
    PhenoGraph,
    KMeans,
    /// Variational Gaussian mixture with a Dirichlet-process prior: finds how many clusters (up to 2k) and gives each
    /// event a confidence (`sf_core::bgmm`, ported from scikit-learn and checked against it).
    Bayesian,
    /// Density on a grid over the first 5 principal components (`sf_core::flowgrid`, the original FlowGrid's partition).
    FlowGrid,
    /// PhenoGraph's Jaccard kNN graph optimised by Leiden (Traag et al. 2019, `sf_core::leiden`): communities are
    /// guaranteed connected, which Louvain does not promise.
    Leiden,
    /// HDBSCAN* (Campello et al. 2013, `sf_core::hdbscan`): clusters of any shape and density, with the events in
    /// no dense region left unclustered; each event gets a membership strength.
    Hdbscan,
    /// X-Shift (Samusik et al. 2016, `sf_core::xshift`): k-nearest-neighbour density, events joined uphill to density
    /// maxima, neighbours without a density valley merged; K chosen at the switch point of the cluster-count curve.
    XShift,
    /// flowPeaks (Ge and Sealfon 2012, `sf_core::flowpeaks`): k-means with a large K (Freedman-Diaconis), a smoothed
    /// Gaussian mixture density from those clusters, and clusters merged along the density's peaks.
    FlowPeaks,
    /// immunoClust's cell-event stage (after Sörensen et al. 2015, `sf_core::immunoclust`): a t-mixture on a fitted
    /// asinh scale, clusters split while the ICL improves.
    ImmunoClust,
    /// A mixture of t distributions (Lo, Brinkman & Gottardo 2008, `sf_core::tmix`): stretched clusters with heavy
    /// tails that a few stray events do not pull away; each event gets a confidence.
    TMix,
    /// e-means (Bessa et al. 2026, `sf_core::emeans`): k-means that learns from small random batches with moving
    /// averages, several starts, and ordinary full passes at the end.
    EMeans,
    /// flowMeans (Aghaeepour et al. 2011, `sf_core::flowmeans`): k-means with more centres than populations, the
    /// closest merged by Mahalanobis distance until that distance jumps.
    FlowMeans,
    /// SamSPECTRAL (Zare et al. 2010, `sf_core::samspectral`): events thinned into communities, the graph between
    /// them cut by its eigenvectors, and the pieces that hold together joined again.
    SamSpectral,
}

/// SamSPECTRAL looks through every event once per community (about 3,000): above this many pooled events it is refused.
pub const SAMSPECTRAL_MAX_EVENTS: usize = 100_000;

/// The t mixture refits every event in every round: above this many pooled events it is refused.
pub const TMIX_MAX_EVENTS: usize = 50_000;

/// flowPeaks' k-means with hundreds of centres and its density climb: above this many pooled events it is refused.
pub const FLOWPEAKS_MAX_EVENTS: usize = 50_000;

/// immunoClust refits a full t-mixture after every split: above this many pooled events it is refused.
pub const IMMUNOCLUST_MAX_EVENTS: usize = 20_000;

/// HDBSCAN's exact minimum spanning tree costs O(n^2): above this many pooled events it is refused, not approximated.
pub const HDBSCAN_MAX_EVENTS: usize = 20_000;

/// X-Shift runs once per K tried and checks density valleys over every event: above this many pooled events it is
/// refused, not approximated.
pub const XSHIFT_MAX_EVENTS: usize = 20_000;

/// The K values X-Shift tries (descending), the switch point of the cluster counts picks one (Samusik et al. 2016).
pub const XSHIFT_KS: [usize; 7] = [80, 60, 45, 35, 25, 18, 12];

impl ClusterMethod {
    pub const ALL: [ClusterMethod; 12] = [ClusterMethod::FlowSom, ClusterMethod::PhenoGraph, ClusterMethod::Leiden, ClusterMethod::KMeans, ClusterMethod::EMeans, ClusterMethod::FlowMeans, ClusterMethod::Bayesian, ClusterMethod::FlowGrid, ClusterMethod::Hdbscan, ClusterMethod::XShift, ClusterMethod::TMix, ClusterMethod::SamSpectral];
    pub fn label(self) -> &'static str {
        match self {
            ClusterMethod::FlowSom => "FlowSOM",
            ClusterMethod::PhenoGraph => "PhenoGraph",
            ClusterMethod::KMeans => "k-means",
            ClusterMethod::Bayesian => "Bayesian (DP-GMM)",
            ClusterMethod::FlowGrid => "FlowGrid",
            ClusterMethod::Leiden => "PhenoGraph (Leiden)",
            ClusterMethod::Hdbscan => "HDBSCAN",
            ClusterMethod::XShift => "X-Shift",
            ClusterMethod::FlowPeaks => "flowPeaks",
            ClusterMethod::ImmunoClust => "immunoClust",
            ClusterMethod::TMix => "t mixture",
            ClusterMethod::EMeans => "e-means",
            ClusterMethod::FlowMeans => "flowMeans",
            ClusterMethod::SamSpectral => "SamSPECTRAL",
        }
    }
    /// PhenoGraph and FlowGrid choose their own number of clusters (Bayesian uses k as a guide: up to 2k).
    pub fn uses_k(self) -> bool {
        !matches!(self, ClusterMethod::PhenoGraph | ClusterMethod::FlowGrid | ClusterMethod::Leiden | ClusterMethod::Hdbscan | ClusterMethod::XShift | ClusterMethod::FlowPeaks | ClusterMethod::ImmunoClust | ClusterMethod::FlowMeans | ClusterMethod::SamSpectral)
    }
    /// The method of that name, as [`ClusterMethod::label`] writes it.
    pub fn from_label(l: &str) -> Option<ClusterMethod> {
        ClusterMethod::ALL.into_iter().chain(ClusterMethod::AGENT_ONLY).find(|m| m.label() == l)
    }
    /// Methods agents can run (`run_clustering`) that the Dim. Reduction screen's list does not offer yet: their
    /// screen controls wait for an approved demo.
    pub const AGENT_ONLY: [ClusterMethod; 2] = [ClusterMethod::FlowPeaks, ClusterMethod::ImmunoClust];
}

#[derive(Debug, Clone)]
pub struct ClusterRequest {
    pub method: ClusterMethod,
    pub k: usize,
    pub scale: Scale,
    pub seed: u64,
    /// SamSPECTRAL's scale; `None`: the package's 200.
    pub sigma: Option<f64>,
}

/// How new events (the whole file) are placed in the clusters found on the pooled events.
#[derive(Debug, Clone)]
pub enum Placer {
    /// The trained SOM and its metaclusters (FlowSOM).
    FlowSom(FlowSom),
    /// The nearest cluster centre, `k x d` in the scaled space (k-means, e-means; the Bayesian mixture's component means).
    Centroids { centres: Vec<f64>, k: usize },
    /// A vote of the `k` nearest pooled events (graph and density methods, whose clusters need not be round):
    /// `points` is a thinned, evenly spread set of pooled events in the scaled space with their labels (`None` =
    /// noise / unclustered, which can win the vote).
    Knn { points: Vec<f64>, labels: Vec<Option<usize>>, k: usize },
    /// The nearest of many k-means centres (`m x d`, scaled space), then that centre's merged cluster (flowPeaks).
    Grouped { centres: Vec<f64>, group: Vec<usize> },
}

/// What is needed to assign NEW events (the whole file) to the clusters.
#[derive(Debug, Clone)]
pub struct ClusterModel {
    pub scaler: Scaler,
    pub placer: Placer,
}

/// Pooled events kept as the reference of a k-nearest-neighbour vote (evenly thinned beyond this).
pub const KNN_REFERENCE_MAX: usize = 4000;

impl ClusterModel {
    /// In words, for the approval message and the button's tooltip.
    pub fn how(&self) -> String {
        match &self.placer {
            Placer::FlowSom(_) => "each event goes to the metacluster of its nearest SOM node (the trained FlowSOM map)".into(),
            Placer::Centroids { .. } => "each event goes to the nearest cluster centre".into(),
            Placer::Knn { k, labels, .. } => format!("each event takes the majority cluster of its {k} nearest pooled events (of {} kept as reference; ties to the nearest)", labels.len()),
            Placer::Grouped { group, .. } => format!("each event goes to its nearest of the {} k-means centres and takes that centre's merged cluster (flowPeaks)", group.len()),
        }
    }

    /// Clusters of new events given in the TRANSFORMED (unscaled) space, `n x d`; `None` for an event with a
    /// non-finite value or one the vote puts in noise. Every event is placed by itself, so the events are shared out
    /// over the processor's cores; the answer is the same as one after another.
    pub fn predict(&self, x: &[f64], n: usize) -> Result<Vec<Option<usize>>, String> {
        let threads = std::thread::available_parallelism().map_or(1, |p| p.get()).saturating_sub(1).clamp(1, 16);
        if n < 2000 || threads == 1 || x.len() % n != 0 {
            return self.predict_some(x, n);
        }
        let (d, part) = (x.len() / n, n.div_ceil(threads));
        let parts: Vec<Result<Vec<Option<usize>>, String>> = std::thread::scope(|s| {
            let work: Vec<_> = x.chunks(part * d).map(|c| s.spawn(move || self.predict_some(c, c.len() / d))).collect();
            work.into_iter().map(|w| w.join().unwrap_or_else(|_| Err("placing the events crashed".into()))).collect()
        });
        let mut out = Vec::with_capacity(n);
        for p in parts {
            out.extend(p?);
        }
        Ok(out)
    }

    fn predict_some(&self, x: &[f64], n: usize) -> Result<Vec<Option<usize>>, String> {
        let z = self.scaler.transform(x, n);
        let d = if n == 0 { 0 } else { z.len() / n };
        match &self.placer {
            Placer::FlowSom(fs) => fs.predict(&z, n),
            Placer::Centroids { centres, k } => Ok((0..n)
                .map(|i| {
                    let row = &z[i * d..(i + 1) * d];
                    if !row.iter().all(|v| v.is_finite()) {
                        return None;
                    }
                    (0..*k).map(|c| (c, row.iter().zip(&centres[c * d..(c + 1) * d]).map(|(a, b)| (a - b) * (a - b)).sum::<f64>())).min_by(|a, b| a.1.total_cmp(&b.1)).map(|t| t.0)
                })
                .collect()),
            Placer::Grouped { centres, group } => Ok((0..n)
                .map(|i| {
                    let row = &z[i * d..(i + 1) * d];
                    if !row.iter().all(|v| v.is_finite()) {
                        return None;
                    }
                    (0..group.len()).map(|c| (c, row.iter().zip(&centres[c * d..(c + 1) * d]).map(|(a, b)| (a - b) * (a - b)).sum::<f64>())).min_by(|a, b| a.1.total_cmp(&b.1)).map(|t| group[t.0])
                })
                .collect()),
            Placer::Knn { points, labels, k } => {
                let m = labels.len();
                let kk = (*k).min(m).max(1);
                Ok((0..n)
                    .map(|i| {
                        let row = &z[i * d..(i + 1) * d];
                        if !row.iter().all(|v| v.is_finite()) {
                            return None;
                        }
                        let mut best: Vec<(f64, usize)> = Vec::with_capacity(kk + 1);
                        for j in 0..m {
                            let dist: f64 = row.iter().zip(&points[j * d..(j + 1) * d]).map(|(a, b)| (a - b) * (a - b)).sum();
                            if best.len() < kk || dist < best[best.len() - 1].0 {
                                let at = best.partition_point(|b| b.0 <= dist);
                                best.insert(at, (dist, j));
                                best.truncate(kk);
                            }
                        }
                        // majority; a tie goes to the label of the nearest among the tied
                        let mut votes: Vec<(Option<usize>, usize, usize)> = Vec::new(); // (label, count, rank of first)
                        for (rank, &(_, j)) in best.iter().enumerate() {
                            match votes.iter_mut().find(|v| v.0 == labels[j]) {
                                Some(v) => v.1 += 1,
                                None => votes.push((labels[j], 1, rank)),
                            }
                        }
                        votes.sort_by(|a, b| b.1.cmp(&a.1).then(a.2.cmp(&b.2)));
                        votes.first().and_then(|v| v.0)
                    })
                    .collect())
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct ClusterResult {
    /// Per pooled event; `None` = unclustered (PhenoGraph's small clusters).
    pub labels: Arc<Vec<Option<usize>>>,
    pub n_clusters: usize,
    pub counts: Vec<usize>,
    /// Per-cluster median of every marker in the TRANSFORMED (unscaled) space, `k x d`.
    pub medians: Vec<f64>,
    pub requested: ClusterMethod,
    /// What actually ran. There is no silent fallback, so this always equals `requested`.
    pub actual: ClusterMethod,
    pub model: Option<ClusterModel>,
    /// How separate the clusters are in the space they were found in: the mean silhouette of an even subsample
    /// (-1..1). Near 0 the events form one continuous cloud and the "clusters" are only a way of cutting it up.
    pub separation: f64,
    /// Bayesian only: each pooled event's probability of belonging to its cluster.
    pub confidence: Option<Vec<f64>>,
    /// What the method decided or left out, in words (FlowGrid's noise, the Bayesian mixture's empty components).
    pub notes: Vec<String>,
    /// The request that made these clusters (for re-running them, e.g. to judge their stability).
    pub request: ClusterRequest,
    /// FlowSOM with k chosen by consensus: the PAC of every k tried (lower = fewer ambiguous pairs); empty otherwise.
    pub pac: Vec<(usize, f64)>,
}

/// Each cluster's MEM label (Diggins et al. 2017: each cluster against all other events, on the clustering scale;
/// markers at |MEM| >= 2), the text describe_clusters prints. `None` when the labels do not cover the pooled events.
pub fn mem_labels(input: &EmbedInput, c: &ClusterResult, feats: &[String]) -> Option<Vec<String>> {
    let d = input.d();
    if c.labels.len() != input.n() {
        return None;
    }
    let m = sf_core::mem::mem_scores(&input.feats, input.n(), d, &c.labels, c.n_clusters).ok()?;
    Some((0..c.n_clusters).map(|k| sf_core::mem::mem_label(&m.scores[k * d..(k + 1) * d], feats, 2.0)).collect())
}

/// How reproducible each cluster is (Hennig, "Cluster-wise assessment of cluster stability", Computational
/// Statistics & Data Analysis 52:258-271, 2007; the subsetting scheme): the clustering is re-run on `runs` seeded
/// subsets of `fraction` of the events, each with a new seed, and every original cluster is matched to the most
/// similar new cluster by Jaccard similarity on the events both runs saw. Mean Jaccard >= 0.75 = stable,
/// <= 0.5 = dissolved (Hennig's reading).
#[derive(Debug, Clone)]
pub struct Stability {
    /// Mean best-match Jaccard of each original cluster over the runs (NaN if it never had events in a subset).
    pub jaccard: Vec<f64>,
    /// How many runs dissolved each cluster (best Jaccard <= 0.5).
    pub dissolved: Vec<usize>,
    /// Mean adjusted Rand index between the original and each re-run, on the shared events.
    pub ari: f64,
    pub runs: usize,
    /// Events the stability was judged on (a seeded subset of at most `max_events`).
    pub n: usize,
}

pub fn cluster_stability(input: &EmbedInput, res: &ClusterResult, runs: usize, fraction: f64, max_events: usize) -> Result<Stability, String> {
    let (n_all, d) = (input.n(), input.d());
    if res.labels.len() != n_all {
        return Err("the clusters were made on other pooled events".into());
    }
    if !(0.1..1.0).contains(&fraction) || runs == 0 {
        return Err("fraction must be between 0.1 and 1 and runs at least 1".into());
    }
    let seed = res.request.seed;
    // a fixed seeded base set of at most max_events
    let mut rng = sf_core::rng::Rng::new(seed ^ 0x5157_4b11);
    let mut base: Vec<usize> = (0..n_all).collect();
    if n_all > max_events {
        for i in 0..max_events {
            let j = i + (rng.next_f64() * (n_all - i) as f64) as usize % (n_all - i);
            base.swap(i, j);
        }
        base.truncate(max_events);
        base.sort_unstable();
    }
    let k = res.n_clusters;
    let (mut jac_sum, mut jac_n, mut dissolved) = (vec![0.0; k], vec![0usize; k], vec![0usize; k]);
    let (mut ari_sum, mut ari_n) = (0.0, 0usize);
    for r in 0..runs {
        let mut pick = base.clone();
        let m = ((pick.len() as f64) * fraction).round() as usize;
        for i in 0..m {
            let j = i + (rng.next_f64() * (pick.len() - i) as f64) as usize % (pick.len() - i);
            pick.swap(i, j);
        }
        pick.truncate(m);
        pick.sort_unstable();
        let sub = EmbedInput { rows: Arc::new(pick.iter().map(|&i| input.rows[i]).collect()), feats: Arc::new(pick.iter().flat_map(|&i| input.feats[i * d..(i + 1) * d].iter().copied()).collect()), request: input.request.clone(), notes: vec![] };
        let mut req = res.request.clone();
        req.seed = seed.wrapping_add(1 + r as u64);
        let again = cluster(&sub, &req)?;
        let k2 = again.n_clusters;
        // contingency on events clustered in both runs
        let mut table = vec![0usize; k * k2.max(1)];
        let (mut size_a, mut size_b) = (vec![0usize; k], vec![0usize; k2]);
        for (t, &i) in pick.iter().enumerate() {
            if let Some(a) = res.labels[i] {
                size_a[a] += 1;
            }
            if let Some(b) = again.labels[t] {
                size_b[b] += 1;
                if let Some(a) = res.labels[i] {
                    table[a * k2 + b] += 1;
                }
            }
        }
        for a in 0..k {
            if size_a[a] == 0 {
                continue;
            }
            let best = (0..k2).map(|b| table[a * k2 + b] as f64 / (size_a[a] + size_b[b] - table[a * k2 + b]) as f64).fold(0.0, f64::max);
            jac_sum[a] += best;
            jac_n[a] += 1;
            if best <= 0.5 {
                dissolved[a] += 1;
            }
        }
        let both: Vec<(usize, usize)> = pick.iter().enumerate().filter_map(|(t, &i)| Some((res.labels[i]?, again.labels[t]?))).collect();
        let (la, lb): (Vec<usize>, Vec<usize>) = both.into_iter().unzip();
        // a run that left fewer than two events in clusters says nothing about agreement
        if la.len() >= 2 {
            ari_sum += sf_core::cluster::adjusted_rand_index(&la, &lb);
            ari_n += 1;
        }
    }
    Ok(Stability { jaccard: (0..k).map(|a| if jac_n[a] > 0 { jac_sum[a] / jac_n[a] as f64 } else { f64::NAN }).collect(), dissolved, ari: if ari_n > 0 { ari_sum / ari_n as f64 } else { f64::NAN }, runs, n: base.len() })
}

/// Mean silhouette of an even subsample of at most `max` clustered events (`x` is `n x d`).
pub fn separation(x: &[f64], d: usize, labels: &[Option<usize>], k: usize, max: usize) -> f64 {
    let idx: Vec<usize> = (0..labels.len()).filter(|&i| labels[i].is_some()).collect();
    if idx.len() < 3 || k < 2 {
        return 0.0;
    }
    let step = (idx.len() / max.max(1)).max(1);
    let pick: Vec<usize> = idx.into_iter().step_by(step).collect();
    let dist = |a: usize, b: usize| (0..d).map(|j| (x[a * d + j] - x[b * d + j]).powi(2)).sum::<f64>().sqrt();
    let (mut total, mut used) = (0.0, 0usize);
    for &i in &pick {
        let own = labels[i].unwrap();
        let (mut sum, mut cnt) = (vec![0.0f64; k], vec![0usize; k]);
        for &j in &pick {
            if j != i {
                let l = labels[j].unwrap();
                sum[l] += dist(i, j);
                cnt[l] += 1;
            }
        }
        if cnt[own] == 0 {
            continue; // alone in its cluster within the subsample: no silhouette
        }
        let a = sum[own] / cnt[own] as f64;
        let b = (0..k).filter(|&c| c != own && cnt[c] > 0).map(|c| sum[c] / cnt[c] as f64).fold(f64::INFINITY, f64::min);
        if b.is_finite() && a.max(b) > 0.0 {
            total += (b - a) / a.max(b);
            used += 1;
        }
    }
    if used == 0 { 0.0 } else { total / used as f64 }
}

/// What a separation value means, in words.
pub fn separation_verdict(s: f64) -> &'static str {
    if s < 0.15 {
        "weak: the events form one continuous cloud, and any method asked for k clusters will still cut it into k pieces"
    } else if s < 0.35 {
        "moderate: some real structure, with overlapping clusters"
    } else {
        "clear: the clusters are distinct groups"
    }
}

/// Mean of each cluster's events, `k x d` (a cluster without events keeps an infinite centre and is never nearest).
fn scaled_means(x: &[f64], d: usize, labels: &[Option<usize>], k: usize) -> Vec<f64> {
    let mut sum = vec![0.0; k * d];
    let mut cnt = vec![0usize; k];
    for (i, l) in labels.iter().enumerate() {
        if let Some(c) = *l {
            cnt[c] += 1;
            for j in 0..d {
                sum[c * d + j] += x[i * d + j];
            }
        }
    }
    (0..k * d).map(|t| if cnt[t / d] > 0 { sum[t] / cnt[t / d] as f64 } else { f64::INFINITY }).collect()
}

pub fn cluster(input: &EmbedInput, req: &ClusterRequest) -> Result<ClusterResult, String> {
    let (n, d) = (input.n(), input.d());
    let scaler = Scaler::fit(&input.feats, n, d, req.scale);
    let x = scaler.transform(&input.feats, n);
    let (mut confidence, mut notes) = (None, Vec::new());
    let mut pac: Vec<(usize, f64)> = Vec::new();
    let (labels, k, model): (Vec<Option<usize>>, usize, Option<ClusterModel>) = match req.method {
        ClusterMethod::FlowSom if req.k == 0 => {
            // the number of metaclusters chosen by consensus clustering of the SOM nodes (lowest PAC)
            let grid = if n >= 2000 { 10 } else { 6 };
            let (fs, ck) = sf_core::cluster::flowsom_auto(&x, n, d, grid, grid, 20, 10, req.seed)?;
            let k = fs.n_clusters;
            let pacs: Vec<String> = ck.ks.iter().zip(&ck.pac).map(|(k, p)| format!("{k}: {p:.3}")).collect();
            pac = ck.ks.iter().copied().zip(ck.pac.iter().copied()).collect();
            notes.push(format!(
                "{k} metaclusters chosen by consensus clustering of the {} SOM nodes (Monti 2003; 100 resamplings of 90% of the nodes, pairs weighted by their events): the lowest proportion of ambiguous pairs, PAC (Şenbabaoğlu 2014); among tied k, more clusters only while each one separates at least 1% more of the pairs. PAC by k: {}. Monti's area rule would stop at {}.",
                grid * grid,
                pacs.join(", "),
                ck.delta_k
            ));
            let low = ck.pac.iter().cloned().fold(f64::INFINITY, f64::min);
            if k == *ck.ks.last().unwrap() {
                notes.push(format!("the lowest PAC is at the top of the range ({k}): no number of clusters stands out, PAC keeps falling as the cloud is cut finer. Treat {k} as a choice, not a finding (a fixed k, or phenograph / leiden, is as defensible)"));
            } else if low > 0.1 {
                notes.push(format!("even the best k leaves {:.0}% of the node pairs ambiguous (PAC above 0.1): the clusters overlap", 100.0 * low));
            }
            (fs.labels.iter().map(|&l| Some(l)).collect(), k, Some(ClusterModel { scaler: scaler.clone(), placer: Placer::FlowSom(fs) }))
        }
        ClusterMethod::FlowSom => {
            let grid = if n >= 2000 { 10 } else { 6 };
            let k = req.k.clamp(2, grid * grid);
            let fs = flowsom(&x, n, d, grid, grid, k, 10, req.seed)?;
            (fs.labels.iter().map(|&l| Some(l)).collect(), k, Some(ClusterModel { scaler: scaler.clone(), placer: Placer::FlowSom(fs) }))
        }
        ClusterMethod::KMeans => {
            let k = req.k.clamp(2, n.max(2));
            let r = kmeans(&x, n, d, k, 5, 100, req.seed)?;
            (r.labels.iter().map(|&l| Some(l)).collect(), k, Some(ClusterModel { scaler: scaler.clone(), placer: Placer::Centroids { centres: r.centers.clone(), k } }))
        }
        ClusterMethod::EMeans => {
            let k = req.k.clamp(2, n.max(2));
            let p = sf_core::emeans::Params { seed: req.seed, ..Default::default() };
            let r = sf_core::emeans::emeans(&x, n, d, k, &p)?;
            notes.push(format!(
                "e-means (Bessa et al. 2026): {} starts of {} passes in batches of {} events, the one with the lowest loss kept and settled with ordinary k-means passes",
                p.starts,
                p.passes,
                sf_core::emeans::recipe(n, d, k, p.passes).0
            ));
            (r.labels.iter().map(|&l| Some(l)).collect(), k, Some(ClusterModel { scaler: scaler.clone(), placer: Placer::Centroids { centres: r.centers, k } }))
        }
        ClusterMethod::FlowMeans => {
            let r = sf_core::flowmeans::flowmeans(&x, n, d, None, None, req.seed)?;
            notes.push(format!("flowMeans (Aghaeepour et al. 2011): {} k-means centres, counted from the peaks of every marker, merged by Mahalanobis distance down to {} (in R: flowMeans with OrthagonalResiduals = FALSE)", r.start, r.k));
            if r.k == 1 {
                notes.push("flowMeans joined everything into one population: the markers show too few peaks for it to tell more apart. Add markers or choose a method where you set the number".into());
            }
            (r.labels.iter().map(|&l| Some(l)).collect(), r.k, None)
        }
        ClusterMethod::SamSpectral => {
            if n > SAMSPECTRAL_MAX_EVENTS {
                return Err(format!("SamSPECTRAL looks through every event once per community: beyond {SAMSPECTRAL_MAX_EVENTS} events ({n} pooled) pool fewer events per sample, or use flowsom"));
            }
            let mut p = sf_core::samspectral::Params { seed: req.seed, ..Default::default() };
            p.sigma = req.sigma.unwrap_or(p.sigma);
            let r = sf_core::samspectral::samspectral(&x, n, d, &p)?;
            let alone = r.labels.iter().filter(|&&l| l == 0).count();
            notes.push(format!(
                "SamSPECTRAL (Zare et al. 2010): {} communities, cut into {} by the eigenvectors of their graph and joined to {} (sigma {}, separation factor {}; every marker scaled 0 to 1 by the method itself); {alone} events ({:.1} %) have no neighbour and are unclustered",
                r.society.centre.len(), r.before_joining, r.clusters, p.sigma, p.separation, 100.0 * alone as f64 / n as f64
            ));
            if alone * 5 > n {
                notes.push(format!("more than a fifth of the events have no neighbour at sigma {}: with many markers cells lie further apart. Use a lower sigma (it reaches further) or fewer markers", p.sigma));
            }
            (r.labels.iter().map(|&l| l.checked_sub(1)).collect(), r.clusters, None)
        }
        ClusterMethod::PhenoGraph => {
            if n > sf_core::nndescent::EXACT_UP_TO {
                notes.push(format!("the 30-nearest-neighbour graph uses {} ({n} events)", sf_core::nndescent::knn_method(n)));
            }
            let r = phenograph(&x, n, d, 30.min(n - 1), 10, 5, req.seed)?;
            (r.labels, r.n_clusters, None)
        }
        ClusterMethod::Leiden => {
            let r = sf_core::leiden::phenograph_leiden(&x, n, d, 30.min(n - 1), 10, sf_core::leiden::Quality::Modularity { resolution: 1.0 }, 5, req.seed)?;
            let small = r.labels.iter().filter(|l| l.is_none()).count();
            notes.push(format!("Leiden on the 30-nearest-neighbour Jaccard graph ({}), modularity {:.3} (best of 5 seeded runs); every community is connected", sf_core::nndescent::knn_method(n), r.quality));
            if small > 0 {
                notes.push(format!("{small} events in communities under 10 events are unclustered"));
            }
            (r.labels, r.n_clusters, None)
        }
        ClusterMethod::Hdbscan => {
            if n > HDBSCAN_MAX_EVENTS {
                return Err(format!("HDBSCAN is exact and slow beyond {HDBSCAN_MAX_EVENTS} events ({n} pooled): pool fewer events per sample, or use flowsom, leiden or flowgrid"));
            }
            let min_size = (n / 200).max(15);
            let p = sf_core::hdbscan::HdbscanParams { min_cluster_size: min_size, ..Default::default() };
            let r = sf_core::hdbscan::hdbscan(&x, n, d, &p)?;
            if r.n_clusters == 0 {
                return Err("HDBSCAN found no cluster: every event is noise at this density".into());
            }
            // number clusters by size, largest = 0, like the other methods
            let mut size = vec![0usize; r.n_clusters];
            for l in r.labels.iter().flatten() {
                size[*l as usize] += 1;
            }
            let mut order: Vec<usize> = (0..r.n_clusters).collect();
            order.sort_by(|a, b| size[*b].cmp(&size[*a]).then(a.cmp(b)));
            let mut rank = vec![0usize; r.n_clusters];
            for (new, &old) in order.iter().enumerate() {
                rank[old] = new;
            }
            let noise = r.labels.iter().filter(|l| l.is_none()).count();
            notes.push(format!("minimum cluster size {min_size} events (0.5% of the pooled events, at least 15), excess-of-mass selection"));
            notes.push(format!("{noise} of {n} events ({:.1} %) are in no dense region (noise) and are unclustered", 100.0 * noise as f64 / n.max(1) as f64));
            // membership strength is not an assignment probability (border events of a sound cluster score low), so it
            // is summarised here rather than shown as the Bayesian mixture's confidence
            let inside: Vec<f64> = r.labels.iter().zip(&r.probabilities).filter(|(l, _)| l.is_some()).map(|(_, p)| *p).collect();
            notes.push(format!("median membership strength of clustered events {:.2} (1 = in the cluster's densest part)", sf_core::stats::median(&inside)));
            (r.labels.iter().map(|l| l.map(|l| rank[l as usize])).collect(), r.n_clusters, None)
        }
        ClusterMethod::XShift => {
            if n > XSHIFT_MAX_EVENTS {
                return Err(format!("X-Shift runs once per K and checks density valleys over every event: beyond {XSHIFT_MAX_EVENTS} events ({n} pooled) pool fewer events per sample, or use flowsom, leiden or flowgrid"));
            }
            // Euclidean on the clustering values (the paper used angular distance on mass cytometry)
            let p = sf_core::xshift::Params { metric: sf_core::xshift::Metric::Euclidean, ..Default::default() };
            let (r, curve) = sf_core::xshift::auto_k(&x, n, d, &XSHIFT_KS, &p)?;
            notes.push(format!(
                "K = {} chosen at the switch point of the cluster counts (K: clusters {}); Euclidean distance on the clustering values (the paper used angular distance on mass cytometry); Z = {} neighbours for a density maximum; {} candidate maxima, {} merged for want of a density valley and {} closer than Mahalanobis 2.0",
                r.k,
                curve.iter().map(|(k, c)| format!("{k}: {c}")).collect::<Vec<_>>().join(", "),
                r.z,
                r.candidates,
                r.merged_valley,
                r.merged_mahalanobis
            ));
            (r.labels.iter().map(|&l| Some(l)).collect(), r.n_clusters, None)
        }
        ClusterMethod::FlowPeaks => {
            if n > FLOWPEAKS_MAX_EVENTS {
                return Err(format!("flowPeaks runs k-means with hundreds of centres and climbs its density from each: beyond {FLOWPEAKS_MAX_EVENTS} events ({n} pooled) pool fewer events per sample, or use flowsom"));
            }
            let p = sf_core::flowpeaks::Params { seed: req.seed, ..Default::default() };
            let r = sf_core::flowpeaks::flowpeaks(&x, n, d, &p)?;
            notes.push(format!(
                "flowPeaks (Ge and Sealfon 2012): k-means with K = {} ({}), a Gaussian mixture density from those clusters (covariances smoothed, h {}, h0 {}), {} density peaks reached from the centres, merged to {} clusters where the density between two peaks is nearly flat (tolerance {})",
                r.k_used,
                if r.k_used == r.k_rule { "the Freedman-Diaconis rule".to_string() } else { format!("the Freedman-Diaconis rule asked for {}, capped", r.k_rule) },
                p.h,
                p.h0,
                r.peaks,
                r.n_clusters,
                p.tol
            ));
            let placer = Placer::Grouped { centres: r.centres.clone(), group: r.group.clone() };
            (r.labels.iter().map(|&l| Some(l)).collect(), r.n_clusters, Some(ClusterModel { scaler: scaler.clone(), placer }))
        }
        ClusterMethod::ImmunoClust => {
            if n > IMMUNOCLUST_MAX_EVENTS {
                return Err(format!("immunoClust refits a t-mixture after every split: beyond {IMMUNOCLUST_MAX_EVENTS} events ({n} pooled) pool fewer events per sample, or use flowsom"));
            }
            // immunoClust fits its own asinh scale on the data values: undo the pooled transform; scatter stays linear
            let tf = input.request.transform;
            let raw: Vec<f64> = input.feats.iter().map(|&v| tf.invert(v)).collect();
            let fluor: Vec<bool> = input.request.features.iter().map(|c| immunoclust_transformable(c)).collect();
            let a0 = match tf {
                FeatureTransform::Arcsinh(c) => 1.0 / c,
                _ => 0.01,
            };
            let p = sf_core::immunoclust::CellParams { a0, seed: req.seed, ..Default::default() };
            let r = sf_core::immunoclust::cell_cluster(&raw, n, d, &fluor, &p)?;
            let scales: Vec<String> = input.request.features.iter().zip(&r.a).map(|(c, a)| if *a > 0.0 { format!("{c} cofactor {:.0}", 1.0 / a) } else { format!("{c} linear") }).collect();
            notes.push(format!(
                "immunoClust's cell-event stage (after Sörensen et al. 2015): a mixture of t distributions (nu {}) grown from one cluster by splitting while the ICL (bias {}) improved: {} clusters; asinh fitted per channel, as a cofactor 1/a ({}){}",
                p.nu,
                p.bias,
                r.history.iter().map(|(k, _)| k.to_string()).collect::<Vec<_>>().join(" -> "),
                scales.join(", "),
                if r.removed_small > 0 { format!("; {} cluster(s) under {} events removed", r.removed_small, p.min_events) } else { String::new() }
            ));
            if req.scale != Scale::None {
                notes.push("the scale setting does not apply: immunoClust clusters on its own fitted asinh scale".into());
            }
            (r.labels.iter().map(|&l| Some(l)).collect(), r.n_clusters, None)
        }
        ClusterMethod::TMix => {
            if n > TMIX_MAX_EVENTS {
                return Err(format!("the t mixture refits every event in every round: beyond {TMIX_MAX_EVENTS} events ({n} pooled) pool fewer events per sample, or use flowsom"));
            }
            // the values are already on the pool's scale, so the paper's Box-Cox step (which cannot take a 0) is left out
            let o = sf_core::tmix::TmixOptions { transform: sf_core::tmix::Transform::None, seed: req.seed, ..Default::default() };
            let r = sf_core::tmix::tmix(&x, n, d, req.k.max(1), &o)?;
            let out = r.outliers.iter().filter(|o| **o).count();
            notes.push(format!("t mixture (Lo, Brinkman & Gottardo 2008) with {} clusters on the pooled values, {} degrees of freedom, start {} of 10{}; {} events ({:.1} %) lie outside the 90 % region of their cluster; BIC {:.0} (compare runs with other k on the same events: larger is better)", r.k, r.nu, r.start_used, r.start_subsample.map_or(String::new(), |m| format!(" (starts tried on {m} events)")), out, 100.0 * out as f64 / n.max(1) as f64, r.bic));
            if !r.converged {
                notes.push(format!("the fit did not converge in {} iterations", r.iterations));
            }
            let k = r.k;
            confidence = Some((0..n).map(|i| r.membership[i * k..(i + 1) * k].iter().copied().fold(0.0, f64::max)).collect());
            (r.labels.iter().map(|&l| Some(l)).collect(), k, None)
        }
        ClusterMethod::Bayesian => {
            // the old engine's model (2k components, reg_covar 1e-4); five k-means starts, the best lower bound kept
            let p = sf_core::bgmm::BgmmParams { n_init: 5, ..sf_core::bgmm::BgmmParams::engine(req.k.max(1), n, req.seed) };
            let r = sf_core::bgmm::bayesian_gmm(&x, n, d, &p)?;
            notes.push(format!("{} of {} offered components hold events; the rest got no weight", r.n_clusters, p.n_components));
            if !r.converged {
                notes.push(format!("the fit did not converge in {} iterations", p.max_iter));
            }
            confidence = Some(r.confidence);
            let labels: Vec<Option<usize>> = r.labels.iter().map(|&l| Some(l)).collect();
            let centres = scaled_means(&x, d, &labels, r.n_clusters);
            (labels, r.n_clusters, Some(ClusterModel { scaler: scaler.clone(), placer: Placer::Centroids { centres, k: r.n_clusters } }))
        }
        ClusterMethod::FlowGrid => {
            // on the first 5 principal components, as the old engine and the FlowGrid authors do
            let c = 5.min(d);
            let proj = sf_core::flowgrid::pca_project(&x, n, d, c)?;
            let r = sf_core::flowgrid::flowgrid(&proj, n, c, &sf_core::flowgrid::FlowGridParams::default())?;
            let noise = r.labels.iter().filter(|l| l.is_none()).count();
            notes.push(format!("{} of {} events ({:.1} %) are in no dense region (noise) and are unclustered", noise, n, 100.0 * noise as f64 / n.max(1) as f64));
            if r.n_clusters == 0 {
                return Err("FlowGrid found no dense region: every event is noise".into());
            }
            (r.labels, r.n_clusters, None)
        }
    };
    // graph and density methods place new events by a vote of their nearest pooled events
    let model = model.or_else(|| {
        let m = n.min(KNN_REFERENCE_MAX);
        let keep: Vec<usize> = (0..m).map(|t| t * n / m).collect();
        Some(ClusterModel { scaler: scaler.clone(), placer: Placer::Knn { points: keep.iter().flat_map(|&i| x[i * d..(i + 1) * d].iter().copied()).collect(), labels: keep.iter().map(|&i| labels[i]).collect(), k: 15 } })
    });
    let mut counts = vec![0usize; k];
    for l in labels.iter().flatten() {
        counts[*l] += 1;
    }
    let (okf, okl): (Vec<usize>, Vec<usize>) = labels.iter().enumerate().filter_map(|(i, l)| l.map(|l| (i, l))).unzip();
    let flat: Vec<f64> = okf.iter().flat_map(|&i| input.feats[i * d..(i + 1) * d].to_vec()).collect();
    let medians = discovery::cluster_medians(&flat, okf.len(), d, &okl, k);
    let separation = separation(&x, d, &labels, k, 1500);
    Ok(ClusterResult { labels: Arc::new(labels), n_clusters: k, counts, medians, requested: req.method, actual: req.method, model, separation, confidence, notes, request: req.clone(), pac })
}

/// Whether immunoClust fits an asinh scale for a channel (fluorescence) or leaves it linear (scatter, time).
pub fn immunoclust_transformable(channel: &str) -> bool {
    let u = sf_core::paramclass::upper_name(channel);
    !u.contains("FSC") && !u.contains("SSC") && !u.contains("TIME")
}

// ---- clusters between groups ------------------------------------------------------------------------

/// One cluster's share of each sample's pooled events, by group, with a test between the groups.
#[derive(Debug, Clone, PartialEq)]
pub struct GroupRow {
    pub cluster: usize,
    /// For each group: the percentage in every one of its pooled samples.
    pub percents: Vec<Vec<f64>>,
    /// Two-sided p (Mann-Whitney for two groups, Kruskal-Wallis for more), and the same multiplied by the number
    /// of clusters tested (Bonferroni, capped at 1). `None` when a group has fewer than two samples.
    pub p: Option<f64>,
    pub p_adjusted: Option<f64>,
}

/// Compare how common each cluster is between the sample groups. A sample's value is the percentage of ITS pooled
/// events that fell in the cluster, so every sample counts once whatever its size. Groups without a pooled sample
/// are left out. Returns the group names and one row per cluster.
pub fn clusters_by_group(session: &Session, input: &EmbedInput, res: &ClusterResult) -> (Vec<String>, Vec<GroupRow>) {
    clusters_by_group_in(session, input, res, None)
}

/// The sample groups a by-group test compares, each with its pooled members, and the groups left out with why
/// (ALTRA-26: tests across overlapping groups counted samples twice and their p values were not valid).
/// `chosen`: the groups the user or agent named (checked with [`check_test_groups`]); otherwise every group with a
/// pooled sample that shares none with a group before it.
pub fn tested_groups(session: &Session, pooled: &dyn Fn(usize) -> bool, chosen: Option<&[String]>) -> (Vec<(String, Vec<usize>)>, Vec<String>) {
    let all: Vec<(String, Vec<usize>)> = session.groups.iter().map(|g| (g.name.clone(), session.member_indices(&g.name).into_iter().filter(|&s| pooled(s)).collect::<Vec<_>>())).filter(|(_, m)| !m.is_empty()).collect();
    let mut keep: Vec<(String, Vec<usize>)> = Vec::new();
    let mut left = Vec::new();
    for g in all {
        if let Some(c) = chosen {
            if !c.contains(&g.0) {
                continue;
            }
        }
        match keep.iter().find(|k| k.1.iter().any(|s| g.1.contains(s))) {
            Some(k) => left.push(format!("{} (shares samples with {})", g.0, k.0)),
            None => keep.push(g),
        }
    }
    (keep, left)
}

/// The named groups exist and share no pooled sample.
pub fn check_test_groups(session: &Session, pooled: &dyn Fn(usize) -> bool, names: &[String]) -> Result<(), String> {
    if names.len() < 2 {
        return Err("name two or more sample groups to compare".into());
    }
    for n in names {
        if session.group(n).is_none() {
            return Err(format!("no sample group '{n}'; groups: {}", session.groups.iter().map(|g| g.name.clone()).collect::<Vec<_>>().join(", ")));
        }
    }
    for (i, a) in names.iter().enumerate() {
        for b in &names[i + 1..] {
            let mb = session.member_indices(b);
            if let Some(s) = session.member_indices(a).into_iter().find(|s| pooled(*s) && mb.contains(s)) {
                return Err(format!("sample {} is in both '{a}' and '{b}': a sample counted in two groups makes the test invalid; name groups that share no pooled sample", session.sample(s).name));
            }
        }
    }
    Ok(())
}

/// [`clusters_by_group`] on the groups [`tested_groups`] picks.
pub fn clusters_by_group_in(session: &Session, input: &EmbedInput, res: &ClusterResult, chosen: Option<&[String]>) -> (Vec<String>, Vec<GroupRow>) {
    let k = res.n_clusters;
    // per sample: pooled events, and how many in each cluster
    let mut total: BTreeMap<usize, f64> = BTreeMap::new();
    let mut inside: BTreeMap<usize, Vec<f64>> = BTreeMap::new();
    for (i, &(s, _)) in input.rows.iter().enumerate() {
        *total.entry(s).or_default() += 1.0;
        if let Some(c) = res.labels[i] {
            inside.entry(s).or_insert_with(|| vec![0.0; k])[c] += 1.0;
        }
    }
    let (groups, _) = tested_groups(session, &|s| total.contains_key(&s), chosen);
    let names: Vec<String> = groups.iter().map(|g| g.0.clone()).collect();
    let testable = groups.len() >= 2 && groups.iter().all(|g| g.1.len() >= 2);
    let rows = (0..k)
        .map(|c| {
            let percents: Vec<Vec<f64>> = groups.iter().map(|(_, m)| m.iter().map(|s| 100.0 * inside.get(s).map_or(0.0, |v| v[c]) / total[s]).collect()).collect();
            let p = if !testable {
                None
            } else if groups.len() == 2 {
                sf_core::htest::mann_whitney_u(&percents[0], &percents[1]).ok().map(|t| t.p)
            } else {
                let refs: Vec<&[f64]> = percents.iter().map(|v| v.as_slice()).collect();
                sf_core::htest::kruskal_wallis(&refs).ok().map(|t| t.p)
            };
            GroupRow { cluster: c, percents, p, p_adjusted: p.map(|p| (p * k as f64).min(1.0)) }
        })
        .collect();
    (names, rows)
}

/// Backgating onto the map: every pooled event's DEEPEST gated population in its own sample's tree (by population
/// path, so "Lymphocytes ▸ CD3+" is one population across samples), `None` for an event in no gate. Returns the
/// population names (paths joined with " ▸ ") and one label per pooled event.
pub fn population_labels(session: &mut Session, input: &EmbedInput) -> Result<(Vec<String>, Vec<Option<usize>>), String> {
    let n = input.n();
    let mut names: Vec<String> = Vec::new();
    let mut label: Vec<Option<usize>> = vec![None; n];
    let mut depth = vec![0usize; n];
    for &s in &input.request.samples {
        let mine: Vec<usize> = (0..n).filter(|&i| input.rows[i].0 == s).collect();
        if mine.is_empty() {
            continue;
        }
        let tree = session.tree(s).clone();
        let nodes = tree.self_and_descendants(GateTree::ROOT).map_err(|e| e.to_string())?;
        let ev = session.evaluation(s)?;
        for node in nodes.into_iter().filter(|&k| k != GateTree::ROOT) {
            let Ok(path) = tree.path(node) else { continue };
            let Some(mask) = ev.masks.get(node).and_then(|m| m.as_ref()) else { continue };
            let d = path.len();
            let name = path.join(" ▸ ");
            let mut idx = None;
            for &i in &mine {
                if d > depth[i] && mask.get(input.rows[i].1 as usize) {
                    let k = *idx.get_or_insert_with(|| match names.iter().position(|x| *x == name) {
                        Some(k) => k,
                        None => {
                            names.push(name.clone());
                            names.len() - 1
                        }
                    });
                    label[i] = Some(k);
                    depth[i] = d;
                }
            }
        }
    }
    Ok((names, label))
}

/// A sample needs at least this many pooled events in a cluster before its median there is used: a median of two
/// or three cells is noise, not a marker level.
pub const MIN_EVENTS_FOR_MEDIAN: usize = 10;

/// One marker in one cluster: each sample's median fluorescence there, by group, with a test between the groups.
#[derive(Debug, Clone, PartialEq)]
pub struct MarkerRow {
    pub cluster: usize,
    /// Index into the pooled features.
    pub marker: usize,
    /// For each group: the median (raw channel units, i.e. MFI) of every sample with enough events in the cluster.
    pub medians: Vec<Vec<f64>>,
    /// For each group: samples left out because they had fewer than [`MIN_EVENTS_FOR_MEDIAN`] events in the cluster.
    pub too_few: Vec<usize>,
    /// Two-sided p (Mann-Whitney for two groups, Kruskal-Wallis for more) and the same multiplied by the number of
    /// cluster x marker rows that were tested (Bonferroni, capped at 1). `None` when a group has fewer than two
    /// samples with enough events.
    pub p: Option<f64>,
    pub p_adjusted: Option<f64>,
}

/// Compare marker LEVELS inside each cluster between the sample groups (what a change of phenotype looks like
/// when the cluster's size stays the same). A sample's value is the median of the marker over its own pooled events
/// in the cluster, in raw channel units, so every sample counts once. Returns the group names and one row per
/// cluster x marker, clusters in order.
pub fn markers_by_group(session: &Session, input: &EmbedInput, res: &ClusterResult) -> (Vec<String>, Vec<MarkerRow>) {
    markers_by_group_in(session, input, res, None)
}

/// [`markers_by_group`] on the groups [`tested_groups`] picks.
pub fn markers_by_group_in(session: &Session, input: &EmbedInput, res: &ClusterResult, chosen: Option<&[String]>) -> (Vec<String>, Vec<MarkerRow>) {
    let (k, d) = (res.n_clusters, input.d());
    // raw values per (sample, cluster), one vector per marker
    let mut vals: BTreeMap<(usize, usize), Vec<Vec<f64>>> = BTreeMap::new();
    let mut samples = std::collections::BTreeSet::new();
    let cols: BTreeMap<usize, Vec<Option<usize>>> = input
        .request
        .samples
        .iter()
        .map(|&s| (s, input.request.features.iter().map(|f| session.sample(s).channel_index(f)).collect()))
        .collect();
    for (i, &(s, r)) in input.rows.iter().enumerate() {
        samples.insert(s);
        let Some(c) = res.labels[i] else { continue };
        let smp = session.sample(s);
        let nch = smp.channels.len();
        let e = vals.entry((s, c)).or_insert_with(|| vec![Vec::new(); d]);
        for (j, col) in cols[&s].iter().enumerate() {
            if let Some(col) = col {
                let v = smp.events[r as usize * nch + col] as f64;
                if v.is_finite() {
                    e[j].push(v);
                }
            }
        }
    }
    let (groups, _) = tested_groups(session, &|s| samples.contains(&s), chosen);
    let names: Vec<String> = groups.iter().map(|g| g.0.clone()).collect();
    let mut rows: Vec<MarkerRow> = Vec::with_capacity(k * d);
    for c in 0..k {
        for j in 0..d {
            let mut medians = Vec::with_capacity(groups.len());
            let mut too_few = Vec::with_capacity(groups.len());
            for (_, members) in &groups {
                let (mut m, mut few) = (Vec::new(), 0usize);
                for s in members {
                    match vals.get(&(*s, c)).map(|v| &v[j]) {
                        Some(v) if v.len() >= MIN_EVENTS_FOR_MEDIAN => m.push(sf_core::stats::median(v)),
                        _ => few += 1,
                    }
                }
                medians.push(m);
                too_few.push(few);
            }
            let testable = groups.len() >= 2 && medians.iter().all(|m| m.len() >= 2);
            let p = if !testable {
                None
            } else if groups.len() == 2 {
                sf_core::htest::mann_whitney_u(&medians[0], &medians[1]).ok().map(|t| t.p)
            } else {
                let refs: Vec<&[f64]> = medians.iter().map(|v| v.as_slice()).collect();
                sf_core::htest::kruskal_wallis(&refs).ok().map(|t| t.p)
            };
            rows.push(MarkerRow { cluster: c, marker: j, medians, too_few, p, p_adjusted: None });
        }
    }
    let tested = rows.iter().filter(|r| r.p.is_some()).count();
    for r in &mut rows {
        r.p_adjusted = r.p.map(|p| (p * tested as f64).min(1.0));
    }
    (names, rows)
}

// ---- naming and rules -------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameMethod {
    /// Positive when a cluster's median is above the average cluster (no thresholds needed).
    ZScore,
    OtsuEvents,
    GlobalMedian,
    /// Positive when the cluster median exceeds the per-marker threshold the user set.
    Threshold,
}

impl NameMethod {
    pub const ALL: [NameMethod; 4] = [NameMethod::ZScore, NameMethod::OtsuEvents, NameMethod::GlobalMedian, NameMethod::Threshold];
    pub fn label(self) -> &'static str {
        match self {
            NameMethod::ZScore => "Relative to other clusters (z-score)",
            NameMethod::OtsuEvents => "Otsu split of each marker",
            NameMethod::GlobalMedian => "Above the marker's median",
            NameMethod::Threshold => "My marker thresholds",
        }
    }
}

/// Per-marker default threshold: Otsu on the pooled events.
pub fn default_thresholds(input: &EmbedInput) -> BTreeMap<String, f64> {
    input.request.features.iter().enumerate().map(|(j, f)| (f.clone(), sf_core::stats::otsu(&input.column(j)))).collect()
}

/// Name every cluster from its marker medians. `tag_of` maps a channel to its marker name.
pub fn name_clusters(input: &EmbedInput, res: &ClusterResult, how: NameMethod, thresholds: &BTreeMap<String, f64>, rules: &[Rule], tag_of: &dyn Fn(&str) -> Option<String>) -> Vec<String> {
    let (d, k) = (input.d(), res.n_clusters);
    let feats = &input.request.features;
    let all_med: Vec<Vec<f64>> = (0..k).map(|c| res.medians[c * d..(c + 1) * d].to_vec()).collect();
    let (method, cuts): (discovery::CallMethod, Option<Vec<f64>>) = match how {
        NameMethod::ZScore => (discovery::CallMethod::ZScore, None),
        NameMethod::OtsuEvents => (discovery::CallMethod::OtsuEvents, Some((0..d).map(|j| sf_core::stats::otsu(&input.column(j))).collect())),
        NameMethod::GlobalMedian => (discovery::CallMethod::GlobalMedian, Some((0..d).map(|j| sf_core::stats::median(&input.column(j))).collect())),
        // a marker with no threshold set can never be called positive
        NameMethod::Threshold => (discovery::CallMethod::Threshold, Some(feats.iter().map(|f| thresholds.get(f).copied().unwrap_or(f64::INFINITY)).collect())),
    };
    // with "My marker thresholds" a clause on a marker that has no threshold is never met, whatever its sign: an
    // unset threshold read as "everything is negative" and named every cluster "IgD- CD27-" (ALTRA-35)
    let rules: Vec<Rule> = match how {
        NameMethod::Threshold => rules.iter().filter(|r| rule_has_thresholds(r, thresholds)).cloned().collect(),
        _ => rules.to_vec(),
    };
    let calls: Vec<Vec<(String, bool)>> = (0..k).map(|c| discovery::relative_calls(feats, &all_med[c], &all_med, cuts.as_deref(), method)).collect();
    // how far each cluster's median sits from the other clusters', per marker (SDs between clusters)
    let z: Vec<Vec<f64>> = {
        let (mean, sd): (Vec<f64>, Vec<f64>) = (0..d)
            .map(|j| {
                let m = all_med.iter().map(|r| r[j]).sum::<f64>() / k.max(1) as f64;
                let v = all_med.iter().map(|r| (r[j] - m) * (r[j] - m)).sum::<f64>() / k.max(1) as f64;
                (m, v.sqrt())
            })
            .unzip();
        (0..k).map(|c| (0..d).map(|j| if sd[j] > 0.0 { (all_med[c][j] - mean[j]) / sd[j] } else { 0.0 }).collect()).collect()
    };
    // a marker can be named only where the method can call it: with "My marker thresholds", only markers with one
    let nameable: Vec<bool> = (0..d).map(|j| cuts.as_ref().map_or(true, |c| c[j].is_finite())).collect();
    // "CD21lo" for a marker called positive but far below the other clusters, else + or - as called
    let tag = |c: usize, j: usize| -> String {
        let t = tag_of(&feats[j]).unwrap_or_else(|| feats[j].clone());
        let pos = calls[c][j].1;
        if pos && z[c][j] <= -1.0 { format!("{t}lo") } else if pos { format!("{t}+") } else { format!("{t}-") }
    };
    // the few markers that most set a cluster apart, positive and negative (ALTRA-27: "Ambiguous (5)", and a
    // cluster defined by CD21 far below the rest went unnamed)
    let describe = |c: usize| -> Option<String> {
        let mut js: Vec<usize> = (0..d).filter(|&j| nameable[j] && z[c][j].abs() >= 1.0).collect();
        js.sort_by(|&a, &b| z[c][b].abs().total_cmp(&z[c][a].abs()));
        js.truncate(3);
        (!js.is_empty()).then(|| js.iter().map(|&j| tag(c, j)).collect::<Vec<_>>().join(" "))
    };
    let mut names: Vec<String> = (0..k)
        .map(|c| {
            let n = discovery::name_cluster(&calls[c], &rules, tag_of, "");
            if n.is_empty() || n.starts_with("Ambiguous (") {
                describe(c).unwrap_or_else(|| if n.is_empty() { format!("Cluster {}", c + 1) } else { n })
            } else {
                n
            }
        })
        .collect();
    // clusters sharing a name are told apart by the marker that differs most between them ("IgG memory CD73+",
    // "IgG memory CD45RB-"), not by "(2)" (FR-11, ALTRA-33); a number only when no marker tells them apart
    for _round in 0..2 {
        let mut by_name: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (c, n) in names.iter().enumerate() {
            by_name.entry(n.clone()).or_default().push(c);
        }
        for (_, set) in by_name.into_iter().filter(|(_, v)| v.len() > 1) {
            for &c in &set {
                let others: Vec<usize> = set.iter().copied().filter(|&o| o != c).collect();
                // the marker on which this cluster stands furthest from the others of its name, not already in the name
                let best = (0..d)
                    .filter(|&j| nameable[j] && !names[c].split(' ').any(|w| w.starts_with(&tag_of(&feats[j]).unwrap_or_else(|| feats[j].clone()))))
                    .map(|j| (j, others.iter().map(|&o| (z[c][j] - z[o][j]).abs()).fold(f64::INFINITY, f64::min)))
                    .filter(|(_, gap)| *gap >= 0.5)
                    .max_by(|a, b| a.1.total_cmp(&b.1));
                if let Some((j, _)) = best {
                    let others_mean = others.iter().map(|&o| z[o][j]).sum::<f64>() / others.len() as f64;
                    let t = tag_of(&feats[j]).unwrap_or_else(|| feats[j].clone());
                    // + / - as called when the call differs within the set, else hi / lo against the others
                    let word = if others.iter().any(|&o| calls[o][j].1 != calls[c][j].1) { tag(c, j) } else if z[c][j] > others_mean { format!("{t}hi") } else { format!("{t}lo") };
                    names[c] = format!("{} {word}", names[c]);
                }
            }
        }
    }
    unique_names(names)
}

/// Every marker a rule's clauses name has a finite threshold.
pub fn rule_has_thresholds(r: &Rule, thresholds: &BTreeMap<String, f64>) -> bool {
    r.clauses.iter().all(|c| thresholds.get(&c.channel).map_or(false, |t| t.is_finite()))
}

/// Make repeated names distinct ("Eosinophils", "Eosinophils (2)"): two clusters of one name become two populations
/// that could not both exist under one parent, and a reader cannot tell them apart in a table.
pub fn unique_names(names: Vec<String>) -> Vec<String> {
    let mut seen: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    names
        .into_iter()
        .map(|n| {
            let k = seen.entry(n.clone()).or_insert(0);
            *k += 1;
            if *k == 1 { n } else { format!("{n} ({k})") }
        })
        .collect()
}

/// Which pooled events satisfy each rule (thresholds in transformed space).
pub fn rule_membership(input: &EmbedInput, rules: &[Rule], thresholds: &BTreeMap<String, f64>) -> Vec<Vec<bool>> {
    rules.iter().map(|r| discovery::evaluate(&input.feats, input.n(), &input.request.features, r, thresholds)).collect()
}

// ---- approval into populations ----------------------------------------------------------------------

/// Which events an approved population covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// Only the pooled (downsampled) events that were embedded.
    Embedded,
    /// Every event of each sample (FlowSOM clusters via the trained map; rules directly from the thresholds).
    FullFile,
}

pub(crate) fn feature_matrix(session: &Session, sample: usize, features: &[String], tf: FeatureTransform) -> Result<Vec<f64>, String> {
    let s = session.sample(sample);
    let cols: Vec<usize> = features.iter().map(|f| s.channel_index(f).ok_or_else(|| format!("{}: channel '{f}' is not in this sample", s.name))).collect::<Result<_, _>>()?;
    let d = s.channels.len();
    Ok((0..s.n_events).flat_map(|r| cols.iter().map(move |&c| (r, c))).map(|(r, c)| tf.apply(s.events[r * d + c] as f64)).collect())
}

/// Row sets per sample for each selected group, grouped for [`Session::add_index_populations`].
#[derive(Debug, Clone)]
pub struct Approval {
    pub populations: usize,
    pub samples: usize,
    /// The populations' names in the gating tree, in the order of `which`; a name a drawn gate holds is numbered.
    pub names: Vec<String>,
    /// For each of `names`: the name asked for, the name in the tree, and where it is.
    pub made: Vec<(String, String, Vec<(usize, NodeId)>)>,
}

/// The name an approved population gets: its own, or numbered when some sample has a DRAWN gate of that name there
/// (approving never replaces a gate the user drew). The same in every sample.
pub fn free_name(session: &Session, places: &[(usize, sf_gating::NodeId)], name: &str) -> String {
    let drawn = |n: &str| {
        places.iter().any(|&(s, parent)| {
            let t = session.tree(s);
            t.children(parent).is_ok_and(|k| k.iter().any(|&c| t.name(c).ok() == Some(n) && !matches!(t.kind(c), Ok(sf_gating::NodeKind::Gate(g)) if matches!(g.kind, sf_gating::GateKind::Indexed(_)))))
        })
    };
    if !drawn(name) {
        return name.to_string();
    }
    (2..).map(|i| format!("{name} ({i})")).find(|n| !drawn(n)).unwrap()
}

/// The events of one file that belong to the population a map was made of, copied out so that they can be placed on
/// another thread.
pub struct ToPlace {
    rows: Vec<u32>,
    raw: Vec<f32>,
    d: usize,
    tf: FeatureTransform,
}

/// Those events, each with its cluster (`None`: in no cluster).
#[derive(Debug, Clone, PartialEq)]
pub struct PlacedEvents {
    pub rows: Vec<u32>,
    pub labels: Vec<Option<usize>>,
}

/// The rows of a file in the population the map was made of (`None` = all).
fn member_rows(session: &Session, sample: usize, member: &Option<Vec<bool>>) -> Vec<u32> {
    (0..session.sample(sample).n_events).filter(|&r| member.as_ref().is_none_or(|m| m.get(r) == Some(&true))).map(|r| r as u32).collect()
}

pub fn to_place(session: &mut Session, sample: usize, req: &EmbedRequest) -> Result<ToPlace, String> {
    let member = pooled_parent(session, sample, &req.restrict)?.1;
    let rows = member_rows(session, sample, &member);
    let s = session.sample(sample);
    let cols: Vec<usize> = req.features.iter().map(|f| s.channel_index(f).ok_or_else(|| format!("{}: channel '{f}' is not in this sample", s.name))).collect::<Result<_, _>>()?;
    let nch = s.channels.len();
    let mut raw = Vec::with_capacity(rows.len() * cols.len());
    rows.iter().for_each(|&r| raw.extend(cols.iter().map(|&c| s.events[r as usize * nch + c])));
    Ok(ToPlace { rows, raw, d: cols.len(), tf: req.transform })
}

impl ToPlace {
    pub fn place(self, model: &ClusterModel) -> Result<PlacedEvents, String> {
        let n = self.rows.len();
        debug_assert_eq!(self.raw.len(), n * self.d);
        let x: Vec<f64> = self.raw.iter().map(|&v| self.tf.apply(v as f64)).collect();
        Ok(PlacedEvents { labels: model.predict(&x, n)?, rows: self.rows })
    }
}

/// Approve clusters (`which[c]` selects) as populations named `names[c]` in every pooled sample, under the population
/// the events were pooled from. Clusters of one name become ONE population.
pub fn approve_clusters(session: &mut Session, input: &EmbedInput, res: &ClusterResult, names: &[String], which: &[bool], scope: Scope) -> Result<Approval, String> {
    approve_placed(session, input, res, names, which, scope, &[])
}

/// The same with the whole files placed already (by sample). A file that is not among them, or whose population has
/// other events by now, is placed here.
pub fn approve_placed(session: &mut Session, input: &EmbedInput, res: &ClusterResult, names: &[String], which: &[bool], scope: Scope, placed: &[(usize, Arc<PlacedEvents>)]) -> Result<Approval, String> {
    if scope == Scope::FullFile && res.model.is_none() {
        return Err(format!("{} cannot place new events; use the embedded events, or cluster with FlowSOM", res.actual.label()));
    }
    if res.labels.len() != input.n() {
        return Err("the clusters belong to other pooled events; cluster again".into());
    }
    // every sample's populations are worked out first (a failure there changes nothing), then placed all or none
    let mut plan: Vec<(usize, sf_gating::NodeId, Vec<(String, Vec<u32>)>)> = Vec::new();
    for &si in &input.request.samples {
        let mut groups: Vec<(String, Vec<u32>)> = Vec::new();
        // whole files: only the events of the population the map was made of are labelled (debris, doublets or
        // CD45- events outside it would otherwise be put in their nearest cluster)
        let (parent, member) = match pooled_parent(session, si, &input.request.restrict) {
            Ok(p) => p,
            // a sample without that population gave no events to the map: it has nothing to approve
            Err(_) if !input.rows.iter().any(|r| r.0 == si) => continue,
            Err(e) => return Err(e),
        };
        match scope {
            Scope::Embedded => {
                let mut per: BTreeMap<usize, Vec<u32>> = BTreeMap::new();
                for (i, &(s, r)) in input.rows.iter().enumerate() {
                    if s != si {
                        continue;
                    }
                    if let Some(c) = res.labels[i] {
                        if which.get(c).copied().unwrap_or(false) {
                            per.entry(c).or_default().push(r);
                        }
                    }
                }
                for (c, rows) in per {
                    groups.push((names[c].clone(), rows));
                }
            }
            Scope::FullFile => {
                let model = res.model.as_ref().unwrap();
                let rows = member_rows(session, si, &member);
                let p = match placed.iter().find(|p| p.0 == si && p.1.rows == rows) {
                    Some(p) => p.1.clone(),
                    None => Arc::new(to_place(session, si, &input.request)?.place(model)?),
                };
                let mut per: BTreeMap<usize, Vec<u32>> = BTreeMap::new();
                for (&r, l) in p.rows.iter().zip(&p.labels) {
                    if let Some(c) = l.filter(|&c| which.get(c) == Some(&true)) {
                        per.entry(c).or_default().push(r);
                    }
                }
                for (c, rows) in per {
                    groups.push((names[c].clone(), rows));
                }
            }
        }
        if groups.is_empty() {
            continue;
        }
        // one name, one population: the user (or an agent) merges clusters by giving them the same name
        let mut merged: Vec<(String, Vec<u32>)> = Vec::new();
        for (name, rows) in groups {
            match merged.iter_mut().find(|m| m.0 == name) {
                Some(m) => m.1.extend(rows),
                None => merged.push((name, rows)),
            }
        }
        merged.iter_mut().for_each(|m| m.1.sort_unstable());
        plan.push((si, parent, merged));
    }
    if plan.is_empty() {
        return Err("no events fall in the selected clusters".into());
    }
    let mut order: Vec<&String> = Vec::new();
    (0..res.n_clusters).filter(|&c| which.get(c).copied().unwrap_or(false)).for_each(|c| if !order.contains(&&names[c]) { order.push(&names[c]) });
    place_all(session, plan, &order, if scope == Scope::FullFile { "cluster: whole files" } else { "cluster: map events" })
}

/// Place each sample's index populations under its root, all or none: a sample that refuses takes back the samples
/// placed before it.
/// Where approved populations go in a sample: under the population the events were pooled from (Singlets ▸
/// Leukocytes), so "% of parent" is of the cells the map was made of, and the rows of that population (`None` = all
/// events, when the pooling was not restricted).
pub fn pooled_parent(session: &mut Session, sample: usize, restrict: &[String]) -> Result<(sf_gating::NodeId, Option<Vec<bool>>), String> {
    if restrict.is_empty() {
        return Ok((GateTree::ROOT, None));
    }
    let refs: Vec<&str> = restrict.iter().map(String::as_str).collect();
    let node = session.tree(sample).find(&refs).ok_or_else(|| format!("{}: has no population {}", session.sample(sample).name, restrict.join(" ▸ ")))?;
    let mut member = vec![false; session.sample(sample).n_events];
    for r in session.population_rows(sample, node)? {
        if let Some(m) = member.get_mut(r) {
            *m = true;
        }
    }
    Ok((node, Some(member)))
}

fn place_all(session: &mut Session, plan: Vec<(usize, sf_gating::NodeId, Vec<(String, Vec<u32>)>)>, order: &[&String], made: &str) -> Result<Approval, String> {
    let places: Vec<(usize, sf_gating::NodeId)> = plan.iter().map(|p| (p.0, p.1)).collect();
    let as_named: BTreeMap<String, String> = order.iter().map(|n| (n.to_string(), free_name(session, &places, n))).collect();
    // one action: one Undo takes the populations back in every sample
    session.as_one_step(|session| {
        let (mut pops, mut done) = (0, Vec::new());
        let mut made_of: Vec<(String, String, Vec<(usize, NodeId)>)> = order.iter().map(|n| (n.to_string(), as_named[*n].clone(), vec![])).collect();
        for (si, parent, mut groups) in plan {
            groups.iter_mut().for_each(|g| if let Some(n) = as_named.get(&g.0) { g.0 = n.clone() });
            let given: Vec<String> = groups.iter().map(|g| g.0.clone()).collect();
            match session.add_index_populations(si, parent, groups) {
                Err(e) => {
                    session.roll_back(&done);
                    return Err(format!("{}: {e}. Nothing was added to any sample.", session.sample(si).name));
                }
                Ok(ids) => {
                    pops += ids.len();
                    for (n, name) in ids.into_iter().zip(given) {
                        session.set_node_made(si, n, Some(made.into()));
                        if let Some(m) = made_of.iter_mut().find(|m| m.1 == name) {
                            m.2.push((si, n));
                        }
                    }
                }
            }
            done.push(si);
        }
        Ok(Approval { populations: pops, samples: done.len(), names: order.iter().map(|n| as_named[*n].clone()).collect(), made: made_of })
    })
}

/// Approve rules as populations. `FullFile` evaluates the rule on every event of each sample.
pub fn approve_rules(session: &mut Session, input: &EmbedInput, rules: &[Rule], which: &[bool], thresholds: &BTreeMap<String, f64>, scope: Scope) -> Result<Approval, String> {
    let d = input.d();
    let member = rule_membership(input, rules, thresholds);
    let mut plan: Vec<(usize, sf_gating::NodeId, Vec<(String, Vec<u32>)>)> = Vec::new();
    for &si in &input.request.samples {
        let mut groups: Vec<(String, Vec<u32>)> = Vec::new();
        let (parent, in_pop) = pooled_parent(session, si, &input.request.restrict)?;
        let inside = |r: usize| in_pop.as_ref().map_or(true, |m| m.get(r).copied().unwrap_or(false));
        let x = if scope == Scope::FullFile { feature_matrix(session, si, &input.request.features, input.request.transform)? } else { vec![] };
        for (ri, rule) in rules.iter().enumerate() {
            if !which.get(ri).copied().unwrap_or(false) {
                continue;
            }
            let rows: Vec<u32> = match scope {
                Scope::Embedded => input.rows.iter().enumerate().filter(|&(ref i, &(s, _))| s == si && member[ri][*i]).map(|(_, &(_, r))| r).collect(),
                Scope::FullFile => {
                    let n = x.len() / d;
                    discovery::evaluate(&x, n, &input.request.features, rule, thresholds).into_iter().enumerate().filter(|(r, m)| *m && inside(*r)).map(|(r, _)| r as u32).collect()
                }
            };
            if !rows.is_empty() {
                groups.push((rule.name.clone(), rows));
            }
        }
        if groups.is_empty() {
            continue;
        }
        plan.push((si, parent, groups));
    }
    if plan.is_empty() {
        return Err("no events satisfy the selected rules (are the thresholds set?)".into());
    }
    let order: Vec<&String> = rules.iter().enumerate().filter(|(i, _)| which.get(*i).copied().unwrap_or(false)).map(|(_, r)| &r.name).collect();
    place_all(session, plan, &order, if scope == Scope::FullFile { "rule: whole files" } else { "rule: map events" })
}

// ---- adding samples to a finished map (plan B7) ----------------------------------------------------------------

/// What [`extend_map`] added.
#[derive(Debug, Clone, PartialEq)]
pub struct MapExtension {
    pub samples: Vec<usize>,
    pub events: usize,
    /// New events farther from every map event than 99% of map events are from their nearest neighbour: unlike
    /// anything in the map, placed beside their nearest map events all the same.
    pub novel: usize,
    /// New events given a cluster by the clustering's model (`None` = no clustering yet).
    pub clustered: Option<usize>,
}

/// Put more samples on a finished UMAP or densMAP map without moving it: their events are pooled the same way (same
/// population, markers, transform, events per sample unless given) and placed by umap-learn's transform; with
/// clusters, each new event gets its cluster from the clustering's model. Returns the extended map and clusters.
pub fn extend_map(session: &mut Session, emb: &Embedding, clus: Option<&ClusterResult>, samples: &[usize], per_sample: Option<usize>) -> Result<(Embedding, Option<ClusterResult>, MapExtension), String> {
    let req0 = &emb.input.request;
    let params = match req0.method {
        Method::Umap { n_neighbors, min_dist } => UmapParams { n_neighbors, min_dist, seed: req0.seed, ..Default::default() },
        Method::Densmap { n_neighbors, min_dist } => UmapParams { n_neighbors, min_dist, seed: req0.seed, ..UmapParams::densmap() },
        _ => return Err(format!("only a UMAP or densMAP map can take new samples without being redrawn ({} has no transform for new events); run the map again with every sample", req0.method.label())),
    };
    let new: Vec<usize> = samples.iter().copied().filter(|s| !req0.samples.contains(s)).collect();
    if new.is_empty() {
        return Err("those samples are already on the map".into());
    }
    let req = EmbedRequest { samples: new.clone(), per_sample: per_sample.unwrap_or(req0.per_sample), ..req0.clone() };
    let add = build_input(session, &req)?;
    let (n_ref, d) = (emb.input.n(), emb.input.d());
    if add.d() != d {
        return Err("the new samples do not have the map's markers".into());
    }
    let placed = sf_core::umap::umap_transform(&emb.input.feats, n_ref, d, &emb.xy, &add.feats, add.n(), &params)?;
    let novel = placed.novelty.iter().filter(|&&v| v > 1.0).count();
    let mut input = emb.input.clone();
    Arc::make_mut(&mut input.rows).extend_from_slice(&add.rows);
    Arc::make_mut(&mut input.feats).extend_from_slice(&add.feats);
    input.request.samples.extend_from_slice(&new);
    input.notes.extend(add.notes.iter().map(|n| format!("added later: {n}")));
    let mut xy = emb.xy.clone();
    Arc::make_mut(&mut xy).extend_from_slice(&placed.embedding);
    let out = Embedding { input, xy, quality: emb.quality.clone() };
    let mut clustered = None;
    let clus = match clus {
        Some(c) => {
            let mut c = c.clone();
            let labels = match &c.model {
                Some(m) => m.predict(&add.feats, add.n())?,
                None => vec![None; add.n()],
            };
            clustered = Some(labels.iter().filter(|l| l.is_some()).count());
            for &l in labels.iter().flatten() {
                if let Some(n) = c.counts.get_mut(l) {
                    *n += 1;
                }
            }
            Arc::make_mut(&mut c.labels).extend(labels);
            if let Some(conf) = c.confidence.as_mut() {
                conf.extend(std::iter::repeat_n(f64::NAN, add.n()));
            }
            Some(c)
        }
        None => None,
    };
    Ok((out, clus, MapExtension { samples: new, events: add.n(), novel, clustered }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sample::LoadedSample;
    use sf_core::cluster::adjusted_rand_index;

    /// Shared out over the cores, every event gets the cluster it gets one after another, ties and gaps included.
    #[test]
    fn placing_events_on_many_threads_changes_nothing() {
        let mut r = sf_core::rng::Rng::new(5);
        let (n, d, m) = (7001, 3, 400);
        let mut x: Vec<f64> = (0..n * d).map(|_| (r.next_f64() * 8.0).round()).collect();
        x[3 * d + 1] = f64::NAN;
        let points: Vec<f64> = (0..m * d).map(|_| (r.next_f64() * 8.0).round()).collect();
        let labels: Vec<Option<usize>> = (0..m).map(|i| (i % 7 != 0).then_some(i % 5)).collect();
        let scaler = Scaler { offset: vec![0.5; d], divisor: vec![2.0; d] };
        for placer in [Placer::Knn { points: points.clone(), labels, k: 15 }, Placer::Centroids { centres: points[..5 * d].to_vec(), k: 5 }] {
            let model = ClusterModel { scaler: scaler.clone(), placer };
            let one = model.predict_some(&x, n).unwrap();
            assert_eq!(model.predict(&x, n).unwrap(), one);
            assert!(one[3].is_none() && one.iter().flatten().count() > n / 2);
        }
    }

    #[test]
    fn the_map_logicle_is_the_plots_logicle_round_trips_and_is_stored_as_a_code() {
        let plot = FeatureTransform::Logicle.scale_spec().build().unwrap();
        for v in [-5000.0, -100.0, 0.0, 37.0, 1500.0, 90_000.0, 262_144.0] {
            let t = FeatureTransform::Logicle.apply(v);
            assert_eq!(t, plot.forward(v), "the map and the gating plots put {v} at the same place");
            assert!((FeatureTransform::Logicle.invert(t) - v).abs() <= 1e-6 * v.abs().max(1.0), "{v}");
        }
        assert!(FeatureTransform::Logicle.apply(-100.0) < FeatureTransform::Logicle.apply(0.0), "negatives are spread, not piled at zero");
        for tf in [FeatureTransform::None, FeatureTransform::Arcsinh(150.0), FeatureTransform::Logicle] {
            assert_eq!(FeatureTransform::from_code(tf.code()), tf);
        }
    }

    const CENTRES: [[f64; 4]; 4] = [[5.0, 5.0, 0.0, 0.0], [5.0, 0.0, 5.0, 0.0], [5.0, 5.0, 0.0, 5.0], [0.0, 0.0, 0.0, 0.0]];

    fn normal(rng: &mut Rng) -> f64 {
        let (u1, u2) = (rng.next_f64().max(1e-300), rng.next_f64());
        (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos()
    }

    /// Two samples of `n` events, markers CD3 CD4 CD8 FoxP3 in arcsinh-ish raw units (cofactor 1 so transform = asinh).
    fn session(n: usize) -> (Session, Vec<usize>) {
        let mut s = Session::new();
        let mut truth = Vec::new();
        for (k, name) in ["a.fcs", "b.fcs"].iter().enumerate() {
            let mut rng = Rng::new(10 + k as u64);
            let mut ev = Vec::new();
            for i in 0..n {
                let c = i % 4;
                truth.push(c);
                for m in 0..4 {
                    let v = CENTRES[c][m] + 0.5 * normal(&mut rng);
                    ev.push((v * 100.0 + 50.0) as f32); // raw units: roughly 100 x display value
                }
            }
            s.add_sample(LoadedSample::synthetic(name, &["CD3", "CD4", "CD8", "FoxP3"], vec![1e5; 4], ev));
        }
        (s, truth)
    }

    fn req(samples: Vec<usize>, per: usize) -> EmbedRequest {
        EmbedRequest { samples, restrict: vec![], per_sample: per, features: ["CD3", "CD4", "CD8", "FoxP3"].iter().map(|s| s.to_string()).collect(), transform: FeatureTransform::Arcsinh(150.0), method: Method::Umap { n_neighbors: 15, min_dist: 0.1 }, seed: 7, clean: Default::default() }
    }

    #[test]
    fn technical_noise_is_removed_before_events_are_drawn_and_the_removal_is_reported() {
        // 2000 events: every fifth is a doublet (area twice the height-implied area) and every tenth is dead
        let mut s = Session::new();
        let mut rng = Rng::new(3);
        let mut ev = Vec::new();
        for i in 0..2000 {
            let a = 100_000.0 + 8_000.0 * normal(&mut rng);
            let (fa, fh) = if i % 5 == 0 { (a * 1.9, a * 0.8) } else { (a, a * 0.8) };
            let via = if i % 10 == 3 { 9000.0 } else { 80.0 + 30.0 * normal(&mut rng) };
            ev.extend_from_slice(&[fa as f32, fh as f32, via as f32, (500.0 + 100.0 * normal(&mut rng)) as f32, (500.0 + 100.0 * normal(&mut rng)) as f32]);
        }
        s.add_sample(LoadedSample::synthetic("n.fcs", &["FSC-A", "FSC-H", "Viability-A", "CD3", "CD4"], vec![262_144.0; 5], ev));
        let mut r = req(vec![0], 2000);
        r.features = vec!["CD3".into(), "CD4".into()];
        let plain = build_input(&mut s, &r).unwrap();
        assert_eq!(plain.n(), 2000);
        r.clean = crate::qc_clean::CleanSpec { doublets: true, dead: Some(crate::qc_clean::DeadSpec { channel: "Viability-A".into(), threshold: None }), ..Default::default() };
        let cleaned = build_input(&mut s, &r).unwrap();
        assert!(cleaned.n() < 1500 && cleaned.n() > 1100, "kept {}", cleaned.n());
        assert!(cleaned.rows.iter().all(|&(_, row)| row % 5 != 0 && row % 10 != 3), "no flagged event is pooled");
        assert!(cleaned.notes.iter().any(|n| n.contains("doublets") && n.contains("dead cells")), "{:?}", cleaned.notes);
    }

    #[test]
    fn pooling_is_equal_n_seeded_restrictable_and_reports_what_it_skipped() {
        let (mut s, _) = session(1200);
        let a = build_input(&mut s, &req(vec![0, 1], 300)).unwrap();
        assert_eq!(a.n(), 600);
        assert_eq!(a.rows.iter().filter(|r| r.0 == 0).count(), 300, "equal N per sample");
        assert_eq!(a.rows.iter().filter(|r| r.0 == 1).count(), 300);
        let b = build_input(&mut s, &req(vec![0, 1], 300)).unwrap();
        assert_eq!(a.rows, b.rows, "same seed, same pool");
        assert_eq!(a.feats, b.feats);
        let mut other = req(vec![0, 1], 300);
        other.seed = 8;
        assert_ne!(build_input(&mut s, &other).unwrap().rows, a.rows);
        // restrict to a gated population in sample 0 only: sample 1 lacks it and is reported, not silently skipped
        let w = s.open_population(0, GateTree::ROOT).unwrap();
        {
            let win = s.window_mut(w).unwrap();
            win.x_chan = "CD3".into();
            win.y_chan = "CD4".into();
            win.x_scale = sf_core::scale::ScaleSpec::Identity;
            win.y_scale = sf_core::scale::ScaleSpec::Identity;
        }
        s.commit_shape(w, &crate::drawing::Shape::Rect { x0: 300.0, x1: 1e6, y0: -1e9, y1: 1e9 }, "T").unwrap();
        let mut r = req(vec![0, 1], 10_000);
        r.restrict = vec!["T".into()];
        let c = build_input(&mut s, &r).unwrap();
        assert!(c.rows.iter().all(|r| r.0 == 0));
        assert!(c.n() > 400 && c.n() < 1000, "about three of the four phenotypes are CD3+: {}", c.n());
        assert!(c.notes.iter().any(|n| n.contains("b.fcs") && n.contains("'T'")), "{:?}", c.notes);
        // bad requests
        assert!(build_input(&mut s, &req(vec![], 10)).is_err());
        let mut one = req(vec![0], 100);
        one.features = vec!["CD3".into()];
        assert!(build_input(&mut s, &one).unwrap_err().contains("two marker"));
        let mut missing = req(vec![0], 100);
        missing.features.push("BV421".into());
        assert!(build_input(&mut s, &missing).unwrap_err().contains("BV421"));
        assert!(build_input(&mut s, &req(vec![0], 20)).unwrap_err().contains("too few"));
    }

    #[test]
    fn umap_separates_the_phenotypes_and_flowsom_finds_them_on_the_markers() {
        let (mut s, truth) = session(1500);
        let input = build_input(&mut s, &req(vec![0, 1], 1000)).unwrap();
        let xy = run_embedding(&input).unwrap();
        assert_eq!(xy.len(), input.n() * 2);
        let km = kmeans(&xy, input.n(), 2, 4, 5, 100, 1).unwrap();
        let t: Vec<usize> = input.rows.iter().map(|&(si, r)| truth[si * 1500 + r as usize]).collect();
        let ari_map = adjusted_rand_index(&km.labels, &t);
        assert!(ari_map > 0.95, "the four phenotypes form four islands (ARI {ari_map})");
        for method in ClusterMethod::ALL.into_iter().chain(ClusterMethod::AGENT_ONLY) {
            let res = cluster(&input, &ClusterRequest { method, k: 4, scale: Scale::ZScore, seed: 3, sigma: None }).unwrap();
            assert_eq!((res.requested, res.actual), (method, method), "no silent substitution");
            let (l, tr): (Vec<usize>, Vec<usize>) = res.labels.iter().zip(&t).filter_map(|(l, t)| l.map(|l| (l, *t))).unzip();
            if matches!(method, ClusterMethod::PhenoGraph | ClusterMethod::Leiden | ClusterMethod::XShift | ClusterMethod::FlowPeaks | ClusterMethod::ImmunoClust | ClusterMethod::SamSpectral) {
                // it picks its own cluster count and may split a phenotype into sub-clusters, so ARI against 4 classes is
                // the wrong yardstick: what matters is that no cluster mixes phenotypes (purity)
                let mut best = std::collections::HashMap::<(usize, usize), usize>::new();
                for (a, b) in l.iter().zip(&tr) {
                    *best.entry((*a, *b)).or_default() += 1;
                }
                let mut per_cluster_max = std::collections::HashMap::<usize, usize>::new();
                for ((c, _), n) in &best {
                    let e = per_cluster_max.entry(*c).or_default();
                    *e = (*e).max(*n);
                }
                let purity = per_cluster_max.values().sum::<usize>() as f64 / l.len() as f64;
                assert!(purity > 0.97, "{method:?} purity {purity}");
            } else if method == ClusterMethod::FlowMeans {
                // it counts the populations itself and may join two that lie close: the authors' R program gives the
                // same 24 of 24 times on data like this (test-scores-2026-12-29/flowmeans). What it must not do is
                // split a phenotype, or join them all
                assert!((3..=4).contains(&res.counts.len()), "{} populations", res.counts.len());
                for c in 0..4 {
                    let mut per = vec![0usize; res.counts.len()];
                    l.iter().zip(&tr).filter(|(_, t)| **t == c).for_each(|(a, _)| per[*a] += 1);
                    let (most, all) = (*per.iter().max().unwrap(), per.iter().sum::<usize>());
                    assert!(most as f64 > 0.97 * all as f64, "phenotype {c} is split: {per:?}");
                }
            } else {
                let ari = adjusted_rand_index(&l, &tr);
                assert!(ari > 0.9, "{method:?}: ARI {ari}");
            }
            assert_eq!(res.counts.iter().sum::<usize>(), l.len());
            assert!(res.model.is_some(), "{method:?} can place the whole file");
            // only the two mixtures give each event a confidence; FlowGrid says how much it left as noise
            assert_eq!(res.confidence.as_ref().map(|c| c.len()), matches!(method, ClusterMethod::Bayesian | ClusterMethod::TMix).then_some(input.n()));
            assert_eq!(res.notes.iter().any(|n| n.contains("noise")), matches!(method, ClusterMethod::FlowGrid | ClusterMethod::Hdbscan), "{:?}", res.notes);
        }
    }

    #[test]
    fn clusters_are_named_from_their_markers_by_every_method() {
        let (mut s, _) = session(1000);
        let input = build_input(&mut s, &req(vec![0], 800)).unwrap();
        let res = cluster(&input, &ClusterRequest { method: ClusterMethod::KMeans, k: 4, scale: Scale::ZScore, seed: 2, sigma: None }).unwrap();
        let rules = vec![Rule::new("Treg", &[("CD3", true), ("CD4", true), ("FoxP3", true)]), Rule::new("CD8 T", &[("CD3", true), ("CD8", true)]), Rule::new("CD4 T", &[("CD3", true), ("CD4", true)])];
        let thr = default_thresholds(&input);
        for how in [NameMethod::OtsuEvents, NameMethod::Threshold] {
            let names = name_clusters(&input, &res, how, &thr, &rules, &|c| Some(c.to_string()));
            let mut sorted = names.clone();
            sorted.sort();
            assert!(names.contains(&"Treg".to_string()) && names.contains(&"CD8 T".to_string()) && names.contains(&"CD4 T".to_string()), "{how:?}: {names:?}");
            // the non-T cluster matches no rule: it is named by what sets it apart, its negatives (ALTRA-27)
            let rest: Vec<&String> = sorted.iter().filter(|n| !["Treg", "CD8 T", "CD4 T"].contains(&n.as_str())).collect();
            assert!(rest.len() == 1 && rest[0].contains("CD3-") && !rest[0].contains('('), "{how:?}: {names:?}");
        }
        // unset thresholds: nothing can be positive, so everything falls back to plain names
        let none = name_clusters(&input, &res, NameMethod::Threshold, &BTreeMap::new(), &rules, &|c| Some(c.to_string()));
        assert!(none.iter().all(|n| n.starts_with("Cluster ")), "{none:?}");
        // ALTRA-35: a NEGATIVE clause on a marker with no threshold is not met either (it named every cluster)
        let neg = vec![Rule::new("Double negative", &[("CD4", false), ("CD8", false)])];
        let none = name_clusters(&input, &res, NameMethod::Threshold, &BTreeMap::new(), &neg, &|c| Some(c.to_string()));
        assert!(!none.iter().any(|n| n.starts_with("Double negative")), "{none:?}");
        let mut only_cd4 = BTreeMap::new();
        only_cd4.insert("CD4".to_string(), thr["CD4"]);
        let half = name_clusters(&input, &res, NameMethod::Threshold, &only_cd4, &neg, &|c| Some(c.to_string()));
        assert!(!half.iter().any(|n| n.starts_with("Double negative")), "CD8 has no threshold: {half:?}");
        let all = name_clusters(&input, &res, NameMethod::Threshold, &thr, &neg, &|c| Some(c.to_string()));
        assert!(all.iter().any(|n| n.starts_with("Double negative")) && !all.iter().all(|n| n.starts_with("Double negative")), "{all:?}");
    }

    #[test]
    fn clusters_of_one_name_are_told_apart_by_a_marker_not_a_number() {
        // medians k x d over CD3 CD4 CD8 FoxP3: two CD4 T clusters that differ in FoxP3, one CD8 T, one negative
        let medians = vec![
            5.0, 5.0, 0.0, 0.2, // CD4 T, FoxP3 low
            5.0, 5.0, 0.0, 4.0, // CD4 T, FoxP3 high
            5.0, 0.0, 5.0, 0.2, // CD8 T
            0.0, 0.0, 0.0, 0.2, // nothing
        ];
        let input = EmbedInput { rows: Default::default(), feats: Default::default(), request: req(vec![0], 10), notes: vec![] };
        let res = ClusterResult { labels: Default::default(), n_clusters: 4, counts: vec![10; 4], medians, requested: ClusterMethod::KMeans, actual: ClusterMethod::KMeans, model: None, separation: 0.5, confidence: None, notes: vec![], request: ClusterRequest { method: ClusterMethod::KMeans, k: 4, scale: Scale::ZScore, seed: 1, sigma: None }, pac: vec![] };
        let rules = vec![Rule::new("CD4 T", &[("CD3", true), ("CD4", true)])];
        let names = name_clusters(&input, &res, NameMethod::ZScore, &BTreeMap::new(), &rules, &|c| Some(c.to_string()));
        assert!(names[0].starts_with("CD4 T ") && names[1].starts_with("CD4 T ") && names[0] != names[1], "{names:?}");
        assert!(names[1].contains("FoxP3") && !names.iter().any(|n| n.contains('(')), "{names:?}");
        assert!(names[3].contains('-') && !names[3].starts_with("Cluster"), "the negative cluster is named by its negatives: {names:?}");
    }

    #[test]
    fn approving_clusters_adds_embedded_or_whole_file_populations_with_one_undo_step() {
        let (mut s, truth) = session(2000);
        let input = build_input(&mut s, &req(vec![0, 1], 500)).unwrap();
        let res = cluster(&input, &ClusterRequest { method: ClusterMethod::FlowSom, k: 4, scale: Scale::ZScore, seed: 5, sigma: None }).unwrap();
        let names: Vec<String> = (0..4).map(|c| format!("C{c}")).collect();
        let all = vec![true; 4];
        // embedded scope: only the pooled events
        let a = approve_clusters(&mut s, &input, &res, &names, &all, Scope::Embedded).unwrap();
        assert_eq!((a.populations, a.samples), (8, 2));
        let total: usize = (0..4).map(|c| s.count(0, s.tree(0).find(&[&format!("C{c}")]).unwrap())).sum();
        assert_eq!(total, 500, "sample 0 contributed 500 pooled events");
        // one undo removes all four populations of the sample
        assert!(s.undo(0));
        assert!(s.tree(0).children(GateTree::ROOT).unwrap().is_empty());
        assert_eq!(s.tree(1).children(GateTree::ROOT).unwrap().len(), 4, "the other sample is untouched by that undo");
        // whole-file scope: every event, trained on the pool; accuracy against the truth on all 2000 events
        approve_clusters(&mut s, &input, &res, &names, &all, Scope::FullFile).unwrap();
        let mut labels = vec![usize::MAX; 2000];
        for c in 0..4 {
            let node = s.tree(0).find(&[&format!("C{c}")]).unwrap();
            for r in s.evaluation(0).unwrap().masks[node].as_ref().unwrap().indices() {
                labels[r] = c;
            }
        }
        assert!(labels.iter().all(|&l| l != usize::MAX), "every event of the file is in a cluster population");
        assert!(adjusted_rand_index(&labels, &truth[..2000]) > 0.95);
        // re-approving replaces, never stacks
        approve_clusters(&mut s, &input, &res, &names, &all, Scope::FullFile).unwrap();
        assert_eq!(s.tree(0).children(GateTree::ROOT).unwrap().len(), 4);
        // every method places the whole file: k-means by the nearest centre, the graph methods by a neighbour vote
        for method in [ClusterMethod::KMeans, ClusterMethod::Leiden] {
            let other = cluster(&input, &ClusterRequest { method, k: 4, scale: Scale::ZScore, seed: 5, sigma: None }).unwrap();
            let kk = other.n_clusters;
            let nm: Vec<String> = (0..kk).map(|c| format!("C{c}")).collect();
            approve_clusters(&mut s, &input, &other, &nm, &vec![true; kk], Scope::FullFile).unwrap();
            let mut labels = vec![usize::MAX; 2000];
            for c in 0..kk {
                if let Some(node) = s.tree(0).find(&[&format!("C{c}")]) {
                    for r in s.evaluation(0).unwrap().masks[node].as_ref().unwrap().indices() {
                        labels[r] = c;
                    }
                }
            }
            let placed = labels.iter().filter(|&&l| l != usize::MAX).count();
            // purity: each placed cluster is one true population (Leiden may split a population, never mix two)
            let mut best: BTreeMap<usize, BTreeMap<usize, usize>> = BTreeMap::new();
            for r in (0..2000).filter(|&r| labels[r] != usize::MAX) {
                *best.entry(labels[r]).or_default().entry(truth[r]).or_default() += 1;
            }
            let purity = best.values().map(|m| m.values().max().copied().unwrap_or(0)).sum::<usize>() as f64 / placed.max(1) as f64;
            assert!(placed >= 1980 && purity > 0.97, "{method:?}: {placed} placed, purity {purity}");
        }
        // clusters of one name are one population
        let dup = vec!["X".to_string(); 4];
        let (mut s2, _) = session(800);
        let inp2 = build_input(&mut s2, &req(vec![0], 400)).unwrap();
        let r2 = cluster(&inp2, &ClusterRequest { method: ClusterMethod::KMeans, k: 4, scale: Scale::ZScore, seed: 1, sigma: None }).unwrap();
        approve_clusters(&mut s2, &inp2, &r2, &dup, &all, Scope::Embedded).unwrap();
        let kids = s2.tree(0).children(GateTree::ROOT).unwrap().len();
        assert_eq!(kids, 1, "one name, one population");
        let x = s2.tree(0).find(&["X"]).unwrap();
        assert_eq!(s2.count(0, x), 400, "it holds the events of all four");
        assert_eq!(s2.node_made(0, x), Some("cluster: map events"));
        // a gate the user drew keeps its name and place; approving again updates the population approved before
        s2.undo(0);
        let mine = s2.paste_gate(0, GateTree::ROOT, sf_gating::Gate::interval("CD3", 0.0, 1.0).unwrap(), "X").unwrap();
        for _ in 0..2 {
            let a = approve_clusters(&mut s2, &inp2, &r2, &dup, &all, Scope::Embedded).unwrap();
            assert_eq!(a.names, vec!["X (2)".to_string()]);
        }
        assert!(s2.tree(0).is_alive(mine) && s2.tree(0).name(mine).unwrap() == "X");
        assert_eq!(s2.tree(0).children(GateTree::ROOT).unwrap().len(), 2);
    }

    #[test]
    fn rules_are_label_based_discovery_independent_of_clustering() {
        let (mut s, truth) = session(2000);
        let input = build_input(&mut s, &req(vec![0], 1000)).unwrap();
        let thr = default_thresholds(&input);
        let rules = vec![Rule::new("Treg", &[("CD3", true), ("CD4", true), ("FoxP3", true)]), Rule::new("CD8 T", &[("CD3", true), ("CD8", true)])];
        let m = rule_membership(&input, &rules, &thr);
        let t: Vec<usize> = input.rows.iter().map(|&(si, r)| truth[si * 2000 + r as usize]).collect();
        let (treg_true, hit): (usize, usize) = (t.iter().filter(|&&c| c == 2).count(), m[0].iter().zip(&t).filter(|&(ref m, &c)| **m && c == 2).count());
        assert!(hit as f64 > 0.97 * treg_true as f64, "rule recall {hit}/{treg_true}");
        assert!(m[0].iter().zip(&t).filter(|&(ref m, &c)| **m && c != 2).count() < 10, "and almost no false positives");
        // approving full-file rules gives populations evaluated on all 2000 events
        let a = approve_rules(&mut s, &input, &rules, &[true, true], &thr, Scope::FullFile).unwrap();
        assert_eq!((a.populations, a.samples), (2, 1));
        let n_treg = s.count(0, s.tree(0).find(&["Treg"]).unwrap());
        let want = truth[..2000].iter().filter(|&&c| c == 2).count();
        assert!((n_treg as f64 - want as f64).abs() < 0.03 * want as f64, "{n_treg} vs {want}");
        // no thresholds -> refused with a reason
        assert!(approve_rules(&mut s, &input, &rules, &[true, true], &BTreeMap::new(), Scope::Embedded).unwrap_err().contains("thresholds"));
    }

    #[test]
    fn tsne_also_runs_on_the_pool() {
        let (mut s, _) = session(600);
        let mut r = req(vec![0, 1], 300);
        r.method = Method::Tsne { perplexity: 20.0, opt_sne: false };
        let input = build_input(&mut s, &r).unwrap();
        let xy = run_embedding(&input).unwrap();
        assert!(xy.iter().all(|v| v.is_finite()) && xy.len() == 1200);
        assert_eq!(input.request.method.label(), "t-SNE");
        // opt-SNE stopping: same pool, its own schedule, still a finite seeded map
        r.method = Method::Tsne { perplexity: 20.0, opt_sne: true };
        let input = build_input(&mut s, &r).unwrap();
        let opt = run_embedding(&input).unwrap();
        assert!(opt.iter().all(|v| v.is_finite()) && opt.len() == 1200 && opt != xy);
        assert_eq!(run_embedding(&input).unwrap(), opt);
    }

    #[test]
    fn stability_keeps_separated_clusters_and_dissolves_cuts_of_a_continuous_cloud() {
        let mut rng = sf_core::rng::Rng::new(11);
        let mk = |pts: Vec<f64>| EmbedInput { rows: Arc::new((0..pts.len() / 2).map(|i| (0usize, i as u32)).collect()), feats: Arc::new(pts), request: EmbedRequest { features: vec!["a".into(), "b".into()], ..req(vec![0], 3000) }, notes: vec![] };
        let gauss = |r: &mut sf_core::rng::Rng| { let (u, v) = (r.next_f64().max(1e-12), r.next_f64()); (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos() };
        let two: Vec<f64> = (0..3000).flat_map(|i| { let c = if i % 3 == 0 { 8.0 } else { 0.0 }; [c + gauss(&mut rng), c + gauss(&mut rng)] }).collect();
        let req = ClusterRequest { method: ClusterMethod::KMeans, k: 2, scale: Scale::None, seed: 1, sigma: None };
        let inp = mk(two);
        let r = cluster(&inp, &req).unwrap();
        let s = cluster_stability(&inp, &r, 5, 0.9, 20_000).unwrap();
        assert!(s.jaccard.iter().all(|&j| j > 0.95) && s.ari > 0.95, "{s:?}");
        // one round cloud cut into 9: the cuts move with the seed
        let one: Vec<f64> = (0..3000).flat_map(|_| [gauss(&mut rng), gauss(&mut rng)]).collect();
        let inp = mk(one);
        let r = cluster(&inp, &ClusterRequest { k: 9, ..req.clone() }).unwrap();
        let s = cluster_stability(&inp, &r, 5, 0.9, 20_000).unwrap();
        let worst = s.jaccard.iter().copied().fold(1.0, f64::min);
        assert!(worst < 0.75 && s.ari < 0.8, "{s:?}");
    }


    #[test]
    fn spectral_data_get_a_cofactor_from_their_negatives() {
        let mut rng = sf_core::rng::Rng::new(3);
        let mut gauss = |sd: f64| {
            let (u, v) = (rng.next_f64().max(1e-12), rng.next_f64());
            sd * (-2.0 * u.ln()).sqrt() * (std::f64::consts::TAU * v).cos()
        };
        let ev: Vec<f32> = (0..20_000).flat_map(|i| [50_000.0, if i % 3 == 0 { 40_000.0 } else { gauss(1000.0) as f32 }]).collect();
        let s = LoadedSample::synthetic("x.fcs", &["FSC-A", "BV421-A"], vec![4_194_304.0; 2], ev);
        let (c, why) = suggest_cofactor(&[&s], &["BV421-A".to_string()]).unwrap();
        assert!((2500.0..=3500.0).contains(&c), "{c} {why}");
        assert!(why.contains("spectral"), "{why}");
        let conv = LoadedSample::synthetic("y.fcs", &["FSC-A", "FITC-A"], vec![262_144.0; 2], vec![1.0; 4]);
        assert!(suggest_cofactor(&[&conv], &["FITC-A".to_string()]).is_none());
        assert_eq!(suggest_cofactor(&[&conv], &["(Nd142)Di".to_string()]).unwrap().0, 5.0);
    }
}
