//! What a workspace file keeps besides the gates: the map and its clusters with the names given to them, the colours of
//! the gates, what was typed on the assay screens, and which graphs were open.
//!
//! The marker values of the pooled events are not written: they are read again from the FCS files. The trained cluster
//! model is not written either: the same clustering (same events, settings and seed) is run again in the background, and
//! used only when it gives the same clusters.

use super::cluster_look::Placed;
use super::discover_view::RuleUi;
use super::App;
use crate::embed::{self, ClusterMethod, ClusterRequest, ClusterResult, EmbedInput, EmbedRequest, Embedding, FeatureTransform, Method, NameMethod, Scope};
use crate::imaging::{decode_f32, encode_f32};
use sf_core::cluster::Scale;
use sf_core::json::Json;
use sf_gating::GateTree;
use std::collections::BTreeMap;
use std::sync::Arc;

fn strs(v: &[String]) -> Json {
    Json::Arr(v.iter().map(|s| Json::Str(s.clone())).collect())
}

fn read_strs(j: Option<&Json>) -> Vec<String> {
    j.and_then(Json::as_arr).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default()
}

fn number(j: &Json, k: &str) -> Option<f64> {
    j.get(k).and_then(Json::as_f64)
}

fn column(j: &Json, k: &str) -> Option<Vec<f32>> {
    j.get(k).and_then(Json::as_str).and_then(decode_f32)
}

fn method_json(m: &Method) -> Json {
    let o = |k: &str| Json::obj().with("kind", Json::Str(k.into()));
    match m {
        Method::Umap { n_neighbors, min_dist } => o("umap").with("n_neighbors", Json::num(*n_neighbors as f64)).with("min_dist", Json::num(*min_dist)),
        Method::Densmap { n_neighbors, min_dist } => o("densmap").with("n_neighbors", Json::num(*n_neighbors as f64)).with("min_dist", Json::num(*min_dist)),
        Method::Tsne { perplexity, opt_sne } => o("tsne").with("perplexity", Json::num(*perplexity)).with("opt_sne", Json::Bool(*opt_sne)),
        Method::Pacmap { local } => o(if *local { "localmap" } else { "pacmap" }),
        Method::Trimap => o("trimap"),
        Method::EmbedSom => o("embedsom"),
        Method::Phate => o("phate"),
    }
}

fn read_method(j: &Json) -> Option<Method> {
    let (n, d) = (number(j, "n_neighbors").map(|v| v as usize), number(j, "min_dist"));
    Some(match j.get("kind")?.as_str()? {
        "umap" => Method::Umap { n_neighbors: n?, min_dist: d? },
        "densmap" => Method::Densmap { n_neighbors: n?, min_dist: d? },
        "tsne" => Method::Tsne { perplexity: number(j, "perplexity")?, opt_sne: j.get("opt_sne").and_then(Json::as_bool)? },
        "pacmap" => Method::Pacmap { local: false },
        "localmap" => Method::Pacmap { local: true },
        "trimap" => Method::Trimap,
        "embedsom" => Method::EmbedSom,
        "phate" => Method::Phate,
        _ => return None,
    })
}

const NAMINGS: [(NameMethod, &str); 4] = [(NameMethod::ZScore, "zscore"), (NameMethod::OtsuEvents, "otsu"), (NameMethod::GlobalMedian, "median"), (NameMethod::Threshold, "threshold")];
const SCALES: [(Scale, &str); 3] = [(Scale::None, "none"), (Scale::ZScore, "zscore"), (Scale::MinMax, "minmax")];

impl App {
    /// The parts of the screens a workspace file holds. Nothing is written for what is empty.
    pub(super) fn screens_json(&self, mut doc: Json) -> Json {
        let name = |i: usize| self.session.samples().get(i).map(|s| s.name.clone());
        let mut colours: Vec<(String, Vec<String>, [u8; 3])> = self.ws.gate_colors.iter().filter_map(|(&(s, n), c)| Some((name(s)?, self.session.tree(s).path(n).ok()?, *c))).collect();
        colours.sort();
        if !colours.is_empty() {
            doc = doc.with("gate_colors", Json::Arr(colours.into_iter().map(|(s, p, c)| Json::obj().with("sample", Json::Str(s)).with("population", strs(&p)).with("rgb", Json::Arr(c.iter().map(|v| Json::num(*v as f64)).collect()))).collect()));
        }
        if let Some(a) = self.assays_json() {
            doc = doc.with("assays", a);
        }
        if let Some(d) = self.discovery_json() {
            doc = doc.with("discovery", d);
        }
        doc
    }

    fn assays_json(&self) -> Option<Json> {
        let a = &self.assays;
        let by = |v: &[String]| Json::Obj(self.session.samples().iter().zip(v).filter(|(_, d)| !d.trim().is_empty()).map(|(s, d)| (s.name.clone(), Json::Str(d.clone()))).collect());
        let ticked = |v: &[bool]| Json::Arr(self.session.samples().iter().zip(v).filter(|(_, on)| **on).map(|(s, _)| Json::Str(s.name.clone())).collect());
        if a.doses.iter().chain(&a.concs).all(|d| d.trim().is_empty()) && !a.pos.contains(&true) && !a.neg.contains(&true) && a.dose_kw.is_none() && a.conc_kw.is_none() && a.beads_per_test.is_empty() && a.volume.is_empty() {
            return None;
        }
        let kw = |k: &Option<String>| k.clone().map_or(Json::Null, Json::Str);
        Some(
            Json::obj()
                .with("doses", by(&a.doses))
                .with("concentrations", by(&a.concs))
                .with("positive", ticked(&a.pos))
                .with("negative", ticked(&a.neg))
                .with("dose_keyword", kw(&a.dose_kw))
                .with("concentration_keyword", kw(&a.conc_kw))
                .with("five", Json::Bool(a.five))
                .with("median", Json::Bool(a.median))
                .with("population", strs(&a.population))
                .with("channel", Json::Str(a.channel.clone()))
                .with("titration_population", strs(&a.t_population))
                .with("titration_channel", Json::Str(a.t_channel.clone()))
                .with("beads_per_test", Json::Str(a.beads_per_test.clone()))
                .with("volume", Json::Str(a.volume.clone())),
        )
    }

    fn read_assays(&mut self, j: &Json) {
        let names: Vec<String> = self.session.samples().iter().map(|s| s.name.clone()).collect();
        let by = |k: &str| -> Vec<String> { names.iter().map(|n| j.get(k).and_then(|o| o.get(n)).and_then(Json::as_str).unwrap_or("").to_string()).collect() };
        let ticked = |k: &str| -> Vec<bool> {
            let on = read_strs(j.get(k));
            names.iter().map(|n| on.contains(n)).collect()
        };
        let text = |k: &str| j.get(k).and_then(Json::as_str).unwrap_or("").to_string();
        let kw = |k: &str| j.get(k).and_then(Json::as_str).map(str::to_string);
        let flag = |k: &str| j.get(k).and_then(Json::as_bool).unwrap_or(false);
        let a = &mut self.assays;
        (a.doses, a.concs, a.pos, a.neg) = (by("doses"), by("concentrations"), ticked("positive"), ticked("negative"));
        (a.dose_kw, a.conc_kw, a.five, a.median) = (kw("dose_keyword"), kw("concentration_keyword"), flag("five"), flag("median"));
        (a.population, a.channel) = (read_strs(j.get("population")), text("channel"));
        (a.t_population, a.t_channel) = (read_strs(j.get("titration_population")), text("titration_channel"));
        (a.beads_per_test, a.volume) = (text("beads_per_test"), text("volume"));
    }

    fn discovery_json(&self) -> Option<Json> {
        let d = &self.disc;
        let input = d.input.as_ref().filter(|_| d.emb.is_some() || d.clus.is_some())?;
        let samples = self.session.samples();
        let name = |i: usize| samples.get(i).map(|s| s.name.clone());
        let r = &input.request;
        let who: Vec<String> = r.samples.iter().map(|&i| name(i)).collect::<Option<_>>()?;
        let place: BTreeMap<usize, usize> = r.samples.iter().enumerate().map(|(k, &i)| (i, k)).collect();
        let c = &r.clean;
        let clean = Json::obj()
            .with("margins", Json::Bool(c.margins))
            .with("debris", Json::Bool(c.debris))
            .with("doublets", Json::Bool(c.doublets))
            .with("flow_rate", Json::Bool(c.flow_rate))
            .with("dead", c.dead.as_ref().map_or(Json::Null, |x| Json::obj().with("channel", Json::Str(x.channel.clone())).with("threshold", x.threshold.map_or(Json::Null, Json::num))));
        let mut j = Json::obj()
            .with("samples", strs(&who))
            .with("population", strs(&r.restrict))
            .with("per_sample", Json::num(r.per_sample as f64))
            .with("markers", strs(&r.features))
            .with("transform", Json::num(r.transform.code()))
            .with("method", method_json(&r.method))
            .with("seed", Json::Str(r.seed.to_string()))
            .with("clean", clean)
            .with("of_sample", Json::Str(encode_f32(input.rows.iter().map(|x| place.get(&x.0).copied().unwrap_or(0) as f32))))
            // an event number in two halves, each exact as a 32-bit number
            .with("event_high", Json::Str(encode_f32(input.rows.iter().map(|x| (x.1 >> 16) as f32))))
            .with("event_low", Json::Str(encode_f32(input.rows.iter().map(|x| (x.1 & 0xFFFF) as f32))))
            .with("thresholds", Json::Obj(d.thresholds.iter().map(|(k, v)| (k.clone(), Json::num(*v))).collect()))
            .with("threshold_basis", Json::Obj(d.thr_basis.iter().map(|(k, v)| (k.clone(), Json::Str(v.clone()))).collect()))
            .with("naming", Json::Str(NAMINGS.iter().find(|n| n.0 == d.name_method).map_or("zscore", |n| n.1).into()))
            .with("rules", Json::Arr(d.rules.iter().map(|r| Json::obj().with("name", Json::Str(r.name.clone())).with("is", Json::Arr(r.clauses.iter().map(|(c, on)| Json::obj().with("channel", Json::Str(c.clone())).with("positive", Json::Bool(*on))).collect()))).collect()));
        if let Some(e) = &d.emb {
            j = j.with("xy", Json::Str(encode_f32(e.xy.iter().map(|v| *v as f32))));
        }
        if let Some(c) = &d.clus {
            let q = &c.request;
            let placed = d.look.placed.iter().enumerate().filter_map(|(k, p)| {
                let p = p.as_ref()?;
                let at: Vec<Json> = p.nodes.iter().filter_map(|&(s, n)| Some(Json::obj().with("sample", Json::Str(name(s)?)).with("population", strs(&self.session.tree(s).path(n).ok()?)))).collect();
                Some(Json::obj().with("cluster", Json::num(k as f64)).with("whole", Json::Bool(p.scope == Scope::FullFile)).with("at", Json::Arr(at)))
            });
            j = j.with(
                "clusters",
                Json::obj()
                    .with("method", Json::Str(c.actual.label().into()))
                    .with("k", Json::num(q.k as f64))
                    .with("scale", Json::Str(SCALES.iter().find(|s| s.0 == q.scale).map_or("none", |s| s.1).into()))
                    .with("seed", Json::Str(q.seed.to_string()))
                    .with("sigma", q.sigma.map_or(Json::Null, Json::Num))
                    .with("count", Json::num(c.n_clusters as f64))
                    .with("labels", Json::Str(encode_f32(c.labels.iter().map(|l| l.map_or(-1.0, |v| v as f32)))))
                    .with("medians", Json::Arr(c.medians.iter().map(|v| Json::num(*v)).collect()))
                    .with("separation", Json::num(c.separation))
                    .with("confidence", c.confidence.as_ref().map_or(Json::Null, |v| Json::Str(encode_f32(v.iter().map(|x| *x as f32)))))
                    .with("notes", strs(&c.notes))
                    .with("consensus", Json::Arr(c.pac.iter().map(|(k, v)| Json::Arr(vec![Json::num(*k as f64), Json::num(*v)])).collect()))
                    .with("could_place", Json::Bool(c.model.is_some() || d.remodel))
                    .with("given", Json::Obj(d.look.given.iter().map(|(k, n)| (k.to_string(), Json::Str(n.clone()))).collect()))
                    .with("placed", Json::Arr(placed.collect())),
            );
        }
        Some(j)
    }

    /// Put back what [`App::screens_json`] wrote; notes for what could not be.
    pub(super) fn read_screens(&mut self, doc: &Json) -> Vec<String> {
        let mut notes = Vec::new();
        self.ws.gate_colors.clear();
        for c in doc.get("gate_colors").and_then(Json::as_arr).unwrap_or(&[]) {
            let rgb: Vec<u8> = c.get("rgb").and_then(Json::as_arr).unwrap_or(&[]).iter().filter_map(Json::as_f64).map(|v| v.clamp(0.0, 255.0) as u8).collect();
            let at = c.get("sample").and_then(Json::as_str).and_then(|n| self.find_node(n, &read_strs(c.get("population"))));
            if let (Some(at), &[r, g, b]) = (at, rgb.as_slice()) {
                self.ws.gate_colors.insert(at, [r, g, b]);
            }
        }
        self.assays = Default::default();
        if let Some(a) = doc.get("assays") {
            self.read_assays(a);
        }
        if let Some(d) = doc.get("discovery") {
            if let Err(e) = self.read_discovery(d) {
                notes.push(format!("the saved map and clusters could not be shown again: {e}"));
            }
        }
        notes
    }

    fn find_node(&self, sample: &str, path: &[String]) -> Option<(usize, usize)> {
        let s = self.session.samples().iter().position(|x| x.name == sample)?;
        let refs: Vec<&str> = path.iter().map(String::as_str).collect();
        Some((s, if refs.is_empty() { GateTree::ROOT } else { self.session.tree(s).find(&refs)? }))
    }

    fn read_discovery(&mut self, j: &Json) -> Result<(), String> {
        let bad = || "the saved numbers are damaged".to_string();
        let who = read_strs(j.get("samples"));
        let samples: Vec<usize> = who.iter().map(|n| self.session.samples().iter().position(|s| &s.name == n).ok_or(format!("{n} is not loaded"))).collect::<Result<_, _>>()?;
        let features = read_strs(j.get("markers"));
        let transform = FeatureTransform::from_code(number(j, "transform").ok_or_else(bad)?);
        let (of, hi, lo) = (column(j, "of_sample").ok_or_else(bad)?, column(j, "event_high").ok_or_else(bad)?, column(j, "event_low").ok_or_else(bad)?);
        if of.len() != hi.len() || of.len() != lo.len() || features.is_empty() {
            return Err(bad());
        }
        let mut cols: Vec<Vec<usize>> = Vec::new();
        for &si in &samples {
            let s = self.session.sample(si);
            cols.push(features.iter().map(|f| s.channel_index(f).ok_or(format!("{} has no channel {f}", s.name))).collect::<Result<_, _>>()?);
        }
        let (mut rows, mut feats) = (Vec::with_capacity(of.len()), Vec::with_capacity(of.len() * features.len()));
        for i in 0..of.len() {
            let k = of[i] as usize;
            let &si = samples.get(k).ok_or_else(bad)?;
            let r = ((hi[i] as u32) << 16) | lo[i] as u32;
            let s = self.session.sample(si);
            if r as usize >= s.n_events {
                return Err(format!("{} holds fewer events than when it was saved", s.name));
            }
            let at = r as usize * s.channels.len();
            feats.extend(cols[k].iter().map(|&c| transform.apply(s.events[at + c] as f64)));
            rows.push((si, r));
        }
        let c = j.get("clean");
        let on = |k: &str| c.and_then(|c| c.get(k)).and_then(Json::as_bool).unwrap_or(false);
        let clean = crate::qc_clean::CleanSpec {
            margins: on("margins"),
            debris: on("debris"),
            doublets: on("doublets"),
            flow_rate: on("flow_rate"),
            dead: c.and_then(|c| c.get("dead")).and_then(|d| Some(crate::qc_clean::DeadSpec { channel: d.get("channel")?.as_str()?.to_string(), threshold: number(d, "threshold") })),
        };
        let seed = |j: &Json| j.get("seed").and_then(Json::as_str).and_then(|s| s.parse::<u64>().ok());
        let request = EmbedRequest {
            samples,
            restrict: read_strs(j.get("population")),
            per_sample: number(j, "per_sample").ok_or_else(bad)? as usize,
            features,
            transform,
            method: j.get("method").and_then(read_method).ok_or_else(bad)?,
            seed: seed(j).ok_or_else(bad)?,
            clean,
        };
        let input = EmbedInput { rows: Arc::new(rows), feats: Arc::new(feats), request, notes: vec![] };
        let (n, d) = (input.n(), input.d());
        let emb = match j.get("xy") {
            Some(_) => {
                let xy: Vec<f64> = column(j, "xy").filter(|v| v.len() == 2 * n).ok_or_else(bad)?.into_iter().map(f64::from).collect();
                let quality = embed::assess(&input, &xy);
                Some(Embedding { input: input.clone(), xy: Arc::new(xy), quality })
            }
            None => None,
        };
        let mut clus = None;
        if let Some(c) = j.get("clusters") {
            let k = number(c, "count").ok_or_else(bad)? as usize;
            let labels: Vec<Option<usize>> = column(c, "labels").filter(|l| l.len() == n).ok_or_else(bad)?.into_iter().map(|v| (v >= 0.0).then_some(v as usize)).collect();
            let medians: Vec<f64> = c.get("medians").and_then(Json::as_arr).unwrap_or(&[]).iter().map(|v| v.as_f64().unwrap_or(f64::NAN)).collect();
            if labels.iter().flatten().any(|&l| l >= k) || medians.len() != k * d {
                return Err(bad());
            }
            let mut counts = vec![0; k];
            labels.iter().flatten().for_each(|&l| counts[l] += 1);
            let method = c.get("method").and_then(Json::as_str).and_then(ClusterMethod::from_label).ok_or_else(bad)?;
            let scale = c.get("scale").and_then(Json::as_str).and_then(|s| SCALES.iter().find(|x| x.1 == s)).map_or(Scale::None, |s| s.0);
            clus = Some(ClusterResult {
                labels: Arc::new(labels),
                n_clusters: k,
                counts,
                medians,
                requested: method,
                actual: method,
                model: None,
                separation: number(c, "separation").unwrap_or(f64::NAN),
                confidence: column(c, "confidence").filter(|v| v.len() == n).map(|v| v.into_iter().map(f64::from).collect()),
                notes: read_strs(c.get("notes")),
                request: ClusterRequest { method, k: number(c, "k").ok_or_else(bad)? as usize, scale, seed: seed(c).ok_or_else(bad)?, sigma: number(c, "sigma") },
                pac: c.get("consensus").and_then(Json::as_arr).unwrap_or(&[]).iter().filter_map(|p| Some((p.as_arr()?.first()?.as_f64()? as usize, p.as_arr()?.get(1)?.as_f64()?))).collect(),
            });
        }
        // everything could be read: show it
        self.poll_jobs(); // the list of samples and markers of the newly opened files
        let r = input.request.clone();
        let sel: Vec<bool> = (0..self.session.samples().len()).map(|i| r.samples.contains(&i)).collect();
        self.disc.sel = sel;
        self.poll_jobs(); // the markers of the first chosen sample
        let x = &mut self.disc;
        x.features.iter_mut().for_each(|f| f.1 = r.features.contains(&f.0));
        (x.per_sample, x.restrict, x.seed, x.clean) = (r.per_sample, r.restrict.clone(), r.seed, r.clean.clone());
        x.logicle = r.transform == FeatureTransform::Logicle;
        if let FeatureTransform::Arcsinh(c) = r.transform {
            x.cofactor = c;
        } else if r.transform == FeatureTransform::None {
            x.cofactor = 0.0;
        }
        x.show_method(&r.method);
        let nums = |k: &str| -> BTreeMap<String, f64> { j.get(k).and_then(Json::as_obj).map(|o| o.iter().filter_map(|(k, v)| Some((k.clone(), v.as_f64()?))).collect()).unwrap_or_default() };
        x.thresholds = nums("thresholds");
        x.thr_basis = j.get("threshold_basis").and_then(Json::as_obj).map(|o| o.iter().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect()).unwrap_or_default();
        x.name_method = j.get("naming").and_then(Json::as_str).and_then(|s| NAMINGS.iter().find(|n| n.1 == s)).map_or(NameMethod::ZScore, |n| n.0);
        x.rules = j.get("rules").and_then(Json::as_arr).unwrap_or(&[]).iter().filter_map(|r| Some(RuleUi { name: r.get("name")?.as_str()?.to_string(), clauses: r.get("is")?.as_arr()?.iter().filter_map(|c| Some((c.get("channel")?.as_str()?.to_string(), c.get("positive")?.as_bool()?))).collect() })).collect();
        x.input = Some(input);
        x.emb = emb;
        let k = clus.as_ref().map_or(0, |c| c.n_clusters);
        x.look.reset(k);
        x.picked = vec![false; k];
        if let Some(c) = &clus {
            x.color = super::ColorBy::Cluster;
            x.cluster_method = c.actual;
            x.k = c.request.k;
            x.sigma = c.request.sigma;
            (x.zscore, x.minmax) = (c.request.scale == Scale::ZScore, c.request.scale == Scale::MinMax);
        }
        x.clus = clus;
        if let Some(c) = j.get("clusters") {
            self.disc.remodel = c.get("could_place").and_then(Json::as_bool).unwrap_or(false);
            for (i, n) in c.get("given").and_then(Json::as_obj).into_iter().flatten() {
                if let (Ok(i), Some(n)) = (i.parse::<usize>(), n.as_str()) {
                    self.disc.look.given.insert(i, n.to_string());
                }
            }
            for p in c.get("placed").and_then(Json::as_arr).unwrap_or(&[]) {
                let Some(i) = number(p, "cluster").map(|v| v as usize).filter(|&i| i < k) else { continue };
                let nodes: Vec<(usize, usize)> = p.get("at").and_then(Json::as_arr).unwrap_or(&[]).iter().filter_map(|a| self.find_node(a.get("sample")?.as_str()?, &read_strs(a.get("population")))).collect();
                if !nodes.is_empty() {
                    self.disc.look.placed[i] = Some(Placed { nodes, scope: if p.get("whole").and_then(Json::as_bool) == Some(true) { Scope::FullFile } else { Scope::Embedded } });
                }
            }
            self.disc_rename();
        }
        Ok(())
    }

    /// A clustering read from a file has no trained model yet: run it again in the background (the same events, settings
    /// and seed), and take its model when it gives the same clusters. Called while a screen shows the clusters.
    pub(super) fn remodel_step(&mut self) {
        let d = &mut self.disc;
        if let Some(r) = d.remodel_job.as_mut().and_then(|j| j.poll()) {
            d.remodel_job = None;
            d.remodel = false;
            if let (Ok(again), Some(c)) = (r, d.clus.as_mut()) {
                if again.labels == c.labels {
                    c.model = again.model;
                }
            }
            return;
        }
        if !d.remodel || d.remodel_job.is_some() || d.is_busy() {
            return;
        }
        let (Some(input), Some(c)) = (d.input.clone(), d.clus.as_ref()) else {
            d.remodel = false;
            return;
        };
        let req = c.request.clone();
        d.remodel_job = Some(crate::jobs::spawn("Clusters", move || embed::cluster(&input, &req)));
    }

    /// The model is needed now (the clusters are being approved on whole files).
    pub(super) fn remodel_now(&mut self) {
        while self.disc.remodel {
            self.remodel_step();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    /// The graphs that are open, for the next time the file is opened. Not part of "unsaved changes": looking at a graph
    /// changes nothing.
    pub(super) fn open_graphs_json(&self) -> Json {
        Json::Arr(
            self.session
                .windows
                .iter()
                .filter_map(|w| Some(Json::obj().with("sample", Json::Str(self.session.samples().get(w.sample)?.name.clone())).with("population", strs(&self.session.tree(w.sample).path(w.node).ok()?)).with("x", Json::Str(w.x_chan.clone())).with("y", Json::Str(w.y_chan.clone())).with("kind", Json::Str(w.kind.key().into()))))
                .collect(),
        )
    }

    pub(super) fn reopen_graphs(&mut self, doc: &Json) {
        for g in doc.get("open_graphs").and_then(Json::as_arr).unwrap_or(&[]) {
            let Some((s, n)) = g.get("sample").and_then(Json::as_str).and_then(|x| self.find_node(x, &read_strs(g.get("population")))) else { continue };
            let Ok(id) = self.open_tab(s, n) else { continue };
            let kind = g.get("kind").and_then(Json::as_str).and_then(crate::density::PlotKind::from_key);
            if let (Some(k), Some(w)) = (kind, self.session.windows.iter_mut().find(|w| w.id == id)) {
                w.kind = k;
            }
        }
    }
}
