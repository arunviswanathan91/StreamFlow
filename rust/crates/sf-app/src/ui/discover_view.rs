//! Dim. Reduction and Clustering screens. They share one state: the pooled events, the embedding, the
//! clusters and the marker rules. Clusters are PROPOSALS until approved; approving turns them into
//! populations of the gating tree (undoable, whole-file for FlowSOM).

use super::graph::Mapper;
use super::{theme, App};
use crate::density::{bin, render, Range};
use crate::drawing::{to_gate, Drawing, Shape, Tool};
use crate::embed::{self, ClusterMethod, ClusterRequest, ClusterResult, EmbedInput, EmbedRequest, Embedding, FeatureTransform, Method, NameMethod, Scope};
use crate::jobs::{self, Job};
use crate::sample::{COMP_PREFIX, UNMIX_PREFIX};
use crate::session::short_name;
use crate::spectral_app::spectral_detectors;
use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Stroke, TextureHandle, TextureOptions};
use sf_core::cluster::Scale;
use sf_core::discovery::Rule;
use sf_core::stats;
use std::collections::BTreeMap;

pub(super) const PALETTE: [Color32; 12] = [
    Color32::from_rgb(0x1F, 0x77, 0xB4),
    Color32::from_rgb(0xFF, 0x7F, 0x0E),
    Color32::from_rgb(0x2C, 0xA0, 0x2C),
    Color32::from_rgb(0xD6, 0x27, 0x28),
    Color32::from_rgb(0x94, 0x67, 0xBD),
    Color32::from_rgb(0x8C, 0x56, 0x4B),
    Color32::from_rgb(0xE3, 0x77, 0xC2),
    Color32::from_rgb(0x7F, 0x7F, 0x7F),
    Color32::from_rgb(0xBC, 0xBD, 0x22),
    Color32::from_rgb(0x17, 0xBE, 0xCF),
    Color32::from_rgb(0xAE, 0xC7, 0xE8),
    Color32::from_rgb(0xFF, 0xBB, 0x78),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorBy {
    Density,
    Marker(usize),
    Cluster,
    Sample,
    Rule(usize),
    /// Changed regions between two groups (see the "Compare on the map" window).
    Changed,
    /// Backgating: each event's deepest hand-gated population.
    Population,
    /// Every rule at once: each event in the colour of the first rule it matches (grey: none).
    AllRules,
    /// How well each event's map neighbours match its neighbours in the marker data (red: unreliable).
    Reliability,
}

pub struct RuleUi {
    pub name: String,
    pub clauses: Vec<(String, bool)>,
}

pub struct State {
    pub sel: Vec<bool>,
    pub per_sample: usize,
    pub features: Vec<(String, bool)>,
    features_for: Option<usize>,
    pub cofactor: f64,
    /// How `cofactor` was chosen when StreamFLOW chose it from the data (spectral data, ALTRA-28); None when typed or
    /// the default.
    pub cofactor_basis: Option<String>,
    /// Map on the standard logicle instead of arcsinh (`cofactor` is then not used).
    pub logicle: bool,
    pub umap: bool,
    /// Which map of the UMAP family when `umap` is set.
    pub variant: MapVariant,
    pub n_neighbors: usize,
    pub min_dist: f64,
    pub perplexity: f64,
    /// t-SNE with opt-SNE stopping (Belkina et al. 2019) instead of the fixed 250 + 500 iterations.
    pub opt_sne: bool,
    pub seed: u64,
    pub restrict: Vec<String>,
    pub clean: crate::qc_clean::CleanSpec,
    pub cluster_method: ClusterMethod,
    pub k: usize,
    /// FlowSOM: choose the number of metaclusters by consensus (lowest PAC) instead of `k`.
    pub k_auto: bool,
    /// SamSPECTRAL's scale; `None`: 200.
    pub sigma: Option<f64>,
    /// Give every marker the same weight (z-score) before clustering. Off = cluster on the transformed values,
    /// the same distances the map is drawn from.
    pub zscore: bool,
    /// Rescale every marker to 0..1 (min-max) before clustering instead; ignored when `zscore` is on.
    pub minmax: bool,
    pub name_method: NameMethod,
    pub thresholds: BTreeMap<String, f64>,
    /// What each threshold rests on, in words ("controls: …", "FMO line …", "Otsu split of the pooled samples", "typed").
    pub thr_basis: BTreeMap<String, String>,
    /// Thresholds set from controls ("From controls…"), kept when the map is made again with the same transform.
    pub control_thr: BTreeMap<String, super::positivity_view::ControlThreshold>,
    /// The sample groups the by-group tables compare, as an agent named them (None: groups sharing no sample).
    pub test_groups: Option<Vec<String>>,
    /// The "From controls…" window.
    pub pos: super::positivity_view::PosUi,
    pub rules: Vec<RuleUi>,
    pub input: Option<EmbedInput>,
    pub emb: Option<Embedding>,
    pub clus: Option<ClusterResult>,
    pub names: Vec<String>,
    /// The clusters ticked: ready to approve.
    pub picked: Vec<bool>,
    /// What is looked at, the names given and where the approved clusters are.
    pub look: super::cluster_look::Look,
    /// Earlier maps and clusterings, to go back to: a new one does not cost the last.
    pub(crate) shelf: Vec<Earlier>,
    pub color: ColorBy,
    /// The clusters came from a workspace file and their trained model is still to be made again.
    pub(super) remodel: bool,
    pub(super) remodel_job: Option<Job<ClusterResult>>,
    embed_job: Option<Job<Embedding>>,
    cluster_job: Option<Job<ClusterResult>>,
    pub(super) range: Option<Range>,
    pub(super) tex: Option<TextureHandle>,
    tex_key: u64,
    /// The map shown as one panel per group or per sample.
    pub split: crate::map_split::SplitBy,
    split_tex: Vec<TextureHandle>,
    split_key: u64,
    /// The two panels of the split view whose difference is drawn (A minus B).
    pub diff: (usize, usize),
    /// Split view: the panels (by title) the user has hidden.
    pub split_hidden: std::collections::BTreeSet<String>,
    /// The table of cluster frequencies by group is open.
    pub by_group_open: bool,
    /// Which table that window shows: cluster sizes (false) or marker levels inside each cluster (true).
    pub by_group_markers: bool,
    /// Marker levels: one marker (index into the pooled features) or every marker.
    pub by_group_marker: Option<usize>,
    /// Marker levels only for the rows with p × tests below 0.05.
    pub by_group_signif: bool,
    marker_rows: Option<(u64, Vec<String>, Vec<embed::MarkerRow>)>,
    /// Backgating labels of the pooled events (key, population names, label per event), see `embed::population_labels`.
    pub pop_labels: Option<(u64, Vec<String>, Vec<Option<usize>>)>,
    /// "Compare on the map": cross entropy test and changed regions.
    pub cmp: super::map_compare_view::CompareUi,
    pub plot_rect: Option<Rect>,
    pub tool: Tool,
    pub drawing: Drawing,
    pub region_count: usize,
    new_rule: String,
    /// Dim. Reduction's right dock shows the Quality tab instead of Clusters.
    pub quality_tab: bool,
    /// Clustering's right dock shows the Stability tab instead of Clusters.
    pub stability_tab: bool,
    /// check_cluster_stability's last result, for the clustering it was run on.
    pub stability: Option<super::discover_panels::StabilityReport>,
    /// MEM labels of the current clustering (its key, one label per cluster), as describe_clusters prints them.
    pub mem: Option<(u64, Option<Vec<String>>)>,
    /// The clusters as one picture.
    pub(crate) figure: super::cluster_figure_view::State,
    /// The colouring to go back to when "Shade unreliable regions" is turned off.
    pub shade_prev: Option<ColorBy>,
    /// add_to_map's answer for the last sample added from the Quality tab.
    pub added: Option<String>,
}

impl Default for State {
    fn default() -> Self {
        State {
            sel: vec![],
            per_sample: 3000,
            features: vec![],
            features_for: None,
            cofactor: 150.0,
            cofactor_basis: None,
            logicle: false,
            umap: true,
            variant: MapVariant::Standard,
            n_neighbors: 15,
            min_dist: 0.1,
            perplexity: 30.0,
            opt_sne: false,
            seed: 42,
            restrict: vec![],
            clean: Default::default(),
            cluster_method: ClusterMethod::FlowSom,
            k: 8,
            k_auto: false,
            sigma: None,
            zscore: false,
            minmax: false,
            name_method: NameMethod::ZScore,
            thresholds: BTreeMap::new(),
            thr_basis: BTreeMap::new(),
            control_thr: BTreeMap::new(),
            test_groups: None,
            pos: Default::default(),
            rules: vec![],
            input: None,
            emb: None,
            clus: None,
            names: vec![],
            picked: vec![],
            look: Default::default(),
            shelf: vec![],
            color: ColorBy::Density,
            remodel: false,
            remodel_job: None,
            embed_job: None,
            cluster_job: None,
            range: None,
            tex: None,
            tex_key: 0,
            split: crate::map_split::SplitBy::Off,
            split_tex: Vec::new(),
            split_key: 0,
            diff: (0, 1),
            split_hidden: std::collections::BTreeSet::new(),
            by_group_open: false,
            by_group_markers: false,
            by_group_marker: None,
            by_group_signif: false,
            marker_rows: None,
            pop_labels: None,
            cmp: Default::default(),
            plot_rect: None,
            tool: Tool::Pointer,
            drawing: Drawing::default(),
            region_count: 0,
            new_rule: String::new(),
            quality_tab: false,
            stability_tab: false,
            stability: None,
            mem: None,
            figure: Default::default(),
            shade_prev: None,
            added: None,
        }
    }
}

impl State {
    /// The controls say what the map shown was made with.
    pub(super) fn show_method(&mut self, m: &Method) {
        (self.umap, self.variant) = match m {
            Method::Tsne { perplexity, opt_sne } => {
                (self.perplexity, self.opt_sne) = (*perplexity, *opt_sne);
                (false, MapVariant::Standard)
            }
            Method::Umap { n_neighbors, min_dist } | Method::Densmap { n_neighbors, min_dist } => {
                (self.n_neighbors, self.min_dist) = (*n_neighbors, *min_dist);
                (true, if matches!(m, Method::Umap { .. }) { MapVariant::Standard } else { MapVariant::Densmap })
            }
            Method::Pacmap { local } => (true, if *local { MapVariant::Localmap } else { MapVariant::Pacmap }),
            Method::Trimap => (true, MapVariant::Trimap),
            Method::EmbedSom => (true, MapVariant::EmbedSom),
            Method::Phate => (true, MapVariant::Phate),
        };
    }
    pub fn is_busy(&self) -> bool {
        self.embed_job.is_some() || self.cluster_job.is_some()
    }
    /// Thresholds for a new pooled set, and what each rests on. A threshold set from controls is kept when the map uses
    /// the same transform; otherwise a marker's FMO line from the graph windows (`fmo_of`, raw units) is used; otherwise
    /// the marker has NO threshold, and a rule or name that needs it calls nothing positive. Nothing is guessed: an
    /// automatic split is only ever set by the user pressing "auto".
    ///
    /// A threshold the user or an agent set on the previous map is kept when the new map uses the same transform
    /// (ALTRA-35: a new map dropped them while the rules stayed, and every cluster then met "IgD- CD27-").
    pub fn thresholds_for(&mut self, input: &EmbedInput, fmo_of: &dyn Fn(&str) -> Option<f64>) -> BTreeMap<String, f64> {
        let mut t = BTreeMap::new();
        let old_basis = std::mem::take(&mut self.thr_basis);
        let tf = input.request.transform;
        let same_transform = self.input.as_ref().map_or(false, |i| i.request.transform == tf);
        for ch in &input.request.features {
            if let Some(c) = self.control_thr.get(ch).filter(|c| c.transform == tf) {
                t.insert(ch.clone(), c.value);
                self.thr_basis.insert(ch.clone(), format!("controls: {}", c.basis));
            } else if let Some(level) = fmo_of(ch).filter(|l| l.is_finite()) {
                t.insert(ch.clone(), tf.apply(level));
                self.thr_basis.insert(ch.clone(), format!("FMO line set in a graph window ({level:.0})"));
            } else if let Some(&v) = self.thresholds.get(ch).filter(|v| same_transform && v.is_finite()) {
                t.insert(ch.clone(), v);
                let was = old_basis.get(ch).cloned().unwrap_or_else(|| "set by hand".into());
                self.thr_basis.insert(ch.clone(), if was.contains("previous map") { was } else { format!("{was}, kept from the previous map") });
            }
        }
        t
    }

    /// The threshold of `ch` is the one set from controls (not edited since).
    pub fn from_controls(&self, ch: &str) -> Option<&super::positivity_view::ControlThreshold> {
        let t = self.thresholds.get(ch)?;
        let transform = self.input.as_ref()?.request.transform;
        self.control_thr.get(ch).filter(|c| c.value == *t && c.transform == transform)
    }

    /// The agent step that started the running map or clustering, if an agent did.
    pub fn job_origin(&self) -> Option<usize> {
        self.embed_job.as_ref().map(|j| j.origin).or_else(|| self.cluster_job.as_ref().map(|j| j.origin)).flatten()
    }

    pub fn job_label(&self) -> Option<String> {
        self.embed_job.as_ref().map(|j| format!("{} {}s", j.label, j.elapsed().as_secs())).or_else(|| self.cluster_job.as_ref().map(|j| format!("{} {}s", j.label, j.elapsed().as_secs())))
    }
}

/// The map of the UMAP family chosen on the Dim. Reduction screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapVariant {
    Standard,
    Densmap,
    Pacmap,
    Localmap,
    Trimap,
    EmbedSom,
    Phate,
}

/// Default markers: unmixed channels if the sample has them, else compensated, else raw fluorescence.
pub fn default_features(s: &crate::sample::LoadedSample) -> Vec<String> {
    let unmixed: Vec<String> = s.channels.iter().filter(|c| c.starts_with(UNMIX_PREFIX) && !c.ends_with("Residual") && !c.ends_with("-AF")).cloned().collect();
    if !unmixed.is_empty() {
        return unmixed;
    }
    let comp: Vec<String> = s.channels.iter().filter(|c| c.starts_with(COMP_PREFIX)).cloned().collect();
    if !comp.is_empty() {
        return comp;
    }
    spectral_detectors(s)
}

/// A map or a clustering that a newer one replaced, with the names, ticks and thresholds it had.
pub(crate) struct Earlier {
    pub title: String,
    input: EmbedInput,
    emb: Option<Embedding>,
    clus: Option<ClusterResult>,
    names: Vec<String>,
    picked: Vec<bool>,
    given: BTreeMap<usize, String>,
    placed: Vec<Option<super::cluster_look::Placed>>,
    thresholds: BTreeMap<String, f64>,
    thr_basis: BTreeMap<String, String>,
}

/// What a map is, short enough for a list.
fn map_title(input: &EmbedInput, mapped: bool, clus: Option<&ClusterResult>) -> String {
    let n = super::assistant_tools::fmt_count(input.n());
    let map = match (&input.request.method, mapped) {
        (_, false) => format!("{n} events"),
        (Method::Tsne { perplexity, .. }, _) => format!("{} (perplexity {perplexity}), {n} events", input.request.method.label()),
        (Method::Umap { n_neighbors, min_dist } | Method::Densmap { n_neighbors, min_dist }, _) => format!("{} ({n_neighbors} neighbours, {min_dist}), {n} events", input.request.method.label()),
        (m, _) => format!("{}, {n} events", m.label()),
    };
    match clus {
        Some(c) => format!("{}: {} clusters · {map}", c.actual.label(), c.n_clusters),
        None => map,
    }
}

impl App {
    /// Put the current map and clustering aside before another takes their place.
    fn disc_put_aside(&mut self) {
        let d = &mut self.disc;
        let Some(input) = d.input.clone().filter(|_| d.emb.is_some() || d.clus.is_some()) else { return };
        let it = Earlier { title: map_title(&input, d.emb.is_some(), d.clus.as_ref()), input, emb: d.emb.clone(), clus: d.clus.clone(), names: d.names.clone(), picked: d.picked.clone(), given: d.look.given.clone(), placed: d.look.placed.clone(), thresholds: d.thresholds.clone(), thr_basis: d.thr_basis.clone() };
        // a map alone is not kept beside the same map with its clusters
        d.shelf.push(it);
        if d.shelf.len() > 6 {
            d.shelf.remove(0);
        }
    }

    /// Show an earlier map or clustering again; the one shown now takes its place in the list.
    pub(crate) fn disc_bring_back(&mut self, i: usize) {
        if i >= self.disc.shelf.len() || self.disc.is_busy() {
            return;
        }
        let (rows, n) = (&self.disc.shelf[i].input.rows, self.session.samples());
        if rows.iter().any(|r| n.get(r.0).map_or(true, |s| r.1 as usize >= s.n_events)) {
            self.disc.shelf.remove(i);
            self.fail("Its files are no longer loaded, so that result was taken off the list.".to_string());
            return;
        }
        let e = self.disc.shelf.remove(i);
        self.remodel_now();
        self.disc_put_aside();
        if let Some(now) = self.disc.shelf.pop() {
            self.disc.shelf.insert(i.min(self.disc.shelf.len()), now);
        }
        let d = &mut self.disc;
        (d.input, d.emb, d.clus, d.names, d.picked, d.thresholds, d.thr_basis) = (Some(e.input), e.emb, e.clus, e.names, e.picked, e.thresholds, e.thr_basis);
        d.look.reset(d.clus.as_ref().map_or(0, |c| c.n_clusters));
        (d.look.given, d.look.placed) = (e.given, e.placed);
        (d.range, d.tex) = (None, None);
        d.split_tex.clear();
        d.cmp.reset();
        let known = match d.color {
            ColorBy::Changed => false,
            ColorBy::Cluster => d.clus.is_some(),
            ColorBy::Marker(j) => d.input.as_ref().is_some_and(|x| j < x.d()),
            _ => true,
        };
        if !known {
            d.color = ColorBy::Density;
        }
        self.status = format!("Showing {} again.", e.title);
    }

    /// The earlier maps and clusterings, one press away.
    fn disc_shelf(&mut self, ui: &mut egui::Ui) {
        if self.disc.shelf.is_empty() {
            return;
        }
        theme::section(ui, "Go back to");
        let mut pick = None;
        for (i, e) in self.disc.shelf.iter().enumerate().rev() {
            let r = ui.add_enabled(!self.disc.is_busy() && !self.disc.remodel, egui::Link::new(RichText::new(&e.title).size(12.0)));
            if r.on_hover_text(format!("{} markers, {} samples, seed {}. What is shown now stays in this list.", e.input.d(), e.input.request.samples.len(), e.input.request.seed)).clicked() {
                pick = Some(i);
            }
        }
        if let Some(i) = pick {
            self.disc_bring_back(i);
        }
    }

    /// Collect finished background jobs (called every frame by the Dim. Reduction and Clustering screens).
    pub fn poll_jobs(&mut self) {
        self.disc_sync();
    }

    fn disc_sync(&mut self) {
        if matches!(self.module, super::Module::DimReduction | super::Module::Clustering) {
            self.remodel_step();
        }
        let n = self.session.samples().len();
        // a newly loaded sample is ticked unless its name says it is a control tube (unstained, FMO, single stain...)
        for i in self.disc.sel.len()..n {
            self.disc.sel.push(!crate::positivity::is_control_sample(&self.session.samples()[i]));
        }
        self.disc.sel.truncate(n);
        let first = (0..n).find(|&i| self.disc.sel[i]);
        if first != self.disc.features_for {
            self.disc.features_for = first;
            if let Some(i) = first {
                let marks = default_features(self.session.sample(i));
                let all: Vec<String> = self.session.sample(i).channels.clone();
                // every channel can be chosen (scatter and height ones too, as in the old app); the fluorescence
                // markers start ticked, the rest unticked and listed after them
                let usable = |c: &String| !c.to_ascii_uppercase().contains("TIME") && !c.ends_with("Residual");
                let mut f: Vec<(String, bool)> = all.iter().filter(|c| usable(c) && marks.contains(c)).map(|c| (c.clone(), true)).collect();
                f.extend(all.iter().filter(|c| usable(c) && !marks.contains(c)).map(|c| (c.clone(), false)));
                // ion counts need the small cofactor of mass cytometry; one typed by the user stays
                let mass = f.iter().any(|x| crate::session::is_mass_channel(&x.0));
                if mass && self.disc.cofactor == 150.0 && self.disc.cofactor_basis.is_none() {
                    (self.disc.cofactor, self.disc.cofactor_basis) = (5.0, Some("the usual one for mass cytometry".into()));
                }
                self.disc.features = f;
            }
        }
        // collect finished jobs
        if let Some(job) = self.disc.embed_job.as_mut() {
            if let Some(r) = job.poll() {
                let (label, secs, by) = (job.label.clone(), job.elapsed().as_secs_f32(), job.origin);
                self.disc.embed_job = None;
                // the map's method is what ran: an embedding never substitutes another
                let m = r.as_ref().ok().map(|e| e.input.request.method.label().to_string());
                match r {
                    Ok(e) => {
                        self.disc_put_aside();
                        self.status = format!("Embedded {} events with {}.{}", e.input.n(), e.input.request.method.label(), e.quality.as_ref().map(|q| format!(" {}", embed::quality_text(q))).unwrap_or_default());
                        { let session = &self.session; self.disc.thresholds = self.disc.thresholds_for(&e.input, &|c| session.fmo(c).map(|f| f.level)); }
                        self.disc.input = Some(e.input.clone());
                        self.disc.range = None;
                        self.disc.tex = None;
                        self.disc.clus = None;
                        (self.disc.remodel, self.disc.remodel_job) = (false, None);
                        self.disc.cmp.reset();
                        if self.disc.color == ColorBy::Changed {
                            self.disc.color = ColorBy::Density;
                        }
                        self.disc.emb = Some(e);
                        self.disc.look.reset(0);
                        self.fold_setup_once();
                    }
                    Err(e) => self.status = format!("Embedding failed: {e}"),
                }
                let (st, ok) = (self.status.clone(), m.is_some());
                self.record_job(&label, secs, by, &st, ok, m.clone(), m);
            }
        }
        if let Some(job) = self.disc.cluster_job.as_mut() {
            if let Some(r) = job.poll() {
                let (label, secs, by) = (job.label.clone(), job.elapsed().as_secs_f32(), job.origin);
                self.disc.cluster_job = None;
                let backend = r.as_ref().ok().map(|c| (c.requested.label().to_string(), c.actual.label().to_string()));
                match r {
                    Ok(c) => {
                        if self.disc.clus.is_some() {
                            self.disc_put_aside();
                        }
                        self.status = format!("{} made {} clusters. Separation {:.2} ({}).{}", c.actual.label(), c.n_clusters, c.separation, embed::separation_verdict(c.separation), c.notes.iter().map(|n| format!(" {n}.")).collect::<String>());
                        self.disc.picked = vec![false; c.n_clusters];
                        self.disc.look.reset(c.n_clusters);
                        self.fold_setup_once();
                        if self.disc.color == ColorBy::Density {
                            self.disc.color = ColorBy::Cluster;
                        }
                        self.disc.clus = Some(c);
                        (self.disc.remodel, self.disc.remodel_job) = (false, None);
                        self.disc.cmp.inside = None; // tested on the previous clusters
                        self.disc_rename();
                        self.disc.tex = None;
                    }
                    Err(e) => self.status = format!("Clustering failed: {e}"),
                }
                let (st, ok) = (self.status.clone(), backend.is_some());
                let (rq, ac) = backend.unzip();
                self.record_job(&label, secs, by, &st, ok, rq, ac);
            }
        }
    }

    /// What a channel is called in cluster names: the marker name set in the Workstation or the file ("CD4"), else
    /// the channel's short name ("BV421").
    fn tag_of(&self) -> impl Fn(&str) -> Option<String> + '_ {
        |c: &str| Some(self.session.marker(c).filter(|m| !m.trim().is_empty()).unwrap_or_else(|| short_name(c)))
    }

    pub(crate) fn disc_request(&self) -> Result<EmbedRequest, String> {
        let samples: Vec<usize> = (0..self.session.samples().len()).filter(|&i| self.disc.sel.get(i).copied().unwrap_or(false)).collect();
        let features: Vec<String> = self.disc.features.iter().filter(|(_, on)| *on).map(|(c, _)| c.clone()).collect();
        Ok(EmbedRequest {
            samples,
            restrict: self.disc.restrict.clone(),
            per_sample: self.disc.per_sample,
            features,
            transform: if self.disc.logicle { FeatureTransform::Logicle } else if self.disc.cofactor > 0.0 { FeatureTransform::Arcsinh(self.disc.cofactor) } else { FeatureTransform::None },
            method: match (self.disc.umap, self.disc.variant) {
                (false, _) => Method::Tsne { perplexity: self.disc.perplexity, opt_sne: self.disc.opt_sne },
                (true, MapVariant::Standard) => Method::Umap { n_neighbors: self.disc.n_neighbors, min_dist: self.disc.min_dist },
                (true, MapVariant::Densmap) => Method::Densmap { n_neighbors: self.disc.n_neighbors, min_dist: self.disc.min_dist },
                (true, MapVariant::Pacmap) => Method::Pacmap { local: false },
                (true, MapVariant::Localmap) => Method::Pacmap { local: true },
                (true, MapVariant::Trimap) => Method::Trimap,
                (true, MapVariant::EmbedSom) => Method::EmbedSom,
                (true, MapVariant::Phate) => Method::Phate,
            },
            seed: self.disc.seed,
            clean: self.disc.clean.clone(),
        })
    }

    /// Pool the events and start the embedding on a worker thread.
    pub fn disc_run_embedding(&mut self) {
        if self.disc.is_busy() {
            return;
        }
        let req = match self.disc_request() {
            Ok(r) => r,
            Err(e) => {
                self.fail(e);
                return;
            }
        };
        match embed::build_input(&mut self.session, &req) {
            Ok(input) => {
                for n in &input.notes {
                    self.session.log.push(n.clone());
                }
                let label = input.request.method.label().to_string();
                self.disc.embed_job = Some(jobs::spawn(label, move || embed::run_embedding(&input).map(|xy| Embedding::assessed(input, xy))));
                self.status = "Embedding… (the interface stays usable)".into();
            }
            Err(e) => self.status = format!("Cannot embed: {e}"),
        }
    }

    /// Pool the events (no embedding) so clusters can be computed on their own.
    pub fn disc_pool_only(&mut self) -> bool {
        let req = match self.disc_request() {
            Ok(r) => r,
            Err(e) => {
                self.fail(e);
                return false;
            }
        };
        match embed::build_input(&mut self.session, &req) {
            Ok(input) => {
                self.disc_put_aside();
                for n in &input.notes {
                    self.session.log.push(n.clone());
                }
                { let session = &self.session; self.disc.thresholds = self.disc.thresholds_for(&input, &|c| session.fmo(c).map(|f| f.level)); }
                self.disc.input = Some(input);
                self.disc.clus = None;
                self.disc.look.reset(0);
                // the map belongs to the events it was made from: with new pooled events it is gone too (its
                // positions would be read against other events' rows and clusters)
                self.disc.emb = None;
                self.disc.range = None;
                self.disc.tex = None;
                self.disc.split_tex.clear();
                self.disc.cmp.reset();
                if self.disc.color == ColorBy::Changed {
                    self.disc.color = ColorBy::Density;
                }
                true
            }
            Err(e) => {
                self.fail(format!("Cannot pool events: {e}"));
                false
            }
        }
    }

    pub fn disc_run_clustering(&mut self) {
        if self.disc.is_busy() {
            return;
        }
        if self.disc.input.is_none() && !self.disc_pool_only() {
            return;
        }
        let input = self.disc.input.clone().unwrap();
        let auto = self.disc.k_auto && self.disc.cluster_method == ClusterMethod::FlowSom;
        let req = ClusterRequest { method: self.disc.cluster_method, k: if auto { 0 } else { self.disc.k }, scale: if self.disc.zscore { Scale::ZScore } else if self.disc.minmax { Scale::MinMax } else { Scale::None }, seed: self.disc.seed, sigma: self.disc.sigma };
        let label = req.method.label().to_string();
        self.disc.cluster_job = Some(jobs::spawn(label, move || embed::cluster(&input, &req)));
        self.status = "Clustering…".into();
    }

    /// The names the clusters get from their markers, by the naming method, rules and thresholds chosen.
    pub(super) fn names_by_markers(&self) -> Vec<String> {
        let (Some(input), Some(res)) = (&self.disc.input, &self.disc.clus) else { return vec![] };
        let rules: Vec<Rule> = self.rules_core();
        let tag = self.tag_of();
        embed::name_clusters(input, res, self.disc.name_method, &self.disc.thresholds, &rules, &tag)
    }

    /// Name every cluster by its markers, except those the user or an agent gave a name.
    pub(crate) fn disc_rename(&mut self) {
        let mut names = self.names_by_markers();
        for (&c, n) in &self.disc.look.given {
            if let Some(x) = names.get_mut(c) {
                *x = n.clone();
            }
        }
        if self.disc.clus.is_some() {
            self.disc.names = names;
        }
    }

    fn rules_core(&self) -> Vec<Rule> {
        self.disc.rules.iter().filter(|r| !r.clauses.is_empty()).map(|r| Rule { name: r.name.clone(), clauses: r.clauses.iter().map(|(c, p)| sf_core::discovery::Clause { channel: c.clone(), positive: *p }).collect() }).collect()
    }

    // ---- shared configuration panel ---------------------------------------------------------------

    fn disc_config(&mut self, ui: &mut egui::Ui, with_embedding: bool) {
        ui.label(RichText::new(if with_embedding { "Dimensionality reduction" } else { "Clustering" }).strong().size(16.0));
        theme::caption(ui, if with_embedding { "Pool equal numbers of events from each sample, embed them, then discover populations." } else { "Cluster the pooled events on their marker values; approve clusters as populations." });
        self.disc_shelf(ui);
        self.setup_section(ui, "Samples");
        ui.horizontal(|ui| {
            if ui.small_button("All").clicked() {
                self.disc.sel.iter_mut().for_each(|s| *s = true);
            }
            if ui.small_button("None").clicked() {
                self.disc.sel.iter_mut().for_each(|s| *s = false);
            }
            if ui.small_button("Untick control tubes").on_hover_text("Unstained, FMO, isotype, beads and single-stain tubes (by name). A biological 'Control' group is kept.").clicked() {
                for (i, s) in self.session.samples().iter().enumerate() {
                    if crate::positivity::is_control_sample(s) {
                        self.disc.sel[i] = false;
                    }
                }
            }
        });
        egui::ScrollArea::vertical().id_salt("disc_samples").max_height(130.0).show(ui, |ui| {
            for i in 0..self.session.samples().len() {
                let name = self.session.samples()[i].name.clone();
                let ctl = crate::positivity::is_control_sample(&self.session.samples()[i]);
                ui.horizontal(|ui| {
                    ui.checkbox(&mut self.disc.sel[i], name);
                    if ctl {
                        ui.label(RichText::new("control tube").size(11.0).color(theme::muted())).on_hover_text("Left out of the map by default: control tubes form islands of their own. Tick it to include it.");
                    }
                });
            }
        });
        ui.horizontal(|ui| {
            ui.label("Events per sample");
            ui.add(egui::DragValue::new(&mut self.disc.per_sample).range(100..=200_000).speed(100.0));
        });
        {
            let (ctx, samples, path) = (ui.ctx().clone(), self.ticked_samples(), self.disc.restrict.clone());
            if let Some(t) = self.tell_cells(&ctx, &samples, &path, Some(self.disc.per_sample as f64)) {
                if let Some(v) = super::tells::show(ui, &t, 0.0) {
                    self.disc.per_sample = ((v / 100.0).round() as usize * 100).clamp(100, 200_000);
                }
            }
        }
        // restrict to a population (by path) present in the first selected sample
        let first = self.disc.features_for;
        if let Some(si) = first {
            let paths: Vec<Vec<String>> = self.session.tree(si).self_and_descendants(sf_gating::GateTree::ROOT).unwrap_or_default().into_iter().skip(1).filter_map(|n| self.session.tree(si).path(n).ok()).collect();
            let cur = if self.disc.restrict.is_empty() { "All events".to_string() } else { self.disc.restrict.join(" ▸ ") };
            super::theme::combo("disc_restrict").width(240.0).selected_text(format!("Use: {cur}")).show_ui(ui, |ui| {
                if ui.selectable_label(self.disc.restrict.is_empty(), "All events").clicked() {
                    self.disc.restrict.clear();
                }
                for p in paths {
                    if ui.selectable_label(self.disc.restrict == p, p.join(" ▸ ")).clicked() {
                        self.disc.restrict = p;
                    }
                }
            });
        }
        self.setup_section(ui, "Clean-up (technical noise)");
        let mut dead = None;
        {
            let c = &mut self.disc.clean;
            ui.checkbox(&mut c.margins, "Margin / saturated events").on_hover_text("Events pinned at the top of a channel's range, or at zero on scatter");
            ui.checkbox(&mut c.debris, "Debris (low-FSC events below the cells)").on_hover_text("Removes the separate low forward-scatter population, if the sample has one. Every cell type above it is kept.");
            ui.checkbox(&mut c.doublets, "Doublets (FSC-A vs FSC-H)").on_hover_text("Drops events whose area is too large for their height");
            ui.checkbox(&mut c.flow_rate, "Flow-rate anomalies (Time)").on_hover_text("Removes time slices whose event rate is far from the median: clogs, bubbles, restarts");
            let mut dead_on = c.dead.is_some();
            let chans: Vec<String> = self.disc.features.iter().map(|(n, _)| n.clone()).collect();
            let session = &self.session;
            let guess = crate::qc_clean::guess_viability(&chans, &|ch| session.marker(ch));
            if ui.checkbox(&mut dead_on, "Dead cells (viability dye)").changed() {
                // no guess = an empty channel the user must choose; never another marker's channel
                c.dead = dead_on.then(|| crate::qc_clean::DeadSpec { channel: guess.clone().unwrap_or_default(), threshold: None });
            }
            if let Some(d) = c.dead.as_mut() {
                if d.channel.is_empty() {
                    ui.label(RichText::new("No channel looks like a viability dye: choose it below.").size(11.0).color(theme::warn()));
                }
                ui.horizontal(|ui| {
                    let shown = if d.channel.is_empty() { "choose the channel…".to_string() } else { self.session.channel_label(&d.channel) };
                    super::theme::combo("disc_dead_chan").width(150.0).selected_text(shown).show_ui(ui, |ui| {
                        let q = super::theme::param_search(ui, "disc_dead_chan", chans.len(), true);
                        for ch in chans.iter().filter(|c| super::theme::param_matches(&q, &[c.as_str(), &self.session.channel_label(c)])) {
                            ui.selectable_value(&mut d.channel, ch.clone(), self.session.channel_label(ch));
                        }
                    });
                    let mut manual = d.threshold.is_some();
                    if ui.checkbox(&mut manual, "limit").changed() {
                        d.threshold = if manual { Some(1000.0) } else { None };
                    }
                    if let Some(t) = d.threshold.as_mut() {
                        ui.add(egui::DragValue::new(t).speed(10.0));
                    }
                });
                theme::caption(ui, "Events at or above the limit are dead; automatic finds the edge of the live population.");
                dead = Some((d.channel.clone(), d.threshold));
            }
        }
        if let (Some((chan, Some(v))), Some(si)) = (dead, self.disc.features_for) {
            let path = self.disc.restrict.clone();
            if let Some(t) = self.tell_cut(&ui.ctx().clone(), si, &path, &chan, Some(v), false) {
                if let (Some(v), Some(d)) = (super::tells::show(ui, &t, 0.0), self.disc.clean.dead.as_mut()) {
                    d.threshold = Some(v);
                }
            }
        }
        self.setup_section(ui, "Markers");
        let q = theme::param_search(ui, "disc_feats", self.disc.features.len(), false);
        egui::ScrollArea::vertical().id_salt("disc_feats").max_height(220.0).show(ui, |ui| self.marker_checks(ui, &q));
        ui.horizontal(|ui| {
            ui.label("Transform");
            ui.radio_value(&mut self.disc.logicle, false, "arcsinh");
            ui.radio_value(&mut self.disc.logicle, true, "logicle").on_hover_text("The standard logicle (T 262144, W 0.5, M 4.5): spreads compensated data with negative values like the gating plots do");
        });
        if !self.disc.logicle {
            ui.horizontal(|ui| {
                ui.label("arcsinh cofactor");
                if ui.add(egui::DragValue::new(&mut self.disc.cofactor).range(0.0..=100_000.0).speed(1.0)).changed() {
                    self.disc.cofactor_basis = None; // typed by the user: no longer the one chosen from the data
                }
            });
            theme::caption(ui, "0 = no transform");
            let (first, path, v) = (self.disc.features.iter().find(|f| f.1).map(|f| f.0.clone()), self.disc.restrict.clone(), self.disc.cofactor);
            if let (Some(si), Some(chan)) = (self.disc.features_for, first) {
                if let Some(t) = self.tell_cofactor(&ui.ctx().clone(), si, &path, &chan, v) {
                    super::tells::show(ui, &t, 0.0);
                }
            }
        }
        if with_embedding {
            self.setup_section(ui, "Method");
            ui.horizontal_wrapped(|ui| {
                for (umap, variant, name) in [(true, MapVariant::Standard, "UMAP"), (true, MapVariant::Densmap, "densMAP"), (true, MapVariant::Pacmap, "PaCMAP"), (true, MapVariant::Localmap, "LocalMAP"), (true, MapVariant::Phate, "PHATE"), (false, MapVariant::Standard, "t-SNE")] {
                    let on = self.disc.umap == umap && (!umap || self.disc.variant == variant);
                    if ui.radio(on, name).clicked() {
                        (self.disc.umap, self.disc.variant) = (umap, variant);
                    }
                }
            });
            if self.disc.umap && matches!(self.disc.variant, MapVariant::Trimap | MapVariant::EmbedSom) {
                theme::caption(ui, "TriMap and EmbedSOM choose their own neighbours");
            } else if self.disc.umap && self.disc.variant == MapVariant::Phate {
                theme::caption(ui, "Keeps cells that change gradually on one path (activation, differentiation). It chooses its own neighbours.");
            } else if self.disc.umap && matches!(self.disc.variant, MapVariant::Pacmap | MapVariant::Localmap) {
                theme::caption(ui, "PaCMAP chooses its own neighbours (10 up to 10 000 events)");
            } else if self.disc.umap {
                ui.horizontal(|ui| {
                    ui.label("neighbours");
                    ui.add(egui::DragValue::new(&mut self.disc.n_neighbors).range(3..=200));
                    ui.label("min dist");
                    ui.add(egui::DragValue::new(&mut self.disc.min_dist).range(0.0..=1.0).speed(0.01));
                });
            } else {
                ui.horizontal(|ui| {
                    ui.label("perplexity");
                    ui.add(egui::DragValue::new(&mut self.disc.perplexity).range(2.0..=200.0).speed(0.5));
                });
                ui.checkbox(&mut self.disc.opt_sne, "opt-SNE stopping").on_hover_text("Belkina et al. 2019: early exaggeration ends when the KL divergence stops falling faster, and the run ends when it stops improving (up to 3000 iterations), instead of a fixed 250 + 500. Better for large maps.");
            }
        }
        let near = match (self.disc.umap, self.disc.variant) {
            (true, MapVariant::Standard | MapVariant::Densmap) => Some(self.disc.n_neighbors as f64),
            (false, _) => Some(self.disc.perplexity),
            _ => None,
        };
        if let (true, Some(v)) = (with_embedding, near) {
            let (samples, path) = (self.ticked_samples(), self.disc.restrict.clone());
            if let Some(t) = self.tell_near(&ui.ctx().clone(), &samples, &path, self.disc.per_sample as f64, v) {
                super::tells::show(ui, &t, 0.0);
            }
        }
        ui.horizontal(|ui| {
            ui.label("seed");
            ui.add(egui::DragValue::new(&mut self.disc.seed));
        });
        ui.add_space(6.0);
        if with_embedding {
            let busy = self.disc.embed_job.is_some();
            let label = if busy { format!("Running… {}", self.disc.job_label().unwrap_or_default()) } else { "Run embedding".to_string() };
            if ui.add_enabled(!self.disc.is_busy(), egui::Button::new(RichText::new(label).strong()).fill(theme::accent_dim()).min_size(egui::vec2(250.0, 32.0))).clicked() {
                self.disc_run_embedding();
            }
        } else if ui.add_enabled(!self.disc.is_busy(), egui::Button::new(RichText::new("Pool events").strong()).fill(theme::accent_dim()).min_size(egui::vec2(250.0, 30.0))).clicked() {
            self.disc_pool_only();
            if self.disc.input.is_some() {
                self.status = format!("Pooled {} events.", self.disc.input.as_ref().unwrap().n());
            }
        }
        if let Some(i) = &self.disc.input {
            theme::caption(ui, format!("{} events pooled from {} sample(s)", i.n(), i.request.samples.len()));
        }
    }

    // ---- clustering + naming + rules panel --------------------------------------------------------

    fn disc_discovery(&mut self, ui: &mut egui::Ui) {
        let list_here = self.module != super::Module::Clustering;
        if self.disc.emb.is_some() {
            theme::section(ui, "Compare");
            if ui.add(egui::Button::new("Compare on the map…").min_size(egui::vec2(240.0, 26.0))).on_hover_text("Cross entropy test between groups, samples, clusters or populations gated on the map, and the regions that changed between two groups").clicked() {
                self.disc.cmp.open = true;
            }
        }
        theme::section(ui, "Clusters");
        ui.horizontal(|ui| {
            super::theme::combo("clus_method").width(120.0).selected_text(self.disc.cluster_method.label()).show_ui(ui, |ui| {
                for m in ClusterMethod::ALL {
                    ui.selectable_value(&mut self.disc.cluster_method, m, m.label());
                }
            });
            if self.disc.cluster_method.uses_k() {
                ui.label("k");
                let auto = self.disc.k_auto && self.disc.cluster_method == ClusterMethod::FlowSom;
                ui.add_enabled(!auto, egui::DragValue::new(&mut self.disc.k).range(2..=100));
                if self.disc.cluster_method == ClusterMethod::FlowSom {
                    ui.checkbox(&mut self.disc.k_auto, "auto").on_hover_text("Choose the number of metaclusters by consensus clustering (lowest proportion of ambiguous pairs, PAC; Şenbabaoğlu et al. 2014), from 2 to 20");
                }
            }
        });
        ui.horizontal(|ui| {
            ui.label("Rescale markers");
            let mut mode = if self.disc.zscore { 1 } else if self.disc.minmax { 2 } else { 0 };
            ui.radio_value(&mut mode, 0, "no").on_hover_text("Recommended: cluster on the transformed marker values, the same distances the map uses");
            ui.radio_value(&mut mode, 1, "z-score").on_hover_text("Every marker to the same spread (SD): equal weight, but markers that are only noise are magnified too");
            ui.radio_value(&mut mode, 2, "min-max").on_hover_text("Every marker to 0..1 between its lowest and highest value: sensitive to a few extreme events");
            self.disc.zscore = mode == 1;
            self.disc.minmax = mode == 2;
        });
        let has_input = self.disc.input.is_some();
        if ui.add_enabled(!self.disc.is_busy(), egui::Button::new(if has_input { "Cluster the pooled events" } else { "Pool + cluster" }).min_size(egui::vec2(240.0, 28.0))).clicked() {
            self.disc_run_clustering();
        }
        let mut renamed = false;
        super::theme::combo("name_method").width(240.0).selected_text(self.disc.name_method.label()).show_ui(ui, |ui| {
            for m in NameMethod::ALL {
                renamed |= ui.selectable_value(&mut self.disc.name_method, m, m.label()).changed();
            }
        });
        if renamed {
            self.disc_rename();
        }
        let n_clusters = self.disc.clus.as_ref().map_or(0, |c| c.n_clusters);
        if n_clusters > 0 {
            let actual = self.disc.clus.as_ref().unwrap().actual;
            theme::caption(ui, format!("{} · named by marker medians · unclustered events are not listed", actual.label()));
            let sep = self.disc.clus.as_ref().unwrap().separation;
            ui.label(RichText::new(format!("Separation {sep:.2} — {}", embed::separation_verdict(sep))).size(11.0).color(if sep < 0.15 { theme::warn() } else if sep < 0.35 { theme::text() } else { theme::good() }))
                .on_hover_text("Mean silhouette of a subsample, in the space the clusters were found in. k-means and FlowSOM always return the number of clusters asked for, whether or not the data has that many groups; this says how real they are. Colour the map by Sample to see whether a cluster is just one tube.");
            // what the method decided or left out (FlowGrid's noise, the Bayesian mixture's empty components)
            let (notes, conf) = { let c = self.disc.clus.as_ref().unwrap(); (c.notes.clone(), c.confidence.clone()) };
            for n in &notes {
                ui.label(RichText::new(n).size(11.0).color(theme::muted()));
            }
            if let Some(conf) = conf.filter(|c| !c.is_empty()) {
                let low = conf.iter().filter(|&&p| p < 0.8).count();
                ui.label(RichText::new(format!("Assignment confidence: median {:.2}; {:.1} % of events below 0.8", sf_core::stats::median(&conf), 100.0 * low as f64 / conf.len() as f64)).size(11.0).color(if low * 10 > conf.len() { theme::warn() } else { theme::muted() }))
                    .on_hover_text("The Bayesian mixture gives every event the probability of belonging to its cluster. Many events below 0.8 means clusters overlap: those events sit between populations.");
            }
            if list_here {
                egui::ScrollArea::vertical().id_salt("clus_list").max_height(260.0).show(ui, |ui| self.cluster_rows(ui));
                ui.horizontal(|ui| {
                    if ui.small_button("Tick all").clicked() {
                        self.disc_tick(&(0..n_clusters).collect::<Vec<_>>(), true);
                    }
                    if ui.small_button("Untick all").clicked() {
                        self.disc_tick(&(0..n_clusters).collect::<Vec<_>>(), false);
                    }
                });
            }
            if ui.button("Compare clusters between groups…").on_hover_text("How common each cluster is in every sample, by sample group, with a test between the groups").clicked() {
                self.disc.by_group_open = true;
            }
        }
        // ---- rules (label-based discovery)
        theme::section(ui, "Name cells");
        let (si, inside) = (self.disc.sel.iter().position(|x| *x).unwrap_or(0), self.disc.restrict.clone());
        for w in [super::sheet::Work::ClusterTree, super::sheet::Work::NameCells, super::sheet::Work::Trajectory] {
            self.sheet_button(ui, w, si, &inside);
        }
        theme::section(ui, "Marker rules");
        theme::caption(ui, "A rule is an AND of marker +/- calls against the thresholds below. It is evaluated on events, independent of clustering.");
        if let Some(input) = self.disc.input.clone() {
            let mut open_for = None;
            let tf = input.request.transform;
            let n_unset = input.request.features.iter().filter(|f| !self.disc.thresholds.contains_key(*f)).count();
            let header = if n_unset > 0 { format!("Thresholds ({n_unset} not set)") } else { "Thresholds".to_string() };
            egui::CollapsingHeader::new(header).id_salt("disc_thresholds").default_open(n_unset > 0 && !self.disc.rules.is_empty()).show(ui, |ui| {
                theme::caption(ui, "Positive = above the threshold, in raw channel units (MFI). A marker with no threshold is never called positive. 'controls…' sets it against unstained / FMO / single-stain tubes: the threshold to report. 'auto' splits the pooled samples (Otsu), which is a guess. An FMO line set in a graph window is used when there is one.");
                for (j, f) in input.request.features.iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(self.session.marker(f).unwrap_or_else(|| short_name(f))).size(12.0)).on_hover_text(f.as_str());
                        match self.disc.thresholds.get(f).copied() {
                            Some(t) => {
                                // edited in raw units; stored in the map's transformed units
                                let mut raw = tf.invert(t);
                                let speed = (raw.abs() * 0.01).max(1.0);
                                if ui.add(egui::DragValue::new(&mut raw).speed(speed).max_decimals(1)).changed() {
                                    self.disc.thresholds.insert(f.clone(), tf.apply(raw));
                                    self.disc.thr_basis.insert(f.clone(), "typed".into());
                                    renamed = true;
                                }
                                if ui.small_button("✕").on_hover_text("Clear: the marker is then never called positive").clicked() {
                                    self.disc.thresholds.remove(f);
                                    self.disc.thr_basis.remove(f);
                                    renamed = true;
                                }
                            }
                            None => {
                                ui.label(RichText::new("not set").size(11.0).color(theme::warn()));
                            }
                        }
                        if ui.small_button("auto").on_hover_text("Otsu split of the pooled samples of this marker: a guess, not control-derived").clicked() {
                            self.disc.thresholds.insert(f.clone(), stats::otsu(&input.column(j)));
                            self.disc.thr_basis.insert(f.clone(), "Otsu split of the pooled samples (a guess)".into());
                            renamed = true;
                        }
                        if ui.small_button("controls…").on_hover_text("Set it against unstained / FMO / single-stain controls, with their histograms").clicked() {
                            open_for = Some(f.clone());
                        }
                        let basis = self.disc.thr_basis.get(f).cloned().unwrap_or_default();
                        let (tag, colour) = if basis.starts_with("controls") {
                            ("✔ controls", theme::good())
                        } else if basis.starts_with("FMO") {
                            ("✔ FMO line", theme::good())
                        } else if basis.starts_with("Otsu") {
                            ("pooled guess", theme::warn())
                        } else if basis == "typed" {
                            ("typed", theme::muted())
                        } else {
                            ("", theme::muted())
                        };
                        if !tag.is_empty() {
                            ui.label(RichText::new(tag).size(11.0).color(colour)).on_hover_text(basis);
                        }
                    });
                }
            });
            if let Some(f) = open_for {
                self.open_positivity(&f);
            }
            if renamed {
                self.disc_rename();
            }
            let feats = input.request.features.clone();
            // a marker named in Channel markers is shown by its name (IgD+), the channel in the tooltip
            let label: std::collections::HashMap<String, String> = feats.iter().map(|f| (f.clone(), self.session.marker(f).unwrap_or_else(|| short_name(f)))).collect();
            let label_of = |c: &str| label.get(c).cloned().unwrap_or_else(|| short_name(c));
            let mut remove = None;
            for (ri, r) in self.disc.rules.iter_mut().enumerate() {
                ui.horizontal_wrapped(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut r.name).desired_width((ui.available_width() * 0.45).clamp(90.0, 220.0))).on_hover_text(r.name.as_str());
                    ui.label("=");
                    let mut drop_clause = None;
                    for (ci, (c, pos)) in r.clauses.iter_mut().enumerate() {
                        if theme::toggle(ui, *pos, format!("{}{}", label_of(c), if *pos { "+" } else { "−" })).on_hover_text(format!("{c}: click to switch + / −")).clicked() {
                            *pos = !*pos;
                        }
                        if ui.add(egui::Button::new(RichText::new("×").color(theme::muted())).frame(false)).clicked() {
                            drop_clause = Some(ci);
                        }
                    }
                    if let Some(ci) = drop_clause {
                        r.clauses.remove(ci);
                    }
                    ui.menu_button("+ marker", |ui| {
                        let q = theme::param_search(ui, "rule_marker", feats.len(), true);
                        for f in feats.iter().filter(|f| theme::param_matches(&q, &[f.as_str(), &label_of(f)])) {
                            if ui.button(label_of(f)).on_hover_text(f.as_str()).clicked() {
                                r.clauses.push((f.clone(), true));
                                ui.close_menu();
                            }
                        }
                    });
                    if ui.small_button("delete rule").clicked() {
                        remove = Some(ri);
                    }
                });
            }
            if let Some(ri) = remove {
                self.disc.rules.remove(ri);
            }
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.disc.new_rule).hint_text("new rule name").desired_width(120.0));
                if ui.button("Add rule").clicked() && !self.disc.new_rule.trim().is_empty() {
                    self.disc.rules.push(RuleUi { name: self.disc.new_rule.trim().to_string(), clauses: vec![] });
                    self.disc.new_rule.clear();
                }
            });
            let rules = self.rules_core();
            if !rules.is_empty() {
                let counts = sf_core::discovery::counts(&input.feats, input.n(), &input.request.features, &rules, &self.disc.thresholds);
                for (i, (name, c)) in counts.iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(format!("{name}: {c} events ({:.1}%)", 100.0 * *c as f64 / input.n().max(1) as f64)).size(12.0));
                        if ui.small_button("colour").clicked() {
                            self.disc.color = ColorBy::Rule(i);
                            self.disc.tex = None;
                        }
                    });
                }
                ui.horizontal(|ui| {
                    if ui.button("Approve all rules (pooled events)").clicked() {
                        self.disc_approve_rules(Scope::Embedded);
                    }
                    if ui.button("Approve all rules (whole files)").clicked() {
                        self.disc_approve_rules(Scope::FullFile);
                    }
                });
            }
        } else {
            theme::caption(ui, "Pool events first.");
        }
    }

    /// The colour of every pooled event for the current "colour by", or `None` for density.
    fn split_colours(&self, emb: &Embedding) -> Option<Vec<[u8; 3]>> {
        (self.disc.color != ColorBy::Density).then(|| self.point_colours(emb).iter().map(|c| [c.r(), c.g(), c.b()]).collect())
    }

    /// The cluster-by-group table as tab-separated text (what "Copy" puts on the clipboard).
    pub fn clusters_by_group_text(&self) -> Option<String> {
        let (input, res) = (self.disc.input.as_ref()?, self.disc.clus.as_ref()?);
        let (groups, rows) = embed::clusters_by_group_in(&self.session, input, res, self.disc.test_groups.as_deref());
        let mut t = format!("cluster\t{}\tp\tp x clusters\n", groups.iter().map(|g| format!("{g} mean %\t{g} SD\t{g} n")).collect::<Vec<_>>().join("\t"));
        for r in &rows {
            let name = self.disc.names.get(r.cluster).cloned().unwrap_or_else(|| format!("Cluster {}", r.cluster + 1));
            let cells: Vec<String> = r.percents.iter().map(|v| format!("{:.3}\t{:.3}\t{}", stats::mean(v), if v.len() > 1 { stats::sd(v) } else { 0.0 }, v.len())).collect();
            t += &format!("{name}\t{}\t{}\t{}\n", cells.join("\t"), r.p.map_or(String::new(), |p| format!("{p:.5}")), r.p_adjusted.map_or(String::new(), |p| format!("{p:.5}")));
        }
        Some(t)
    }

    /// Marker levels inside each cluster by group, cached until the clusters or the groups change.
    pub fn markers_by_group(&mut self) -> Option<(Vec<String>, Vec<embed::MarkerRow>)> {
        use std::hash::{Hash, Hasher};
        let (input, res) = (self.disc.input.as_ref()?, self.disc.clus.as_ref()?);
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (input.n(), input.d(), res.n_clusters, &res.counts, input.request.seed, &input.request.samples).hash(&mut h);
        for g in &self.session.groups {
            (g.name.as_str(), self.session.member_indices(&g.name)).hash(&mut h);
        }
        self.disc.test_groups.hash(&mut h);
        let key = h.finish();
        if self.disc.marker_rows.as_ref().map(|c| c.0) != Some(key) {
            let (g, r) = embed::markers_by_group_in(&self.session, input, res, self.disc.test_groups.as_deref());
            self.disc.marker_rows = Some((key, g, r));
        }
        self.disc.marker_rows.as_ref().map(|c| (c.1.clone(), c.2.clone()))
    }

    /// The marker-level table as tab-separated text (every cluster and marker; what "Copy" puts on the clipboard).
    pub fn markers_by_group_text(&mut self) -> Option<String> {
        self.markers_by_group_text_for(true)
    }

    /// The marker levels by group; with `all` false only the rows whose group difference passes p x tests < 0.05
    /// (else the 10 smallest p), and a line saying how many were left out (ALTRA-29: 180 rows for 12 x 15 x 4).
    pub fn markers_by_group_text_for(&mut self, all: bool) -> Option<String> {
        let (groups, mut rows) = self.markers_by_group()?;
        let total = rows.len();
        if !all {
            let signif: Vec<_> = rows.iter().filter(|r| r.p_adjusted.is_some_and(|p| p < 0.05)).cloned().collect();
            rows = if signif.is_empty() {
                let mut tested: Vec<_> = rows.iter().filter(|r| r.p.is_some()).cloned().collect();
                tested.sort_by(|a, b| a.p.unwrap_or(1.0).total_cmp(&b.p.unwrap_or(1.0)));
                tested.truncate(10);
                tested
            } else {
                signif
            };
        }
        let shown = rows.len();
        let feats = self.disc.input.as_ref()?.request.features.clone();
        let mut t = format!("cluster\tmarker\t{}\tp\tp x tests\n", groups.iter().map(|g| format!("{g} mean of sample medians\t{g} SD\t{g} n\t{g} left out")).collect::<Vec<_>>().join("\t"));
        for r in &rows {
            let name = self.disc.names.get(r.cluster).cloned().unwrap_or_else(|| format!("Cluster {}", r.cluster + 1));
            let cells: Vec<String> = r.medians.iter().zip(&r.too_few).map(|(v, few)| format!("{}\t{}\t{}\t{few}", if v.is_empty() { String::new() } else { format!("{:.2}", stats::mean(v)) }, if v.len() > 1 { format!("{:.2}", stats::sd(v)) } else { String::new() }, v.len())).collect();
            t += &format!("{name}\t{}\t{}\t{}\t{}\n", self.session.channel_label(&feats[r.marker]), cells.join("\t"), r.p.map_or(String::new(), |p| format!("{p:.5}")), r.p_adjusted.map_or(String::new(), |p| format!("{p:.5}")));
        }
        // one cluster can hold DIFFERENT cells in different groups (a population missing in one group is filled by its
        // nearest neighbours): a marker level that differs several-fold between groups is a warning, not a finding
        let mut odd = Vec::new();
        for r in &rows {
            let means: Vec<f64> = r.medians.iter().filter(|v| !v.is_empty()).map(|v| stats::mean(v)).collect();
            let (lo, hi) = (means.iter().copied().fold(f64::INFINITY, f64::min), means.iter().copied().fold(f64::NEG_INFINITY, f64::max));
            if means.len() >= 2 && lo > 0.0 && hi / lo >= 2.0 {
                let name = self.disc.names.get(r.cluster).cloned().unwrap_or_else(|| format!("Cluster {}", r.cluster + 1));
                odd.push(format!("{name}: {} {:.0} vs {:.0} ({:.1}-fold)", self.session.channel_label(&feats[r.marker]), hi, lo, hi / lo));
            }
        }
        if !odd.is_empty() {
            let n = odd.len();
            odd.truncate(6);
            t += &format!("Caution: {n} cluster/marker level(s) differ 2-fold or more between the groups — such a cluster may hold different cells in each group (look with view_map split by group, or cluster with more clusters): {}{}\n", odd.join("; "), if n > 6 { "; ..." } else { "" });
        }
        if shown < total {
            t += &format!("{shown} of {total} cluster/marker rows shown ({}); all_markers true lists every row.\n", if rows.iter().all(|r| r.p_adjusted.is_some_and(|p| p < 0.05)) && shown > 0 { "those with p x tests < 0.05" } else { "none passes p x tests < 0.05: the smallest p" });
        }
        Some(t)
    }

    fn marker_levels_ui(&mut self, ui: &mut egui::Ui, copy: &mut bool) {
        let Some((groups, rows)) = self.markers_by_group() else { return };
        let feats = self.disc.input.as_ref().map(|i| i.request.features.clone()).unwrap_or_default();
        theme::caption(ui, format!("Each sample's value is the median of the marker over its own pooled events in the cluster, in raw channel units (MFI), so every sample counts once. A sample with fewer than {} events in a cluster is left out there. Mean ± SD of the sample medians per group; n = samples.", embed::MIN_EVENTS_FOR_MEDIAN));
        ui.horizontal(|ui| {
            ui.label("Marker");
            let shown = self.disc.by_group_marker.and_then(|j| feats.get(j)).map_or("All markers".to_string(), |f| short_name(f));
            super::theme::combo("bg_marker").width(160.0).selected_text(shown).show_ui(ui, |ui| {
                ui.selectable_value(&mut self.disc.by_group_marker, None, "All markers");
                let q = super::theme::param_search(ui, "bg_marker", feats.len(), true);
                for (j, f) in feats.iter().enumerate().filter(|(_, f)| super::theme::param_matches(&q, &[f.as_str(), &short_name(f)])) {
                    ui.selectable_value(&mut self.disc.by_group_marker, Some(j), short_name(f));
                }
            });
            ui.checkbox(&mut self.disc.by_group_signif, "only p × tests < 0.05");
        });
        let tested = rows.iter().filter(|r| r.p.is_some()).count();
        if tested == 0 {
            ui.label(RichText::new("No test is given: every group needs at least two samples with enough events in the cluster.").color(theme::warn()));
        }
        let fmt = |p: Option<f64>| p.map_or("—".to_string(), |p| if p < 0.001 { "< 0.001".into() } else { format!("{p:.3}") });
        let shown: Vec<&embed::MarkerRow> = rows.iter().filter(|r| self.disc.by_group_marker.map_or(true, |j| r.marker == j) && (!self.disc.by_group_signif || r.p_adjusted.map_or(false, |p| p < 0.05))).collect();
        egui::ScrollArea::both().max_height(420.0).show(ui, |ui| {
            egui::Grid::new("markers_by_group").striped(true).spacing([14.0, 3.0]).show(ui, |ui| {
                for h in ["Cluster", "Marker"] {
                    ui.label(RichText::new(h).size(11.0).color(theme::muted()));
                }
                for g in &groups {
                    ui.label(RichText::new(format!("{g} MFI")).size(11.0).color(theme::muted()));
                }
                ui.label(RichText::new("p").size(11.0).color(theme::muted()));
                ui.label(RichText::new("p × tests").size(11.0).color(theme::muted()));
                ui.end_row();
                for r in &shown {
                    ui.label(self.disc.names.get(r.cluster).cloned().unwrap_or_else(|| format!("Cluster {}", r.cluster + 1)));
                    ui.label(short_name(&feats[r.marker]));
                    for (v, few) in r.medians.iter().zip(&r.too_few) {
                        let text = if v.is_empty() { "—".to_string() } else { format!("{:.0} ± {:.0}  (n {})", stats::mean(v), if v.len() > 1 { stats::sd(v) } else { 0.0 }, v.len()) };
                        let l = ui.label(RichText::new(text).monospace());
                        if *few > 0 {
                            l.on_hover_text(format!("{few} sample(s) left out: fewer than {} events in this cluster", embed::MIN_EVENTS_FOR_MEDIAN));
                        }
                    }
                    ui.label(RichText::new(fmt(r.p)).monospace());
                    ui.label(RichText::new(fmt(r.p_adjusted)).monospace().color(if r.p_adjusted.map_or(false, |p| p < 0.05) { theme::good() } else { theme::text() }));
                    ui.end_row();
                }
            });
        });
        theme::caption(ui, format!("p: two-sided {} on the per-sample medians. p × tests: the same multiplied by the {tested} cluster × marker rows tested (Bonferroni). With few samples per group even a real shift cannot reach a small p.", if groups.len() == 2 { "Mann-Whitney" } else { "Kruskal-Wallis" }));
        if ui.button("Copy table (every cluster and marker)").clicked() {
            *copy = true;
        }
    }

    /// Window: each cluster's share of every sample, by group, with a test.
    pub(super) fn clusters_by_group_window(&mut self, ctx: &egui::Context) {
        if !self.disc.by_group_open {
            return;
        }
        let (Some(input), Some(res)) = (self.disc.input.clone(), self.disc.clus.clone()) else {
            self.disc.by_group_open = false;
            return;
        };
        let (groups, rows) = embed::clusters_by_group_in(&self.session, &input, &res, self.disc.test_groups.as_deref());
        let mut open = true;
        let (mut copy, mut copy_markers) = (false, false);
        egui::Window::new("Clusters between groups").open(&mut open).collapsible(false).resizable(true).default_width(620.0).show(ctx, |ui| {
            if groups.len() < 2 {
                ui.label(RichText::new("This needs at least two sample groups that contain pooled samples.").color(theme::warn()));
                theme::caption(ui, "Make groups (for example Control and Treated) in Workstation ▸ Populations ▸ Groups.");
                if ui.button("Open the group manager").clicked() {
                    self.open_group_manager(crate::session::ALL_SAMPLES);
                }
                return;
            }
            ui.horizontal(|ui| {
                if theme::toggle(ui, !self.disc.by_group_markers, "Cluster sizes").clicked() {
                    self.disc.by_group_markers = false;
                }
                if theme::toggle(ui, self.disc.by_group_markers, "Marker levels").on_hover_text("A change of phenotype inside a cluster: the same cells, more or less of a marker").clicked() {
                    self.disc.by_group_markers = true;
                }
            });
            if self.disc.by_group_markers {
                self.marker_levels_ui(ui, &mut copy_markers);
                return;
            }
            theme::caption(ui, "Each sample's value is the percentage of its own pooled events in the cluster, so every sample counts once. Mean ± SD per group; n = samples.");
            let tested = rows.iter().any(|r| r.p.is_some());
            if !tested {
                ui.label(RichText::new("No test is given: every group needs at least two samples.").color(theme::warn()));
            }
            egui::ScrollArea::both().max_height(420.0).show(ui, |ui| {
                egui::Grid::new("clus_by_group").striped(true).spacing([14.0, 3.0]).show(ui, |ui| {
                    ui.label(RichText::new("Cluster").size(11.0).color(theme::muted()));
                    for g in &groups {
                        ui.label(RichText::new(format!("{g} %")).size(11.0).color(theme::muted()));
                    }
                    ui.label(RichText::new("p").size(11.0).color(theme::muted()));
                    ui.label(RichText::new("p × clusters").size(11.0).color(theme::muted()));
                    ui.end_row();
                    for r in &rows {
                        ui.label(self.disc.names.get(r.cluster).cloned().unwrap_or_else(|| format!("Cluster {}", r.cluster + 1)));
                        for v in &r.percents {
                            ui.label(RichText::new(format!("{:.1} ± {:.1}  (n {})", stats::mean(v), if v.len() > 1 { stats::sd(v) } else { 0.0 }, v.len())).monospace());
                        }
                        let fmt = |p: Option<f64>| p.map_or("—".to_string(), |p| if p < 0.001 { "< 0.001".into() } else { format!("{p:.3}") });
                        ui.label(RichText::new(fmt(r.p)).monospace());
                        ui.label(RichText::new(fmt(r.p_adjusted)).monospace().color(if r.p_adjusted.map_or(false, |p| p < 0.05) { theme::good() } else { theme::text() }));
                        ui.end_row();
                    }
                });
            });
            theme::caption(ui, format!("p: two-sided {} on the per-sample percentages. p × clusters: the same multiplied by the {} clusters tested (Bonferroni), which is the one to read when looking across the whole table. With few samples per group even a real difference cannot reach a small p.", if groups.len() == 2 { "Mann-Whitney" } else { "Kruskal-Wallis" }, rows.len()));
            if ui.button("Copy table").clicked() {
                copy = true;
            }
        });
        if copy {
            if let Some(t) = self.clusters_by_group_text() {
                ctx.copy_text(t);
                self.status = "Cluster-by-group table copied.".into();
            }
        }
        if copy_markers {
            if let Some(t) = self.markers_by_group_text() {
                ctx.copy_text(t);
                self.status = "Marker levels by group copied.".into();
            }
        }
        self.disc.by_group_open = open;
    }

    /// The two different panels to subtract, if the split has at least two.
    fn diff_pair(&self, n: usize) -> Option<(usize, usize)> {
        let (a, b) = self.disc.diff;
        (n >= 2 && a < n && b < n && a != b).then_some((a, b))
    }

    /// The colours that name something on the map (rules, clusters, samples), for legends.
    pub fn rules_legend(&self) -> Vec<(String, [u8; 3])> {
        let c = |k: usize| {
            let p = PALETTE[k % PALETTE.len()];
            [p.r(), p.g(), p.b()]
        };
        let mut v: Vec<(String, [u8; 3])> = self.rules_core().into_iter().enumerate().map(|(k, r)| (r.name, c(k))).collect();
        v.push(("no rule".into(), [200, 200, 200]));
        v
    }

    fn legend_entries(&self) -> Vec<(String, [u8; 3])> {
        let c = |k: usize| {
            let p = PALETTE[k % PALETTE.len()];
            [p.r(), p.g(), p.b()]
        };
        match self.disc.color {
            ColorBy::AllRules => self.rules_legend(),
            ColorBy::Cluster => self.disc.clus.as_ref().map(|cl| (0..cl.n_clusters).map(|k| (self.disc.names.get(k).cloned().unwrap_or_else(|| format!("Cluster {}", k + 1)), c(k))).collect()).unwrap_or_default(),
            ColorBy::Sample => self.disc.input.as_ref().map(|i| {
                let mut seen: Vec<usize> = i.rows.iter().map(|r| r.0).collect();
                seen.sort_unstable();
                seen.dedup();
                seen.into_iter().map(|s| (self.session.sample(s).name.trim_end_matches(".fcs").to_string(), c(s))).collect()
            }).unwrap_or_default(),
            // backgating: the populations that hold pooled events, with their counts, then the events in no gate
            ColorBy::Population => match &self.disc.pop_labels {
                Some((_, names, labels)) => {
                    let mut count = vec![0usize; names.len()];
                    let mut none = 0usize;
                    for l in labels {
                        match l {
                            Some(k) if *k < count.len() => count[*k] += 1,
                            _ => none += 1,
                        }
                    }
                    let mut v: Vec<(String, [u8; 3])> = names.iter().enumerate().filter(|(k, _)| count[*k] > 0).map(|(k, n)| (format!("{n} ({})", count[k]), c(k))).collect();
                    v.push((format!("in no gate ({none})"), [200, 200, 200]));
                    v
                }
                None => vec![],
            },
            ColorBy::Changed => match &self.disc.cmp.changed {
                Some((_, a, b)) => vec![
                    (format!("mostly {a}"), [0x21, 0x66, 0xAC]),
                    (format!("more {a}"), [0x67, 0xA9, 0xCF]),
                    ("as mixed as expected".into(), [0xC8, 0xC8, 0xC8]),
                    (format!("more {b}"), [0xEF, 0x8A, 0x62]),
                    (format!("mostly {b}"), [0xB2, 0x18, 0x2B]),
                ],
                None => vec![],
            },
            ColorBy::Reliability => match self.disc.emb.as_ref().and_then(|e| e.quality.as_ref()) {
                Some(q) => {
                    let n = q.reliability.len().max(1) as f64;
                    let bad = q.reliability.iter().filter(|&&r| r < sf_core::embedmetrics::UNRELIABLE).count();
                    vec![
                        (format!("unreliable: under {:.0}% of neighbours kept ({bad} events, {:.1}%)", 100.0 * sf_core::embedmetrics::UNRELIABLE, 100.0 * bad as f64 / n), reliability_colour(0.0)),
                        ("partly kept".into(), reliability_colour(0.7)),
                        ("neighbours kept".into(), reliability_colour(1.0)),
                    ]
                }
                None => vec![],
            },
            // the colour scale of a marker: its 1st to 99th percentile on the map's transform
            ColorBy::Marker(j) => match self.disc.input.as_ref().and_then(|i| i.request.features.get(j).cloned()) {
                Some(f) => {
                    let label = self.session.channel_label(&f);
                    let rgb = |t: f64| crate::density::pseudocolor(t);
                    vec![(format!("{label}: low (1st percentile)"), rgb(0.0)), ("middle".into(), rgb(0.5)), (format!("{label}: high (99th percentile)"), rgb(1.0))]
                }
                None => vec![],
            },
            _ => vec![],
        }
    }

    /// The single map as a figure with its colours and a legend (for export and tests).
    pub fn single_map_figure(&self, px: usize) -> Option<crate::figure::Figure> {
        use crate::figure::{Align, Item, Text, VAlign};
        let emb = self.disc.emb.as_ref()?;
        let range = self.disc.range?;
        let all: Vec<usize> = (0..emb.input.n()).collect();
        let cols = self.split_colours(emb);
        let img = crate::map_split::panel_rgb(&emb.xy, &all, cols.as_deref(), range, px, px);
        let panel = crate::map_split::MapPanel { title: "All pooled events".into(), events: all, available: emb.input.n() };
        let title = emb.input.request.method.label().to_string();
        let note = format!("colour: {}", self.color_label());
        let mut fig = crate::map_split::split_figure(&title, &note, &[panel], &[img], px, 1);
        let legend = self.legend_entries();
        if !legend.is_empty() {
            let (x0, mut y) = (fig.width + 6.0, 60.0);
            let w = 10.0 + legend.iter().map(|(n, _)| crate::figure::text_width(n, 7.5, false)).fold(0.0, f32::max) + 14.0;
            let mut grown = crate::figure::Figure::new(fig.width + w + 10.0, fig.height.max(60.0 + 11.0 * legend.len() as f32 + 10.0));
            grown.place(fig, 0.0, 0.0);
            fig = grown;
            for (name, c) in legend {
                fig.push(Item::Rect { x: x0, y: y - 3.5, w: 7.0, h: 7.0, fill: Some([c[0], c[1], c[2], 255]), stroke: None });
                fig.push(Item::Text(Text::new(x0 + 11.0, y, name, 7.5).align(Align::Left, VAlign::Middle).color([40, 40, 40, 255])));
                y += 11.0;
            }
        }
        Some(fig)
    }

    /// Save the map shown (single or split) as PDF, SVG or PNG by the extension.
    pub fn save_map(&self, path: &std::path::Path) -> Result<String, String> {
        if self.disc.split != crate::map_split::SplitBy::Off {
            return self.save_split_map(path);
        }
        let fig = self.single_map_figure(640).ok_or("make a map first")?;
        super::plot_export::save_figure(&fig, path, 300.0, "StreamFLOW map")?;
        Ok(format!("Saved {}", path.display()))
    }

    /// The split panels the user has not hidden.
    fn shown_panels(&self, emb: &Embedding) -> Vec<crate::map_split::MapPanel> {
        crate::map_split::split_panels(&self.session, &emb.input, self.disc.split).into_iter().filter(|p| !self.disc.split_hidden.contains(&p.title)).collect()
    }

    /// The split map as a figure (for export and tests): `None` when there is nothing to split.
    pub fn split_map_figure(&self, px: usize) -> Option<crate::figure::Figure> {
        use crate::map_split::{panel_rgb, split_figure, split_panels};
        let emb = self.disc.emb.as_ref()?;
        let range = self.disc.range?;
        let _ = split_panels;
        let panels = self.shown_panels(emb);
        if panels.is_empty() {
            return None;
        }
        let cols = self.split_colours(emb);
        let mut panels = panels;
        let mut images: Vec<Vec<u8>> = panels.iter().map(|p| panel_rgb(&emb.xy, &p.events, cols.as_deref(), range, px, px)).collect();
        if let Some((a, b)) = self.diff_pair(panels.len()) {
            images.push(crate::map_split::difference_rgb(&emb.xy, &panels[a].events, &panels[b].events, range, px, px));
            panels.push(crate::map_split::MapPanel { title: format!("{} minus {} (log fold change: red = more in {}, blue = more in {}, full colour = 4x or more)", panels[a].title, panels[b].title, panels[a].title, panels[b].title), events: vec![], available: 0 });
        }
        let title = format!("{} · {}", emb.input.request.method.label(), self.disc.split.label().to_lowercase());
        let note = format!("{} events in every panel (thinned evenly to the smallest), shared axes · colour: {}", panels[0].events.len(), self.color_label());
        Some(split_figure(&title, &note, &panels, &images, px, (panels.len() as f32).sqrt().ceil() as usize))
    }

    /// Save the split map as PDF, SVG or PNG (by the extension chosen).
    pub fn save_split_map(&self, path: &std::path::Path) -> Result<String, String> {
        let fig = self.split_map_figure(480).ok_or("there is nothing to split yet")?;
        super::plot_export::save_figure(&fig, path, 300.0, "StreamFLOW split map")?;
        Ok(format!("Saved {}", path.display()))
    }

    /// One panel per group or per sample, on the same axes, with the same number of events in each.
    fn split_view(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, emb: &Embedding, range: Range) {
        use crate::map_split::{panel_rgb, split_panels, SplitBy};
        let every = split_panels(&self.session, &emb.input, self.disc.split);
        // which panels to show: a tick per group / sample (at least one stays)
        if every.len() > 1 {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Show").size(11.0).strong().color(theme::muted()));
                for p in &every {
                    let mut on = !self.disc.split_hidden.contains(&p.title);
                    if ui.checkbox(&mut on, RichText::new(&p.title).size(11.5)).changed() {
                        if on {
                            self.disc.split_hidden.remove(&p.title);
                        } else if every.iter().filter(|q| !self.disc.split_hidden.contains(&q.title)).count() > 1 {
                            self.disc.split_hidden.insert(p.title.clone());
                        }
                    }
                }
            });
        }
        let panels: Vec<crate::map_split::MapPanel> = every.into_iter().filter(|p| !self.disc.split_hidden.contains(&p.title)).collect();
        if panels.is_empty() {
            ui.add_space(30.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new(if self.disc.split == SplitBy::Group { "There are no sample groups yet." } else { "No pooled events to show." }).color(theme::muted()).size(15.0));
                if self.disc.split == SplitBy::Group {
                    theme::caption(ui, "Make groups (for example Control and Treated) and put the samples in them: Workstation ▸ Populations ▸ Groups.");
                    if ui.button("Open the group manager").clicked() {
                        self.open_group_manager(crate::session::ALL_SAMPLES);
                    }
                }
            });
            return;
        }
        ui.horizontal_wrapped(|ui| {
            let export = ui.button("Export…").on_hover_text("This comparison as PNG, TIFF, WebP, SVG or PDF at any size and resolution").clicked();
            theme::caption(ui, format!("{} events in every panel, thinned evenly to the smallest, on shared axes: a denser region in one panel is a real difference, not a bigger file. Gating is done on the single map.", panels[0].events.len()));
            if export {
                super::picture::ask(ui.ctx(), super::picture::Ask::Export("split map".into()));
            }
        });
        const PX: usize = 320;
        let key = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            (self.disc.split, self.disc.diff, format!("{:?}", self.disc.color), emb.input.n(), self.disc.clus.as_ref().map(|c| c.n_clusters), range.x0.to_bits(), range.x1.to_bits(), range.y0.to_bits(), range.y1.to_bits()).hash(&mut h);
            for p in &panels {
                (&p.title, p.events.len(), p.available).hash(&mut h);
            }
            if matches!(self.disc.color, ColorBy::Rule(_) | ColorBy::AllRules) {
                format!("{:?}", self.disc.thresholds).hash(&mut h);
            }
            h.finish()
        };
        // which two panels are subtracted
        if panels.len() >= 2 {
            if self.disc.diff.0 >= panels.len() || self.disc.diff.1 >= panels.len() || self.disc.diff.0 == self.disc.diff.1 {
                self.disc.diff = (0, 1);
            }
            ui.horizontal(|ui| {
                ui.label(RichText::new("Difference").size(11.0).strong().color(theme::muted()));
                for (which, id) in [(0usize, "diff_a"), (1, "diff_b")] {
                    let cur = if which == 0 { self.disc.diff.0 } else { self.disc.diff.1 };
                    let mut next = cur;
                    super::theme::combo(id).width(150.0).selected_text(panels[cur].title.clone()).show_ui(ui, |ui| {
                        for (k, p) in panels.iter().enumerate() {
                            ui.selectable_value(&mut next, k, p.title.as_str());
                        }
                    });
                    if which == 0 {
                        self.disc.diff.0 = next;
                        ui.label("minus");
                    } else {
                        self.disc.diff.1 = next;
                    }
                }
            });
        }
        let pair = self.diff_pair(panels.len());
        let mut panels = panels;
        if self.disc.split_key != key || self.disc.split_tex.len() != panels.len() + usize::from(pair.is_some()) {
            let cols = self.split_colours(emb);
            self.disc.split_tex = panels
                .iter()
                .enumerate()
                .map(|(k, p)| {
                    let rgb = panel_rgb(&emb.xy, &p.events, cols.as_deref(), range, PX, PX);
                    super::picture::texture(ctx, format!("split_map_{k}"), egui::ColorImage::from_rgb([PX, PX], &rgb), TextureOptions::NEAREST)
                })
                .collect();
            if let Some((a, b)) = pair {
                let rgb = crate::map_split::difference_rgb(&emb.xy, &panels[a].events, &panels[b].events, range, PX, PX);
                // NEAREST like the other panels: linear filtering smeared the difference when the panel is drawn larger
                self.disc.split_tex.push(super::picture::texture(ctx, "split_map_diff", egui::ColorImage::from_rgb([PX, PX], &rgb), TextureOptions::NEAREST));
            }
            self.disc.split_key = key;
        }
        if let Some((a, b)) = pair {
            panels.push(crate::map_split::MapPanel { title: format!("{} minus {}  ·  log fold change: red = more in {}, blue = more in {}, full colour = 4x or more", panels[a].title, panels[b].title, panels[a].title, panels[b].title), events: vec![], available: 0 });
        }
        let n = panels.len();
        let per_row = ((n as f32).sqrt().ceil() as usize).max(1);
        let side = ((ui.available_width() - 12.0 * (per_row as f32 + 1.0)) / per_row as f32).clamp(140.0, 460.0);
        super::picture::here_as(ui, "split map", "Split map", ui.available_rect_before_wrap(), super::picture::What::Split);
        super::theme::panel_scroll(ui, |ui| {
            for row in 0..n.div_ceil(per_row) {
                ui.horizontal(|ui| {
                    for k in row * per_row..((row + 1) * per_row).min(n) {
                        ui.vertical(|ui| {
                            let p = &panels[k];
                            ui.label(RichText::new(if p.events.is_empty() { p.title.clone() } else { format!("{}  ·  {} of {} events", p.title, p.events.len(), p.available) }).size(12.0).strong());
                            let (rect, _) = ui.allocate_exact_size(egui::vec2(side, side), Sense::hover());
                            super::picture::here(ui, "split panel", p.title.clone(), rect);
                            ui.painter().image(self.disc.split_tex[k].id(), rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                            ui.painter().rect_stroke(rect, 0.0, Stroke::new(1.0_f32, Color32::from_gray(150)));
                        });
                        ui.add_space(8.0);
                    }
                });
                ui.add_space(8.0);
            }
        });
    }

    /// Take a map that has had samples added ([`embed::extend_map`]): the same map, more events. Comparisons made on
    /// the earlier events are dropped; the map is attached again when it is open for gating.
    pub(super) fn disc_take_extended(&mut self, emb: embed::Embedding, clus: Option<ClusterResult>) -> Result<(), String> {
        for &s in &emb.input.request.samples {
            if let Some(x) = self.disc.sel.get_mut(s) {
                *x = true;
            }
        }
        self.disc.input = Some(emb.input.clone());
        self.disc.range = None;
        self.disc.tex = None;
        self.disc.cmp.reset();
        if self.disc.color == ColorBy::Changed {
            self.disc.color = ColorBy::Density;
        }
        if clus.is_some() {
            self.disc.clus = clus;
        }
        let attached = (0..self.session.samples().len()).any(|s| self.session.sample(s).has_map());
        self.disc.emb = Some(emb.clone());
        if attached {
            embed::attach_map(&mut self.session, &emb)?;
        }
        Ok(())
    }

    /// Hand the current map to the gating system and show it as an ordinary plot in the Workstation.
    pub fn disc_open_map(&mut self) {
        let Some(emb) = self.disc.emb.clone() else {
            self.status = "Run the embedding first.".into();
            return;
        };
        let done = match embed::attach_map(&mut self.session, &emb) {
            Ok(d) => d,
            Err(e) => {
                self.fail(format!("Could not open the map for gating: {e}"));
                return;
            }
        };
        let Some((si, node)) = done.first else { return };
        match self.open_tab(si, node) {
            Ok(id) => {
                if let Some(w) = self.session.window_mut(id) {
                    w.x_chan = format!("{}1", crate::sample::MAP_PREFIX);
                    w.y_chan = format!("{}2", crate::sample::MAP_PREFIX);
                    w.x_scale = sf_core::scale::ScaleSpec::Identity;
                    w.y_scale = sf_core::scale::ScaleSpec::Identity;
                    w.kind = crate::density::PlotKind::Pseudocolor;
                    w.tool = Tool::Pointer;
                    w.drawing.cancel();
                }
                if let Some(g) = self.ws.graphs.get_mut(&id) {
                    g.refit = true;
                }
                self.module = super::Module::Workstation;
                self.status = format!("The map is now a plot: {} events of {} sample(s) under '{}', on the channels Map-1 / Map-2. Gates drawn here are ordinary gates and go to every sample of the draw target.{}", done.events, done.samples, embed::MAP_POPULATION, if done.frozen > 0 { format!(" {} gate(s) drawn on the earlier map were kept as fixed sets of events, because positions on a new map mean something else.", done.frozen) } else { String::new() });
            }
            Err(e) => self.fail(e),
        }
    }

    /// Approve the ticked clusters (agents, tests and the command line; the button is in the column beside the map).
    pub fn disc_approve_clusters(&mut self, scope: Scope) {
        let which: Vec<usize> = (0..self.disc.picked.len()).filter(|&c| self.disc.picked[c]).collect();
        if which.is_empty() {
            self.status = "Tick the clusters to approve first.".into();
            return;
        }
        if self.approve_now(&which, scope) {
            if let Some(s) = self.disc_placed(which[0]).and_then(|p| p.nodes.first().map(|n| n.0)) {
                self.keep_trees(s);
            }
        }
    }

    pub fn disc_approve_rules(&mut self, scope: Scope) {
        let Some(input) = self.disc.input.clone() else { return };
        let rules = self.rules_core();
        let which = vec![true; rules.len()];
        self.status = match embed::approve_rules(&mut self.session, &input, &rules, &which, &self.disc.thresholds, scope) {
            Ok(a) => {
                if let Some(s) = a.made.iter().find_map(|m| m.2.first()).map(|n| n.0) {
                    self.keep_trees(s);
                }
                format!("Added {} rule population(s) across {} sample(s). One Undo takes them back.", a.populations, a.samples)
            }
            Err(e) => format!("Not approved: {e}"),
        };
    }

    // ---- screens ------------------------------------------------------------------------------------

    pub(super) fn dimred(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        if self.session.samples().is_empty() {
            ui.centered_and_justified(|ui| ui.label(RichText::new("Load samples first (File ▸ Load FCS…).").color(theme::muted())));
            return;
        }
        self.disc_sync();
        self.clusters_by_group_window(ctx);
        self.positivity_window(ctx);
        self.map_compare_window(ctx);
        self.disc_keys(ctx);
        self.disc_background(ctx);
        if self.disc.is_busy() {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }
        self.dock(ui, super::docks::Side::Left, 290.0, |app, ui| {
            egui::Frame::none().inner_margin(egui::Margin::same(12.0)).show(ui, |ui| {
            super::theme::panel_scroll(ui, |ui| app.disc_config(ui, true));
        });
        });
        self.dock(ui, super::docks::Side::Right, 310.0, |app, ui| {
            egui::Frame::none().inner_margin(egui::Margin::same(12.0)).show(ui, |ui| {
            super::theme::panel_scroll(ui, |ui| {
                theme::section(ui, "Colour by");
                app.colour_picker(ui);
                app.disc_discovery(ui);
            });
        });
        });
        egui::CentralPanel::default().frame(egui::Frame::none().fill(theme::bg()).inner_margin(egui::Margin::same(10.0))).show_inside(ui, |ui| {
            ui.horizontal_wrapped(|ui| self.setup_line(ui));
            self.look_panel(ui);
            self.embedding_canvas(ui, ctx);
        });
    }

    /// What the map is coloured by, in words.
    fn color_label(&self) -> String {
        let feats: Vec<String> = self.disc.input.as_ref().map(|i| i.request.features.clone()).unwrap_or_default();
        match self.disc.color {
            ColorBy::Density => "Density".to_string(),
            // the marker's name with its channel (CD16, not "Qdot 655")
            ColorBy::Marker(j) => feats.get(j).map_or("Marker".into(), |f| match self.session.marker(f) {
                Some(m) => format!("{m} ({})", short_name(f)),
                None => short_name(f),
            }),
            ColorBy::Cluster => "Cluster".into(),
            ColorBy::Sample => "Sample".into(),
            ColorBy::Rule(i) => self.disc.rules.get(i).map_or("Rule".into(), |r| format!("Rule: {}", r.name)),
            ColorBy::Changed => self.disc.cmp.changed.as_ref().map_or("Changed regions".into(), |c| format!("Changed: {} (blue) vs {} (red)", c.1, c.2)),
            ColorBy::Population => "Gated populations (backgate)".into(),
            ColorBy::AllRules => "All rules (first match)".into(),
            ColorBy::Reliability => "Neighbourhood reliability".into(),
        }
    }

    /// Bring the backgating labels up to date with the pooled events and the current gating trees. Returns the key
    /// (part of the map texture's key, so a gate change redraws the map).
    pub fn disc_prepare_population_labels(&mut self) -> u64 {
        use std::hash::{Hash, Hasher};
        let Some(input) = self.disc.input.as_ref() else { return 0 };
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (input.n(), input.request.seed, &input.request.samples).hash(&mut h);
        for &s in &input.request.samples {
            self.session.version(s).hash(&mut h);
        }
        let key = h.finish();
        if self.disc.pop_labels.as_ref().map(|p| p.0) != Some(key) {
            let input = input.clone();
            match embed::population_labels(&mut self.session, &input) {
                Ok((names, labels)) => self.disc.pop_labels = Some((key, names, labels)),
                Err(e) => {
                    self.status = format!("Backgating: {e}");
                    self.disc.pop_labels = Some((key, Vec::new(), vec![None; input.n()]));
                }
            }
        }
        key
    }

    /// The backgating legend: populations with pooled events, their colour and count.
    fn population_legend(&self, ui: &mut egui::Ui) {
        let Some((_, names, labels)) = &self.disc.pop_labels else { return };
        let mut count = vec![0usize; names.len()];
        let mut none = 0usize;
        for l in labels {
            match l {
                Some(k) => count[*k] += 1,
                None => none += 1,
            }
        }
        if names.is_empty() {
            ui.label(RichText::new("No gated population holds these events: gate in the Workstation first.").size(11.0).color(theme::warn()));
            return;
        }
        theme::caption(ui, "Each event takes the colour of its deepest gated population in its own sample.");
        for (k, name) in names.iter().enumerate().filter(|(k, _)| count[*k] > 0) {
            ui.horizontal(|ui| {
                ui.label(RichText::new("■").color(PALETTE[k % PALETTE.len()]));
                ui.label(RichText::new(format!("{name}  ({})", count[k])).size(11.0));
            });
        }
        ui.horizontal(|ui| {
            ui.label(RichText::new("■").color(Color32::from_gray(200)));
            ui.label(RichText::new(format!("in no gate  ({none})")).size(11.0));
        });
    }

    fn colour_picker(&mut self, ui: &mut egui::Ui) {
        self.colour_combo(ui, 240.0);
        if self.disc.color == ColorBy::Population {
            self.disc_prepare_population_labels();
            self.population_legend(ui);
        }
        if self.disc.color == ColorBy::AllRules {
            for (name, c) in self.rules_legend() {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("■").color(Color32::from_rgb(c[0], c[1], c[2])));
                    ui.label(RichText::new(name).size(11.0));
                });
            }
        }
    }

    fn colour_combo(&mut self, ui: &mut egui::Ui, width: f32) {
        let feats: Vec<String> = self.disc.input.as_ref().map(|i| i.request.features.clone()).unwrap_or_default();
        let label = self.color_label();
        let mut next = self.disc.color;
        super::theme::combo("disc_color").width(width).selected_text(label).show_ui(ui, |ui| {
            ui.selectable_value(&mut next, ColorBy::Density, "Density");
            ui.selectable_value(&mut next, ColorBy::Sample, "Sample");
            if self.disc.clus.is_some() {
                ui.selectable_value(&mut next, ColorBy::Cluster, "Cluster");
            }
            if self.disc.cmp.changed.is_some() {
                ui.selectable_value(&mut next, ColorBy::Changed, "Changed regions");
            }
            ui.selectable_value(&mut next, ColorBy::Population, "Gated populations (backgate)").on_hover_text("Colour each event by the deepest population you gated it into in the Workstation");
            if !self.rules_core().is_empty() {
                ui.selectable_value(&mut next, ColorBy::AllRules, "All rules (first match)").on_hover_text("Every rule at once: each event takes the colour of the first rule it matches; grey matches none");
            }
            if self.disc.emb.as_ref().is_some_and(|e| e.quality.is_some()) {
                ui.selectable_value(&mut next, ColorBy::Reliability, "Neighbourhood reliability").on_hover_text("How many of each event's nearest neighbours in the marker data are also its neighbours on the map (red: an island or a placement the data do not support)");
            }
            let q = theme::param_search(ui, "color_marker", feats.len(), true);
            for (j, f) in feats.iter().enumerate().filter(|(_, f)| theme::param_matches(&q, &[f.as_str(), &short_name(f)])) {
                ui.selectable_value(&mut next, ColorBy::Marker(j), format!("Marker: {}", short_name(f)));
            }
        });
        if next != self.disc.color {
            self.disc.color = next;
            self.disc.tex = None;
        }
    }

    /// Per-event colours for the embedding.
    fn point_colours(&self, emb: &Embedding) -> Vec<Color32> {
        let input = &emb.input;
        let n = input.n();
        match self.disc.color {
            ColorBy::Density => vec![Color32::from_rgb(0x1F, 0x77, 0xB4); n],
            ColorBy::Sample => input.rows.iter().map(|r| PALETTE[r.0 % PALETTE.len()]).collect(),
            ColorBy::Cluster => match &self.disc.clus {
                Some(c) if c.labels.len() == n => c.labels.iter().map(|l| l.map_or(Color32::from_gray(90), |l| PALETTE[l % PALETTE.len()])).collect(),
                // no clusters, or clusters of other pooled events: never coloured by someone else's labels
                _ => vec![Color32::GRAY; n],
            },
            ColorBy::Marker(j) => {
                let col = input.column(j);
                let (lo, hi) = (stats::percentile(&col, 1.0), stats::percentile(&col, 99.0));
                let span = if hi > lo { hi - lo } else { 1.0 };
                col.iter().map(|&v| {
                    let [r, g, b] = crate::density::pseudocolor(((v - lo) / span).clamp(0.0, 1.0));
                    Color32::from_rgb(r, g, b)
                }).collect()
            }
            ColorBy::Changed => match &self.disc.cmp.changed {
                Some((share, _, _)) if share.share.len() == n => share.share.iter().map(|s| s.map_or(Color32::from_gray(60), |s| {
                    let [r, g, b] = crate::map_compare::share_colour(s, share.expected);
                    Color32::from_rgb(r, g, b)
                })).collect(),
                _ => vec![Color32::GRAY; n],
            },
            ColorBy::Population => match &self.disc.pop_labels {
                Some((_, _, labels)) if labels.len() == n => labels.iter().map(|l| l.map_or(Color32::from_gray(200), |k| PALETTE[k % PALETTE.len()])).collect(),
                _ => vec![Color32::from_gray(200); n],
            },
            ColorBy::AllRules => {
                let member = crate::embed::rule_membership(input, &self.rules_core(), &self.disc.thresholds);
                (0..n).map(|e| member.iter().position(|m| m.get(e).copied().unwrap_or(false)).map_or(Color32::from_gray(200), |k| PALETTE[k % PALETTE.len()])).collect()
            }
            ColorBy::Reliability => match &emb.quality {
                Some(q) if q.reliability.len() == n => q.reliability.iter().map(|&r| {
                    let [r, g, b] = reliability_colour(r);
                    Color32::from_rgb(r, g, b)
                }).collect(),
                _ => vec![Color32::GRAY; n],
            },
            ColorBy::Rule(i) => {
                let rules = self.rules_core();
                match rules.get(i) {
                    Some(r) => {
                        let m = sf_core::discovery::evaluate(&input.feats, n, &input.request.features, r, &self.disc.thresholds);
                        m.iter().map(|&b| if b { Color32::from_rgb(0xD6, 0x27, 0x28) } else { Color32::from_gray(170) }).collect()
                    }
                    None => vec![Color32::GRAY; n],
                }
            }
        }
    }

    fn embedding_canvas(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        // wraps onto a second line when a side panel narrows the map, never under the panel
        ui.horizontal_wrapped(|ui| {
            for tool in [Tool::Pointer, Tool::Polygon, Tool::Rectangle, Tool::Ellipse] {
                if ui.selectable_label(self.disc.tool == tool, tool.label()).clicked() {
                    self.disc.tool = tool;
                    self.disc.drawing.cancel();
                }
            }
            theme::caption(ui, if self.disc.tool == Tool::Pointer && self.disc.clus.is_some() { "Click a cluster to look at it; Ctrl+click adds another." } else { "Draw a region to turn the events inside it into a population." });
            // a combo box does not wrap by itself in a wrapping row: start a new row when it would not fit
            if ui.available_size_before_wrap().x < 140.0 {
                ui.end_row();
            }
            super::theme::combo("map_split").width(130.0).selected_text(self.disc.split.label()).show_ui(ui, |ui| {
                for s in crate::map_split::SplitBy::ALL {
                    ui.selectable_value(&mut self.disc.split, s, s.label());
                }
            });
            if self.module == super::Module::Clustering && self.disc.emb.is_some() {
                self.colour_combo(ui, 130.0);
            }
            if self.disc.emb.is_some() && self.disc.split == crate::map_split::SplitBy::Off && ui.button("Export…").on_hover_text("The map with its colours and a legend: PNG, TIFF, WebP, SVG or PDF at any size and resolution").clicked() {
                super::picture::ask(ui.ctx(), super::picture::Ask::Export("map".into()));
            }
            if self.disc.emb.is_some() && ui.button("Gate this map in the Workstation ▸").on_hover_text("Adds the map to every pooled sample as the channels Map-1 / Map-2 and opens it as an ordinary plot: all gate tools, move and resize, rename, undo, groups, compare and export work on it.").clicked() {
                self.disc_open_map();
            }
            if let Some(l) = self.disc.job_label() {
                ui.add(egui::Spinner::new());
                ui.label(RichText::new(l).color(theme::warn()));
            }
        });
        let Some(emb) = self.disc.emb.clone() else {
            if self.disc.embed_job.is_some() {
                ui.label(RichText::new("Embedding…").color(theme::muted()).size(15.0));
            } else {
                self.marker_sheet(ui, "A map that puts events with alike markers close together", "Run embedding");
            }
            return;
        };
        let n = emb.input.n();
        let _ = n;
        self.disc_ensure_range();
        let range = self.disc.range.unwrap();
        if self.disc.split != crate::map_split::SplitBy::Off {
            self.split_view(ui, ctx, &emb, range);
            return;
        }
        let avail = ui.available_rect_before_wrap();
        let plot = Rect::from_min_max(Pos2::new(avail.left() + 8.0, avail.top() + 8.0), Pos2::new(avail.right() - 8.0, avail.bottom() - 8.0));
        if plot.width() < 100.0 || plot.height() < 100.0 {
            return;
        }
        let resp = ui.allocate_rect(avail, Sense::click_and_drag());
        let painter = ui.painter_at(avail);
        painter.rect_filled(plot, 0.0, Color32::WHITE);
        let mut map = Mapper { rect: plot, range };
        self.disc.plot_rect = Some(plot);
        super::picture::here_as(ui, "map", "Map", plot, super::picture::What::Map);
        // texture
        let (gw, gh) = (((plot.width() / 1.5) as usize / 16 * 16).clamp(160, 640), ((plot.height() / 1.5) as usize / 16 * 16).clamp(160, 640));
        let pop_key = if self.disc.color == ColorBy::Population { self.disc_prepare_population_labels() } else { 0 };
        let key = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            (n, gw, gh, range.x0.to_bits(), range.x1.to_bits(), range.y0.to_bits(), range.y1.to_bits(), format!("{:?}", self.disc.color), self.disc.clus.as_ref().map(super::discover_panels::clus_key)).hash(&mut h);
            if matches!(self.disc.color, ColorBy::Rule(_) | ColorBy::AllRules) {
                format!("{:?}", self.disc.thresholds).hash(&mut h);
            }
            pop_key.hash(&mut h);
            h.finish()
        };
        if self.disc.tex.is_none() || self.disc.tex_key != key {
            let mut pixels = vec![Color32::TRANSPARENT; gw * gh];
            if self.disc.color == ColorBy::Density {
                let grid = bin((0..n).map(|i| (emb.xy[2 * i], emb.xy[2 * i + 1])), range, gw, gh);
                pixels = render(&grid).into_iter().map(|p| Color32::from_rgba_unmultiplied(p[0], p[1], p[2], p[3])).collect();
            } else {
                let cols = self.point_colours(&emb);
                for i in 0..n {
                    let (x, y) = (emb.xy[2 * i], emb.xy[2 * i + 1]);
                    if x < range.x0 || x > range.x1 || y < range.y0 || y > range.y1 {
                        continue;
                    }
                    let cx = (((x - range.x0) / (range.x1 - range.x0)) * gw as f64) as usize;
                    let cy = gh - 1 - ((((y - range.y0) / (range.y1 - range.y0)) * gh as f64) as usize).min(gh - 1);
                    let c = cols[i];
                    for (dx, dy) in [(0usize, 0usize), (1, 0), (0, 1), (1, 1)] {
                        let (px, py) = ((cx + dx).min(gw - 1), (cy + dy).min(gh - 1));
                        pixels[py * gw + px] = c;
                    }
                }
            }
            self.disc.tex = Some(super::picture::texture(ctx, "embedding", egui::ColorImage { size: [gw, gh], pixels }, TextureOptions::NEAREST));
            self.disc.tex_key = key;
        }
        if let Some(t) = &self.disc.tex {
            painter.image(t.id(), plot, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        }
        let under = resp.hover_pos().filter(|p| plot.contains(*p) && self.disc.tool == Tool::Pointer && !resp.dragged()).and_then(|p| self.disc_cluster_at(&emb, &map, p));
        self.draw_outlines(&painter, plot, range, under);
        painter.rect_stroke(plot, 0.0, Stroke::new(1.0_f32, Color32::from_gray(150)));
        painter.text(Pos2::new(plot.left() + 6.0, plot.top() + 4.0), Align2::LEFT_TOP, self.map_label(&emb.input), FontId::proportional(11.0), Color32::from_gray(60));
        // zoom / pan
        let hov = resp.hover_pos().filter(|p| plot.contains(*p));
        if let Some(p) = hov {
            let scroll = ctx.input(|i| i.smooth_scroll_delta.y);
            if scroll.abs() > 0.5 {
                let f = (1.0 - scroll as f64 * 0.0015).clamp(0.5, 1.6);
                let c = map.to_data(p);
                if let Some(r) = self.disc.range.as_mut() {
                    r.x0 = c.0 + (r.x0 - c.0) * f;
                    r.x1 = c.0 + (r.x1 - c.0) * f;
                    r.y0 = c.1 + (r.y0 - c.1) * f;
                    r.y1 = c.1 + (r.y1 - c.1) * f;
                    map.range = *r;
                }
            }
            self.disc.drawing.move_to(map.to_data(p));
        }
        if self.disc.tool == Tool::Pointer && resp.dragged() {
            let d = resp.drag_delta();
            let (dx, dy) = ((d.x / plot.width()) as f64 * (range.x1 - range.x0), (d.y / plot.height()) as f64 * (range.y1 - range.y0));
            if let Some(r) = self.disc.range.as_mut() {
                r.x0 -= dx;
                r.x1 -= dx;
                r.y0 += dy;
                r.y1 += dy;
            }
        }
        if resp.double_clicked() && self.disc.tool == Tool::Pointer {
            self.disc.range = None;
        } else if resp.clicked() && self.disc.tool == Tool::Pointer && self.disc.clus.is_some() {
            if let Some(p) = resp.interact_pointer_pos().filter(|p| plot.contains(*p)) {
                let c = self.disc_cluster_at(&emb, &map, p);
                self.disc_look_at(c, ctx.input(|i| i.modifiers.command || i.modifiers.shift));
            }
        }
        // region drawing -> population
        let pointer = resp.interact_pointer_pos().filter(|p| plot.contains(*p)).map(|p| map.to_data(p));
        let mut finished: Option<Shape> = None;
        match self.disc.tool {
            Tool::Pointer | Tool::Interval | Tool::Quadrant => {}
            Tool::Polygon => {
                if resp.clicked() {
                    let (now, at) = (ctx.input(|i| i.time), resp.interact_pointer_pos());
                    let last = self.disc_last_click;
                    if matches!((last, at), (Some((t, q)), Some(p)) if now - t < 0.4 && q.distance(p) < 6.0) {
                        finished = self.disc.drawing.finish_polygon();
                    } else if let Some(p) = pointer {
                        self.disc.drawing.press(Tool::Polygon, p);
                    }
                    self.disc_last_click = at.map(|p| (now, p));
                }
            }
            tool => {
                if resp.drag_started() {
                    let origin = ctx.input(|i| i.pointer.press_origin()).filter(|p| plot.contains(*p)).map(|p| map.to_data(p));
                    if let Some(p) = origin.or(pointer) {
                        self.disc.drawing.press(tool, p);
                    }
                }
                if resp.drag_stopped() {
                    if let Some(p) = resp.interact_pointer_pos().map(|p| map.to_data(Pos2::new(p.x.clamp(plot.left(), plot.right()), p.y.clamp(plot.top(), plot.bottom())))) {
                        finished = self.disc.drawing.release(tool, p);
                    }
                }
            }
        }
        // in-progress outline
        let pts = self.disc.drawing.points().to_vec();
        let stroke = Stroke::new(1.5_f32, Color32::from_rgb(10, 124, 255));
        match self.disc.tool {
            Tool::Polygon if !pts.is_empty() => {
                let mut s: Vec<Pos2> = pts.iter().map(|&q| map.to_screen(q)).collect();
                if let Some(h) = self.disc.drawing.hover() {
                    s.push(map.to_screen(h));
                }
                painter.add(egui::Shape::line(s, stroke));
            }
            Tool::Rectangle | Tool::Ellipse if pts.len() == 2 => {
                let r = Rect::from_two_pos(map.to_screen(pts[0]), map.to_screen(pts[1]));
                if self.disc.tool == Tool::Rectangle {
                    painter.rect_stroke(r, 0.0, stroke);
                } else {
                    let e: Vec<Pos2> = (0..72).map(|k| { let t = k as f32 * std::f32::consts::TAU / 72.0; r.center() + egui::vec2(r.width() / 2.0 * t.cos(), r.height() / 2.0 * t.sin()) }).collect();
                    painter.add(egui::Shape::closed_line(e, stroke));
                }
            }
            _ => {}
        }
        if let Some(shape) = finished {
            self.disc.tool = Tool::Pointer; // next: double-click the region
            self.disc_region_to_population(&emb, &shape);
        }
    }

    /// The cluster under a point of the map: the one most of the nine nearest events within 12 points belong to, so one
    /// stray event does not take the click. `None` on empty ground and on events no cluster holds.
    fn disc_cluster_at(&self, emb: &Embedding, map: &Mapper, at: Pos2) -> Option<usize> {
        let labels = &self.disc.clus.as_ref()?.labels;
        if labels.len() != emb.input.n() {
            return None;
        }
        let mut near: Vec<(f32, Option<usize>)> = (0..labels.len()).map(|i| (map.to_screen((emb.xy[2 * i], emb.xy[2 * i + 1])).distance_sq(at), labels[i])).filter(|q| q.0 <= 144.0).collect();
        near.sort_by(|a, b| a.0.total_cmp(&b.0));
        near.truncate(9);
        let votes = |c: Option<usize>| near.iter().filter(|q| q.1 == c).count();
        // nearest first, so a tie goes to the nearer cluster
        let mut best = near.first()?.1;
        for q in &near {
            if votes(q.1) > votes(best) {
                best = q.1;
            }
        }
        best
    }

    /// Events of the pooled set inside a drawn region become a population in each sample they came from.
    pub fn disc_region_to_population(&mut self, emb: &Embedding, shape: &Shape) {
        let Ok(gate) = to_gate(shape, "x", "y", &sf_core::scale::ScaleSpec::Identity, &sf_core::scale::ScaleSpec::Identity) else { return };
        self.disc.region_count += 1;
        let name = format!("Region {}", self.disc.region_count);
        let mut per: BTreeMap<usize, Vec<u32>> = BTreeMap::new();
        for (i, &(s, r)) in emb.input.rows.iter().enumerate() {
            if gate.contains(emb.xy[2 * i], emb.xy[2 * i + 1]) {
                per.entry(s).or_default().push(r);
            }
        }
        if per.is_empty() {
            self.status = "That region contains no events.".into();
            return;
        }
        let mut total = 0;
        let first = *per.keys().next().unwrap();
        self.session.begin_step();
        for (s, rows) in per {
            total += rows.len();
            if let Err(e) = self.session.add_index_populations(s, sf_gating::GateTree::ROOT, vec![(name.clone(), rows)]) {
                self.session.close_step();
                self.fail(e);
                return;
            }
        }
        self.session.close_step();
        self.keep_trees(first);
        self.status = format!("'{name}': {total} pooled events added as a population per sample (pooled events only). Ctrl+Z undoes it.");
    }

    pub(super) fn clustering(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        if self.session.samples().is_empty() {
            ui.centered_and_justified(|ui| ui.label(RichText::new("Load samples first (File ▸ Load FCS…).").color(theme::muted())));
            return;
        }
        self.disc_sync();
        self.clusters_by_group_window(ctx);
        self.positivity_window(ctx);
        self.map_compare_window(ctx);
        self.disc_keys(ctx);
        self.disc_background(ctx);
        if self.disc.is_busy() {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }
        // the figure takes the whole width
        if self.disc.figure.on && self.disc.clus.is_some() {
            egui::CentralPanel::default().frame(egui::Frame::none().fill(theme::bg()).inner_margin(egui::Margin::same(10.0))).show_inside(ui, |ui| {
                self.setup_and_switch(ui);
                self.cluster_figure_screen(ui);
            });
            return;
        }
        self.dock(ui, super::docks::Side::Left, 290.0, |app, ui| {
            egui::Frame::none().inner_margin(egui::Margin::same(12.0)).show(ui, |ui| {
            super::theme::panel_scroll(ui, |ui| app.disc_config(ui, false));
        });
        });
        self.dock(ui, super::docks::Side::Right, 310.0, |app, ui| {
            egui::Frame::none().inner_margin(egui::Margin::same(12.0)).show(ui, |ui| {
            super::theme::panel_scroll(ui, |ui| app.disc_discovery(ui));
        });
        });
        egui::CentralPanel::default().frame(egui::Frame::none().fill(theme::bg()).inner_margin(egui::Margin::same(10.0))).show_inside(ui, |ui| {
            if self.disc.clus.is_none() {
                if self.disc.cluster_job.is_some() {
                    ui.label(RichText::new("Clustering…").color(theme::muted()).size(15.0));
                } else {
                    self.marker_sheet(ui, "Groups of events with alike markers, and what each group expresses", "Pool events, then cluster them");
                }
                return;
            }
            self.setup_and_switch(ui);
            if self.disc.emb.is_some() {
                let h = ui.available_height();
                egui::TopBottomPanel::bottom("cluster_list_panel").resizable(true).default_height((h * 0.42).max(150.0)).height_range(90.0..=(h - 160.0).max(120.0)).frame(egui::Frame::none().inner_margin(egui::Margin { left: 0.0, right: 0.0, top: 8.0, bottom: 0.0 })).show_inside(ui, |ui| self.cluster_list(ui));
                self.look_panel(ui);
                self.embedding_canvas(ui, ctx);
            } else {
                self.look_panel(ui);
                self.cluster_list(ui);
            }
        });
    }

    /// What the clusters were made from, and whether they show as a list or as a figure.
    fn setup_and_switch(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let room = if self.disc.figure.on { 330.0 } else { 130.0 };
            let w = (ui.available_width() - room).max(120.0);
            ui.allocate_ui_with_layout(egui::vec2(w, 22.0), egui::Layout::left_to_right(egui::Align::Center).with_main_wrap(true), |ui| self.setup_line(ui));
            self.figure_switch(ui);
        });
    }

    /// The column beside the map (or the list, without a map) on both cluster screens.
    fn look_panel(&mut self, ui: &mut egui::Ui) {
        if self.disc.clus.is_some() {
            let w = (ui.available_width() * 0.32).clamp(210.0, 290.0);
            egui::SidePanel::right(egui::Id::new(("cluster_look", self.module))).resizable(true).default_width(w).width_range(190.0..=420.0).frame(egui::Frame::none().fill(theme::panel())).show_inside(ui, |ui| self.look_column(ui));
        }
    }
}

impl App {
    /// The map's drawing range (all events with a 4 % margin), set once per map.
    pub(crate) fn disc_ensure_range(&mut self) {
        if self.disc.range.is_some() {
            return;
        }
        let Some(emb) = self.disc.emb.as_ref() else { return };
        let (mut x0, mut x1, mut y0, mut y1) = (f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY);
        for i in 0..emb.input.n() {
            let (x, y) = (emb.xy[2 * i], emb.xy[2 * i + 1]);
            x0 = x0.min(x);
            x1 = x1.max(x);
            y0 = y0.min(y);
            y1 = y1.max(y);
        }
        let (px, py) = (0.04 * (x1 - x0).max(1e-9), 0.04 * (y1 - y0).max(1e-9));
        self.disc.range = Some(Range { x0: x0 - px, x1: x1 + px, y0: y0 - py, y1: y1 + py });
    }

    /// Stop waiting for a running map or clustering. The worker finishes on its own; its result is dropped.
    /// Stop the map or the clustering that is running; what was there before stays.
    pub(super) fn disc_stop(&mut self) {
        if let Some(l) = self.disc_cancel_jobs() {
            self.status = format!("Stopped {}. Nothing was changed.", l.rsplit_once(' ').map_or(l.as_str(), |x| x.0));
        }
    }

    pub(crate) fn disc_cancel_jobs(&mut self) -> Option<String> {
        let label = self.disc.job_label();
        self.disc.embed_job = None;
        self.disc.cluster_job = None;
        label
    }

    /// The map's colouring and split, for agents.
    pub(crate) fn disc_set_view(&mut self, color: ColorBy, split: crate::map_split::SplitBy) {
        self.disc.color = color;
        self.disc.split = split;
        self.disc.tex = None;
    }

    /// The cluster legend (colour per name), for agents' descriptions of the map.
    pub(crate) fn disc_legend(&self) -> Vec<(String, [u8; 3])> {
        self.legend_entries()
    }
}

/// Red (unreliable, below [`sf_core::embedmetrics::UNRELIABLE`]) through amber to grey-blue (reliable).
pub fn reliability_colour(r: f32) -> [u8; 3] {
    let cut = sf_core::embedmetrics::UNRELIABLE;
    if r < cut {
        [0xD6, 0x27, 0x28]
    } else {
        let t = ((r - cut) / (1.0 - cut)).clamp(0.0, 1.0);
        let mix = |a: f32, b: f32| (a + (b - a) * t).round() as u8;
        [mix(255.0, 0x9E as f32), mix(0xB0 as f32, 0xAE as f32), mix(0x40 as f32, 0xC8 as f32)]
    }
}
