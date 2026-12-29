//! Discovery commands for AI agents: dimensionality reduction (UMAP, t-SNE), clustering (FlowSOM, PhenoGraph,
//! k-means, Bayesian mixture, FlowGrid), describing what was found, pictures of the map, and turning clusters, marker
//! rules or nothing-but-thresholds into real populations. They drive the Dim. Reduction screen's own state, so the
//! user sees the same map and clusters when they open it.
//!
//! Maps and clusters run on a worker thread. A command starts the job and returns at once; `wait_for_job` waits for
//! it (in the MCP process when a window is open, so the window never freezes) and `job_status` / `cancel_job` look at
//! or drop it.

use super::discover_view::{default_features, ColorBy, MapVariant};
use super::App;
use crate::assist::ToolOutput;
use crate::embed::{self, ClusterMethod, NameMethod, Scope};
use crate::map_split::SplitBy;
use sf_core::json::Json;
use std::time::{Duration, Instant};

type R<T> = Result<T, String>;

fn text<'a>(input: &'a Json, key: &str) -> Option<&'a str> {
    input.get(key).and_then(Json::as_str).map(str::trim).filter(|s| !s.is_empty())
}

fn num(input: &Json, key: &str) -> Option<f64> {
    input.get(key).and_then(Json::as_f64).filter(|v| v.is_finite())
}

fn strings(input: &Json, key: &str) -> Option<Vec<String>> {
    input.get(key).and_then(Json::as_arr).map(|a| a.iter().filter_map(|v| v.as_str().map(|s| s.trim().to_string())).filter(|s| !s.is_empty()).collect())
}

/// A data value as the plot axes print it: whole numbers from 100, two decimals below.
fn data_value(v: f64) -> String {
    if !v.is_finite() {
        return "-".into();
    }
    if v.abs() >= 100.0 { format!("{v:.0}") } else { format!("{v:.2}") }
}

pub(super) fn fmt_n(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

impl App {
    /// `add_to_map` (plan B7): more samples on the finished UMAP / densMAP map, which does not move.
    fn d_add_to_map(&mut self, input: &Json) -> Result<String, String> {
        if self.disc.is_busy() {
            return Err("a map or a clustering is still running: wait_for_job first".into());
        }
        let emb = self.disc.emb.clone().ok_or("there is no map yet: run_dim_reduction first")?;
        let n = self.session.samples().len();
        let samples: Vec<usize> = match input.get("samples").and_then(Json::as_arr) {
            Some(a) if !a.is_empty() => a.iter().filter_map(Json::as_f64).filter(|&v| v >= 0.0 && (v as usize) < n && v.fract() == 0.0).map(|v| v as usize).collect(),
            _ => return Err("'samples' is required: the samples to put on the map".into()),
        };
        let per = num(input, "events_per_sample").map(|v| v.max(1.0) as usize);
        let (emb2, clus2, ext) = crate::embed::extend_map(&mut self.session, &emb, self.disc.clus.as_ref(), &samples, per)?;
        let total = emb2.input.n();
        self.disc_take_extended(emb2, clus2)?;
        let names: Vec<String> = ext.samples.iter().map(|&s| format!("{s} ({})", self.session.sample(s).name)).collect();
        let mut out = format!(
            "Placed {} events of {} sample(s) on the map without moving it (umap-learn's transform: each event starts at the weighted mean of its {} nearest map events and is optimised against the fixed map): {}. The map now holds {} events.",
            fmt_n(ext.events),
            ext.samples.len(),
            match emb.input.request.method { crate::embed::Method::Umap { n_neighbors, .. } | crate::embed::Method::Densmap { n_neighbors, .. } => n_neighbors, _ => 15 },
            names.join(", "),
            fmt_n(total)
        );
        let pct = 100.0 * ext.novel as f64 / ext.events.max(1) as f64;
        out.push_str(&format!(
            "
{} of the new events ({pct:.1}%) are farther from every map event than 99% of map events are from their nearest neighbour.{}",
            fmt_n(ext.novel),
            if pct > 5.0 { " That is a lot: these samples hold cells the map was not made from, and a transform puts them beside the nearest known population instead of on an island of their own. Run the map again with all samples before reading new populations from it." } else { " Expected for samples like the map's own." }
        ));
        if let Some(c) = ext.clustered {
            out.push_str(&format!("
The clustering's model gave {} of them a cluster{}.", fmt_n(c), if c < ext.events { " (the rest fit no cluster)" } else { "" }));
        }
        out.push_str("
The map quality figures still describe the original events.");
        Ok(out)
    }
}

/// The longest a single wait may take: MCP clients give up on a call after about a minute.
pub const MAX_WAIT_S: f64 = 50.0;

impl App {
    pub(super) fn run_discover_tool(&mut self, name: &str, input: &Json) -> Option<ToolOutput> {
        let r = match name {
            "run_dim_reduction" => self.d_embed(input).map(ToolOutput::ok),
            "run_clustering" => self.d_cluster(input).map(ToolOutput::ok),
            "add_to_map" => self.d_add_to_map(input).map(ToolOutput::ok),
            "job_status" => {
                let s = self.d_status();
                let state = if s.starts_with("running") { "running" } else { "done" };
                Ok(ToolOutput::ok(s.clone()).with_data(Json::obj().with("state", Json::Str(state.into())).with("text", Json::Str(s))))
            }
            "wait_for_job" => Ok(ToolOutput::ok(self.d_wait(input))),
            "cancel_job" if self.session.images.deep_job.is_some() => Ok(ToolOutput::ok(format!("Stopping {} after its current batch; the best epoch so far is kept as the classifier (wait_for_job for the report).", self.deep_cancel().unwrap_or_default()))),
            "cancel_job" => Ok(ToolOutput::ok(match self.disc_cancel_jobs() {
                Some(j) => format!("Stopped {j}."),
                None => "Nothing was running.".into(),
            })),
            "describe_clusters" => self.d_describe(input).map(ToolOutput::ok),
            "check_cluster_stability" => self.d_stability(input).map(ToolOutput::ok),
            "view_map" => self.d_view(input),
            "set_cluster_naming" => self.d_naming(input).map(ToolOutput::ok),
            "approve_clusters" => self.d_approve(input).map(ToolOutput::ok),
            "approve_rules" => self.d_approve_rules(input).map(ToolOutput::ok),
            "export_map" => self.d_export(input).map(ToolOutput::ok),
            "compare_on_map" => self.d_compare(input),
            "map_to_gating" => self.d_map_gating().map(ToolOutput::ok),
            _ => return None,
        };
        Some(r.unwrap_or_else(ToolOutput::err))
    }

    /// Apply the pooling arguments (samples, population, events, markers, transform, seed) to the screen's settings.
    fn d_pool_settings(&mut self, input: &Json) -> R<()> {
        if self.session.samples().is_empty() {
            return Err("No samples are loaded (open_files first).".into());
        }
        self.poll_jobs(); // also fills the default samples and markers
        let n = self.session.samples().len();
        if let Some(a) = input.get("samples").and_then(Json::as_arr) {
            let want: Vec<usize> = a.iter().map(|v| v.as_f64().filter(|&x| x >= 0.0 && (x as usize) < n && x.fract() == 0.0).map(|x| x as usize).ok_or(format!("samples are numbered 0 to {}", n - 1))).collect::<R<_>>()?;
            if !want.is_empty() {
                for (i, s) in self.disc.sel.iter_mut().enumerate() {
                    *s = want.contains(&i);
                }
            }
        }
        let first = (0..n).find(|&i| self.disc.sel.get(i).copied().unwrap_or(false)).ok_or("no samples are chosen")?;
        if let Some(p) = input.get("population").and_then(Json::as_arr) {
            self.disc.restrict = p.iter().filter_map(|v| v.as_str().map(str::to_string)).filter(|s| s != "All Events").collect();
            let refs: Vec<&str> = self.disc.restrict.iter().map(String::as_str).collect();
            if !refs.is_empty() && self.session.tree(first).find(&refs).is_none() {
                return Err(format!("sample {first} has no population {:?}", self.disc.restrict));
            }
        }
        if let Some(v) = num(input, "events_per_sample") {
            self.disc.per_sample = (v as usize).clamp(100, 200_000);
        }
        if let Some(m) = strings(input, "markers") {
            if !m.is_empty() {
                let chans: Vec<String> = m.iter().map(|c| self.channel_arg(first, c)).collect::<R<_>>()?;
                let all = self.session.sample(first).channels.clone();
                self.disc.features = all.iter().map(|c| (c.clone(), chans.contains(c))).collect();
            }
        } else if !self.disc.features.iter().any(|f| f.1) {
            let d = default_features(self.session.sample(first));
            self.disc.features.iter_mut().for_each(|f| f.1 = d.contains(&f.0));
        }
        match text(input, "transform") {
            Some("logicle") => self.disc.logicle = true,
            Some("none") | Some("linear") => {
                self.disc.logicle = false;
                self.disc.cofactor = 0.0;
            }
            Some("arcsinh") => {
                self.disc.logicle = false;
                if self.disc.cofactor <= 0.0 {
                    self.disc.cofactor = 150.0;
                }
            }
            Some(t) => return Err(format!("transform must be arcsinh, logicle or none, not '{t}'")),
            None => {}
        }
        if let Some(c) = num(input, "cofactor").filter(|&c| c > 0.0) {
            self.disc.cofactor = c;
            self.disc.cofactor_basis = None;
            self.disc.logicle = false;
        }
        if let Some(s) = num(input, "seed") {
            self.disc.seed = s.max(0.0) as u64;
        }
        // the default cofactor 150 suits conventional data; on spectral (unmixed) data the negatives spread over
        // thousands and 150 splits every negative population in two (ALTRA-28): chosen from the data, and said
        let untouched = num(input, "cofactor").is_none() && !self.disc.logicle && self.disc.cofactor > 0.0 && (self.disc.cofactor == 150.0 || self.disc.cofactor_basis.is_some());
        if untouched {
            let chosen: Vec<&crate::sample::LoadedSample> = (0..n).filter(|&i| self.disc.sel.get(i).copied().unwrap_or(false)).map(|i| self.session.sample(i)).collect();
            let feats: Vec<String> = self.disc.features.iter().filter(|f| f.1).map(|f| f.0.clone()).collect();
            match crate::embed::suggest_cofactor(&chosen, &feats) {
                Some((c, why)) => {
                    self.disc.cofactor = c;
                    self.disc.cofactor_basis = Some(why);
                }
                None if self.disc.cofactor_basis.is_some() => {
                    self.disc.cofactor = 150.0;
                    self.disc.cofactor_basis = None;
                }
                None => {}
            }
        }
        Ok(())
    }

    fn d_pool_text(&self) -> String {
        let n = self.disc.sel.iter().filter(|&&s| s).count();
        let feats: Vec<String> = self.disc.features.iter().filter(|f| f.1).map(|f| self.session.channel_label(&f.0)).collect();
        let tf = if self.disc.logicle { "logicle".to_string() } else if self.disc.cofactor > 0.0 { format!("arcsinh (cofactor {}{})", self.disc.cofactor, self.disc.cofactor_basis.as_ref().map(|b| format!(", {b}")).unwrap_or_default()) } else { "untransformed".into() };
        format!(
            "{n} sample(s), up to {} events each{}, {} markers ({}), {tf}, seed {}",
            fmt_n(self.disc.per_sample),
            if self.disc.restrict.is_empty() { String::new() } else { format!(" from {}", self.disc.restrict.join(" / ")) },
            feats.len(),
            feats.join(", "),
            self.disc.seed
        )
    }

    fn d_embed(&mut self, input: &Json) -> R<String> {
        if self.disc.is_busy() {
            return Err(format!("{} is still running; wait_for_job or cancel_job first", self.disc.job_label().unwrap_or_default()));
        }
        self.d_pool_settings(input)?;
        match text(input, "method").unwrap_or("umap") {
            "umap" => (self.disc.umap, self.disc.variant) = (true, MapVariant::Standard),
            "densmap" => (self.disc.umap, self.disc.variant) = (true, MapVariant::Densmap),
            "pacmap" => (self.disc.umap, self.disc.variant) = (true, MapVariant::Pacmap),
            "localmap" => (self.disc.umap, self.disc.variant) = (true, MapVariant::Localmap),
            "trimap" => (self.disc.umap, self.disc.variant) = (true, MapVariant::Trimap),
            "embedsom" => (self.disc.umap, self.disc.variant) = (true, MapVariant::EmbedSom),
            "phate" => (self.disc.umap, self.disc.variant) = (true, MapVariant::Phate),
            "tsne" | "t-sne" => (self.disc.umap, self.disc.variant) = (false, MapVariant::Standard),
            m => return Err(format!("method must be umap, densmap, pacmap, localmap, trimap, embedsom, phate or tsne, not '{m}'")),
        }
        if let Some(v) = num(input, "n_neighbors") {
            self.disc.n_neighbors = (v as usize).clamp(2, 200);
        }
        if let Some(v) = num(input, "min_dist") {
            self.disc.min_dist = v.clamp(0.0, 1.0);
        }
        if let Some(v) = num(input, "perplexity") {
            self.disc.perplexity = v.clamp(2.0, 200.0);
        }
        if let Some(v) = input.get("opt_sne").and_then(|v| v.as_bool()) {
            self.disc.opt_sne = v;
        }
        self.status.clear();
        self.disc_run_embedding();
        if !self.disc.is_busy() {
            return Err(if self.status.is_empty() { "the map could not start".into() } else { self.status.clone() });
        }
        self.ai.job_note = None;
        let m = match (self.disc.umap, self.disc.variant) {
            (false, _) => format!("t-SNE (perplexity {}{})", self.disc.perplexity, if self.disc.opt_sne { ", opt-SNE stopping" } else { "" }),
            (true, MapVariant::Standard) => format!("UMAP (n_neighbors {}, min_dist {})", self.disc.n_neighbors, self.disc.min_dist),
            (true, MapVariant::Densmap) => format!("densMAP (n_neighbors {}, min_dist {}, density weight 2)", self.disc.n_neighbors, self.disc.min_dist),
            (true, MapVariant::Pacmap) => "PaCMAP".to_string(),
            (true, MapVariant::Localmap) => "LocalMAP".to_string(),
            (true, MapVariant::Trimap) => "TriMap (12 inliers x 4 outliers + 3 random triplets per event, 400 steps)".to_string(),
            (true, MapVariant::Phate) => "PHATE (5 neighbours, decay 10, diffusion time chosen by the entropy knee)".to_string(),
            (true, MapVariant::EmbedSom) => "EmbedSOM (events placed between the positions of their 20 nearest nodes of a self-organizing map)".to_string(),
        };
        Ok(format!("Started {m} on {}. It runs in the background: call wait_for_job (repeat while it says running), then describe_clusters / view_map.", self.d_pool_text()))
    }

    fn d_cluster(&mut self, input: &Json) -> R<String> {
        if self.disc.is_busy() {
            return Err(format!("{} is still running; wait_for_job or cancel_job first", self.disc.job_label().unwrap_or_default()));
        }
        let pooling = ["samples", "population", "events_per_sample", "markers", "transform", "cofactor"].iter().any(|k| input.get(k).is_some());
        if let Some(m) = text(input, "method") {
            self.disc.cluster_method = match m.to_ascii_lowercase().replace(['-', ' ', '_'], "").as_str() {
                "flowsom" => ClusterMethod::FlowSom,
                "phenograph" | "louvain" => ClusterMethod::PhenoGraph,
                "leiden" | "phenographleiden" => ClusterMethod::Leiden,
                "hdbscan" => ClusterMethod::Hdbscan,
                "xshift" => ClusterMethod::XShift,
                "flowpeaks" => ClusterMethod::FlowPeaks,
                "immunoclust" => ClusterMethod::ImmunoClust,
                "kmeans" => ClusterMethod::KMeans,
                "emeans" => ClusterMethod::EMeans,
                "flowmeans" => ClusterMethod::FlowMeans,
                "samspectral" => ClusterMethod::SamSpectral,
                "tmix" | "tmixture" | "flowclust" => ClusterMethod::TMix,
                "bayesian" | "gmm" | "dpgmm" => ClusterMethod::Bayesian,
                "flowgrid" => ClusterMethod::FlowGrid,
                _ => return Err(format!("method must be flowsom, phenograph, leiden, kmeans, emeans, flowmeans, bayesian, flowgrid, hdbscan, xshift, flowpeaks, immunoclust, tmix or samspectral, not '{m}'")),
            };
        }
        match input.get("k") {
            Some(v) if v.as_str() == Some("auto") => {
                if self.disc.cluster_method != ClusterMethod::FlowSom {
                    return Err("k \"auto\" is for flowsom (phenograph, leiden, flowmeans, hdbscan, xshift, flowpeaks, immunoclust, samspectral and flowgrid find their own number; give kmeans, emeans, bayesian and tmix a number)".into());
                }
                self.disc.k_auto = true;
            }
            Some(_) => {
                let k = num(input, "k").ok_or("k is a number of clusters, or \"auto\" for flowsom")?;
                self.disc.k = (k as usize).clamp(2, 200);
                self.disc.k_auto = false;
            }
            None => {}
        }
        self.disc.sigma = match num(input, "sigma") {
            Some(_) if self.disc.cluster_method != ClusterMethod::SamSpectral => return Err("sigma is for samspectral".into()),
            Some(v) if v > 0.0 => Some(v),
            Some(_) => return Err("sigma must be above 0".into()),
            None => None,
        };
        match text(input, "scale") {
            Some("zscore") => (self.disc.zscore, self.disc.minmax) = (true, false),
            Some("minmax") => (self.disc.zscore, self.disc.minmax) = (false, true),
            Some("none") => (self.disc.zscore, self.disc.minmax) = (false, false),
            Some(s) => return Err(format!("scale must be none, zscore or minmax, not '{s}'")),
            None => {}
        }
        // the same cells and markers as the map shown: cluster that map's events, and keep the map
        let mut pooling = pooling;
        if pooling || self.disc.input.is_none() {
            self.d_pool_settings(input)?;
            pooling = match (&self.disc.input, self.disc_request()) {
                (Some(now), Ok(want)) => {
                    let mut now = now.request.clone();
                    now.method = want.method.clone();
                    now != want
                }
                _ => true,
            };
        }
        if pooling || self.disc.input.is_none() {
            self.status.clear();
            if !self.disc_pool_only() {
                return Err(self.status.clone());
            }
        }
        self.status.clear();
        self.disc_run_clustering();
        if !self.disc.is_busy() {
            return Err(if self.status.is_empty() { "clustering could not start".into() } else { self.status.clone() });
        }
        self.ai.job_note = None;
        let on = if self.disc.emb.is_some() && !pooling { "the events of the current map".to_string() } else { self.d_pool_text() };
        Ok(format!(
            "Started {}{} on {on}. Call wait_for_job, then describe_clusters.",
            self.disc.cluster_method.label(),
            if self.disc.cluster_method == ClusterMethod::FlowSom && self.disc.k_auto { " (k chosen by consensus, 2 to 20)".to_string() } else if self.disc.cluster_method.uses_k() { format!(" (k {})", self.disc.k) } else if num(input, "k").is_some() { " (it finds the number of clusters itself; the k given is not used)".to_string() } else { String::new() }
        ))
    }

    /// Collect a finished job and say where things stand.
    pub(super) fn d_status(&mut self) -> String {
        let running = |app: &Self| app.disc.is_busy() || app.disc.cmp.job_label().is_some() || app.session.images.deep_job.is_some();
        let busy = running(self);
        self.status.clear();
        self.poll_jobs();
        let deep_note = self.deep_poll();
        if let Some(j) = self.deep_job_label() {
            return format!("running: {j}");
        }
        // the map comparisons (cross entropy, groups inside clusters) are collected here too, not only by the window
        self.disc_poll_compare_jobs();
        if busy && !running(self) {
            self.ai.job_note = Some(deep_note.unwrap_or_else(|| self.status.clone()));
        }
        if let Some(j) = self.disc.job_label().or_else(|| self.disc.cmp.job_label()) {
            return format!("running: {j}");
        }
        let mut t = String::from("done. ");
        if let Some(n) = &self.ai.job_note {
            t.push_str(n);
            t.push(' ');
        }
        match (&self.disc.emb, &self.disc.clus) {
            (Some(e), _) => {
                t.push_str(&format!("Map: {} of {} pooled events. ", e.input.request.method.label(), fmt_n(e.input.n())));
                // the quality paragraph comes once, in the job note when the map finishes; afterwards one line
                if let (Some(q), false) = (&e.quality, self.ai.job_note.as_ref().is_some_and(|n| n.contains("Map quality"))) {
                    t.push_str(&format!("Map quality: trustworthiness {:.3}, continuity {:.3}, {:.0}% of neighbours kept, {:.0}% unreliable (view_map color_by reliability). ", q.trustworthiness, q.continuity, 100.0 * q.preservation, 100.0 * q.unreliable_share));
                }
            }
            (None, _) if self.disc.input.is_some() => t.push_str(&format!("Pooled events (no map): {}. ", fmt_n(self.disc.input.as_ref().unwrap().n()))),
            _ => t.push_str("No map yet. "),
        }
        if let Some(c) = &self.disc.clus {
            t.push_str(&format!("{} clusters from {} (separation {:.2}: {}).", c.n_clusters, c.actual.label(), c.separation, embed::separation_verdict(c.separation)));
        }
        t
    }

    /// Wait for the running job. With a window open this only reports (the MCP process does the waiting so the window
    /// keeps drawing); without one it waits here, up to `max_seconds`.
    fn d_wait(&mut self, input: &Json) -> String {
        let max = num(input, "max_seconds").unwrap_or(MAX_WAIT_S).clamp(0.0, MAX_WAIT_S);
        if self.ai.headless {
            let t0 = Instant::now();
            loop {
                let s = self.d_status();
                if !s.starts_with("running") || t0.elapsed().as_secs_f64() >= max {
                    return s;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        self.d_status()
    }

    pub(super) fn d_need_clusters(&self) -> R<()> {
        if self.disc.clus.is_none() {
            return Err("there are no clusters yet: run_clustering, then wait_for_job".into());
        }
        Ok(())
    }

    /// Re-run the clustering on seeded subsets and say which clusters come back (Hennig 2007).
    fn d_stability(&mut self, input: &Json) -> R<String> {
        self.d_status();
        self.d_need_clusters()?;
        let (inp, c) = (self.disc.input.clone().unwrap(), self.disc.clus.clone().unwrap());
        let runs = input.get("runs").and_then(Json::as_f64).map(|r| r.clamp(2.0, 20.0) as usize).unwrap_or(10);
        let max = input.get("max_events").and_then(Json::as_f64).map(|m| m.clamp(500.0, 100_000.0) as usize).unwrap_or(20_000);
        let s = embed::cluster_stability(&inp, &c, runs, 0.9, max)?;
        // the Stability tab reads this report, so its numbers are the ones printed here
        self.disc.stability = Some(super::discover_panels::StabilityReport { key: super::discover_panels::clus_key(&c), stab: s.clone() });
        let verdict = super::discover_panels::stability_verdict;
        let mut t = format!(
            "Stability of {} clusters from {} (Hennig 2007, subsetting): re-run {runs} times on seeded 90% subsets of {} events{}, each with a new seed; each cluster matched to its most similar new cluster (Jaccard on shared events). Mean >= 0.75 = stable, 0.5-0.75 = a pattern rather than a clear cluster, <= 0.5 = dissolves. Mean adjusted Rand index to the original: {:.2}.
",
            c.n_clusters,
            c.actual.label(),
            fmt_n(s.n),
            if s.n < inp.n() { format!(" (a seeded subset of the {} pooled events)", fmt_n(inp.n())) } else { String::new() },
            s.ari
        );
        let mut order: Vec<usize> = (0..c.n_clusters).collect();
        order.sort_by(|&a, &b| s.jaccard[a].total_cmp(&s.jaccard[b]));
        for k in order {
            let name = self.disc.names.get(k).cloned().unwrap_or_else(|| format!("Cluster {}", k + 1));
            t.push_str(&format!("  Cluster {} \"{name}\" ({} events): Jaccard {:.2}, dissolved in {} of {runs} runs: {}
", k + 1, fmt_n(c.counts[k]), s.jaccard[k], s.dissolved[k], verdict(s.jaccard[k])));
        }
        let unstable = s.jaccard.iter().filter(|j| j.is_finite() && **j <= 0.5).count();
        if unstable > 0 {
            t.push_str(&format!("{unstable} cluster(s) dissolve: do not name or report them as populations on their own; merge them with neighbours (fewer clusters) or check them on the markers with view_map."));
        } else {
            t.push_str("No cluster dissolves.");
        }
        Ok(t)
    }

    fn d_describe(&mut self, input: &Json) -> R<String> {
        self.d_status();
        self.d_need_clusters()?;
        let (inp, c) = (self.disc.input.clone().unwrap(), self.disc.clus.clone().unwrap());
        let feats: Vec<String> = inp.request.features.iter().map(|f| self.session.channel_label(f)).collect();
        let d = inp.d();
        let total: usize = c.counts.iter().sum::<usize>().max(1);
        let tf = inp.request.transform;
        let mut t = format!(
            "{} clusters ({}; separation {:.2}: {}) on {} pooled events. Marker values are cluster medians on the {} scale used for clustering, then [in brackets] the same median in the channel's data values (the units of set_cluster_naming thresholds and of the plot axes); z = how far above (+) or below (-) the average cluster.\n",
            c.n_clusters,
            c.actual.label(),
            c.separation,
            embed::separation_verdict(c.separation),
            fmt_n(inp.n()),
            tf.describe()
        );
        for n in &c.notes {
            t.push_str(&format!("Note: {n}\n"));
        }
        let col = |j: usize| -> (f64, f64) {
            let v: Vec<f64> = (0..c.n_clusters).map(|k| c.medians[k * d + j]).collect();
            let m = v.iter().sum::<f64>() / v.len().max(1) as f64;
            let sd = (v.iter().map(|x| (x - m).powi(2)).sum::<f64>() / v.len().max(1) as f64).sqrt();
            (m, sd)
        };
        let stats: Vec<(f64, f64)> = (0..d).map(col).collect();
        // MEM labels (Diggins 2017): each cluster against all other events, on the clustering scale
        let mem = embed::mem_labels(&inp, &c, &feats);
        if mem.is_some() {
            t.push_str("MEM = marker enrichment against all other events (Diggins et al. 2017: median difference plus IQR ratio, scaled so the strongest is 10; markers at |MEM| >= 2 shown, + enriched, - depleted).
");
        }
        for k in 0..c.n_clusters {
            let name = self.disc.names.get(k).cloned().unwrap_or_else(|| format!("Cluster {}", k + 1));
            t.push_str(&format!("\nCluster {} \"{name}\": {} events ({:.1}%)\n  ", k + 1, fmt_n(c.counts[k]), 100.0 * c.counts[k] as f64 / total as f64));
            let cells: Vec<String> = (0..d)
                .map(|j| {
                    let v = c.medians[k * d + j];
                    let z = if stats[j].1 > 0.0 { (v - stats[j].0) / stats[j].1 } else { 0.0 };
                    format!("{} {:.2} [{}] (z {:+.1})", feats[j], v, data_value(tf.invert(v)), z)
                })
                .collect();
            t.push_str(&cells.join(", "));
            if let Some(m) = &mem {
                let label = m[k].clone();
                t.push_str(&format!("
  MEM: {}", if label.is_empty() { "no marker enriched or depleted (|MEM| < 2)".to_string() } else { label }));
            }
        }
        if input.get("by_group").and_then(Json::as_bool).unwrap_or(false) {
            if self.session.groups.is_empty() {
                t.push_str("\n\nNo sample groups are defined (create_sample_group), so there is no comparison by group.");
            } else {
                // only groups that share no pooled sample are tested (ALTRA-26); the agent may name them
                let pooled: Vec<usize> = self.disc.input.as_ref().map(|i| i.request.samples.clone()).unwrap_or_default();
                let named = strings(input, "groups");
                if let Some(n) = &named {
                    embed::check_test_groups(&self.session, &|s| pooled.contains(&s), n)?;
                }
                self.disc.test_groups = named;
                let (tested, left) = embed::tested_groups(&self.session, &|s| pooled.contains(&s), self.disc.test_groups.as_deref());
                t.push_str(&format!("\n\nGroups tested: {}.", tested.iter().map(|g| format!("{} ({} sample(s))", g.0, g.1.len())).collect::<Vec<_>>().join(", ")));
                if !left.is_empty() {
                    t.push_str(&format!(" Left out, because a sample counted in two groups makes the tests invalid: {}. Name the groups to compare (groups) to choose others.", left.join(", ")));
                }
                if let Some(g) = self.clusters_by_group_text() {
                    t.push_str("\n\nCluster sizes by group (tab-separated; % of each sample's pooled events, tests across groups):\n");
                    t.push_str(&g);
                }
                if let Some(m) = self.markers_by_group_text_for(input.get("all_markers").and_then(Json::as_bool).unwrap_or(false)) {
                    t.push_str("\nMarker levels inside each cluster by group:\n");
                    t.push_str(&m);
                }
            }
        }
        Ok(t)
    }

    fn d_view(&mut self, input: &Json) -> R<ToolOutput> {
        self.d_status();
        if self.disc.emb.is_none() {
            return Err("there is no map yet: run_dim_reduction, then wait_for_job".into());
        }
        let feats = self.disc.emb.as_ref().unwrap().input.request.features.clone();
        let color = match text(input, "color_by").unwrap_or(if self.disc.clus.is_some() { "cluster" } else { "density" }) {
            "density" => ColorBy::Density,
            "cluster" => {
                self.d_need_clusters()?;
                if self.disc.clus.as_ref().map(|c| c.labels.len()) != Some(self.disc.emb.as_ref().unwrap().input.n()) {
                    return Err("the clusters were made on other pooled events than the map; run_clustering again (without pooling arguments) to cluster the map's events".into());
                }
                ColorBy::Cluster
            }
            "sample" => ColorBy::Sample,
            "population" | "backgate" => ColorBy::Population,
            "rules" => ColorBy::AllRules,
            "reliability" => {
                if self.disc.emb.as_ref().is_some_and(|e| e.quality.is_none()) {
                    return Err("this map has no reliability scores (too few events to judge it)".into());
                }
                ColorBy::Reliability
            }
            "changed" | "changed_regions" => {
                if self.disc.cmp.changed.is_none() {
                    return Err("no changed regions yet: compare_on_map with test changed_regions, group_a and group_b".into());
                }
                ColorBy::Changed
            }
            "marker" => {
                let m = text(input, "marker").ok_or("color_by marker needs 'marker'")?;
                let si = self.disc.emb.as_ref().unwrap().input.request.samples[0];
                let ch = self.channel_arg(si, m)?;
                ColorBy::Marker(feats.iter().position(|f| *f == ch).ok_or(format!("{m} is not one of the map's markers"))?)
            }
            o => return Err(format!("color_by must be density, cluster, sample, population, rules, reliability or marker, not '{o}'")),
        };
        let split = match text(input, "split").unwrap_or("off") {
            "off" | "none" => SplitBy::Off,
            "group" => SplitBy::Group,
            "sample" => SplitBy::Sample,
            s => return Err(format!("split must be off, group or sample, not '{s}'")),
        };
        self.disc_set_view(color, split);
        self.disc_ensure_range();
        if color == ColorBy::Population {
            self.disc_prepare_population_labels();
        }
        let fig = if split == SplitBy::Off { self.single_map_figure(560) } else { self.split_map_figure(300) }.ok_or("nothing to draw (for a split, define sample groups first)")?;
        let png = crate::raster::to_png(&crate::raster::rasterize(&fig, 110.0, false)?, 110.0)?;
        let legend = self.disc_legend();
        let mut t = format!("{} map, coloured by {}{}.", self.disc.emb.as_ref().unwrap().input.request.method.label(), text(input, "color_by").unwrap_or(if self.disc.clus.is_some() { "cluster" } else { "density" }), if split == SplitBy::Off { String::new() } else { format!(", one panel per {}", if split == SplitBy::Group { "group" } else { "sample" }) });
        if !legend.is_empty() {
            t.push_str(&format!(" Legend: {}.", legend.iter().map(|(n, c)| format!("{n} (#{:02X}{:02X}{:02X})", c[0], c[1], c[2])).collect::<Vec<_>>().join(", ")));
        }
        // say when the map is a subset of the population (differentiator #21)
        let input = self.disc.emb.as_ref().map(|e| e.input.clone());
        if let Some(inp) = input {
            if let Some(s) = super::banner::subsample_text(inp.n(), self.pooled_total(&inp.request)) {
                t.push_str(&format!(" {s} of the pooled population in the {} pooled sample(s).", inp.request.samples.len()));
            }
        }
        Ok(ToolOutput { text: t, png: Some(png), is_error: false, data: None })
    }

    /// How clusters are named, the marker thresholds positivity is judged by, and rules (named marker combinations).
    /// "Compare on the map" for agents: the cross entropy test (between groups, samples, clusters or populations gated
    /// on the map), the groups tested inside every cluster, and the changed regions between two groups.
    fn d_compare(&mut self, input: &Json) -> R<ToolOutput> {
        use crate::map_compare::Partition;
        self.d_status();
        if self.disc.emb.is_none() {
            return Err("there is no map yet: run_dim_reduction, then wait_for_job".into());
        }
        let again = "call wait_for_job, then compare_on_map again with the same arguments to read the result";
        // the groups this call compares: the ones named, else every group sharing no sample with another (ALTRA-30)
        let test = text(input, "test").unwrap_or("cross_entropy");
        self.disc.cmp.groups = match (test, strings(input, "groups")) {
            ("changed_regions", _) => match (text(input, "group_a"), text(input, "group_b")) {
                (Some(a), Some(b)) => Some(vec![a.to_string(), b.to_string()]),
                _ => None,
            },
            (_, Some(g)) if g.len() < 2 => return Err("groups names two or more sample groups".into()),
            (_, g) => g,
        };
        match test {
            "cross_entropy" => {
                let by = match text(input, "by").unwrap_or("group") {
                    "group" | "groups" => Partition::Group,
                    "sample" | "samples" => Partition::Sample,
                    "cluster" | "clusters" => {
                        self.d_need_clusters()?;
                        Partition::Cluster
                    }
                    "map_gate" | "map_gates" | "population" | "populations" => Partition::MapGate,
                    o => return Err(format!("by must be group, sample, cluster or map_gate, not '{o}'")),
                };
                self.disc.cmp.by = by;
                if self.disc.cmp.values.is_some() {
                    self.compare_now();
                    return match &self.disc.cmp.result {
                        Some(Ok(_)) => Ok(ToolOutput::ok(self.map_comparison_text().unwrap_or_default())),
                        Some(Err(e)) => Err(e.clone()),
                        None => Err("the test gave no result".into()),
                    };
                }
                if self.disc.cmp.job_label().is_none() {
                    self.status.clear();
                    self.disc_run_cross_entropy_test();
                }
                Ok(ToolOutput::ok(format!("Computing the cross entropy of every pooled event on a worker thread (once per map; later comparisons by another partition are immediate): {again}.")))
            }
            "inside_clusters" => {
                self.d_need_clusters()?;
                let rerun = input.get("rerun").and_then(Json::as_bool).unwrap_or(false);
                if self.disc.cmp.inside_busy() {
                    return Ok(ToolOutput::ok(format!("The groups are still being tested inside each cluster: {again}.")));
                }
                match &self.disc.cmp.inside {
                    Some(Ok(t)) if !rerun => return Ok(ToolOutput::ok(crate::map_compare::cluster_tests_text(t))),
                    Some(Err(e)) if !rerun => return Err(format!("{e} (pass rerun true to try again)")),
                    _ => {}
                }
                self.status.clear();
                self.disc_test_inside_clusters();
                if !self.disc.cmp.inside_busy() {
                    return Err(if self.status.is_empty() { "the test could not start".into() } else { self.status.clone() });
                }
                Ok(ToolOutput::ok(format!("Mapping each cluster again and testing the sample groups inside it (this takes a while: one map per cluster): {again}.")))
            }
            "changed_regions" => {
                let labels = self.compare_labels(Partition::Group)?;
                let find = |key: &str| -> R<usize> {
                    let want = text(input, key).ok_or(format!("changed_regions needs '{key}' (a sample group name; groups: {})", labels.names.join(", ")))?;
                    labels.names.iter().position(|n| n == want).ok_or(format!("no sample group '{want}' among the pooled events; groups: {}", labels.names.join(", ")))
                };
                let (a, b) = (find("group_a")?, find("group_b")?);
                self.status.clear();
                self.disc_colour_changed_regions(a, b);
                let Some((share, na, nb)) = self.disc.cmp.changed.clone() else {
                    return Err(if self.status.is_empty() { "the changed regions could not be computed".into() } else { self.status.clone() });
                };
                self.disc_ensure_range();
                let mut t = format!(
                    "Changed regions between {na} (A) and {nb} (B): for every pooled event of either group, the share of its 30 nearest neighbours in marker space that come from B. An even mix gives {:.1} % B everywhere (B's share of the events). Map colours: dark blue / light blue = mostly A, dark red / light red = mostly B, grey = as mixed as expected.\n",
                    100.0 * share.expected
                );
                // how much of each group sits in a region dominated by the other, overall and per cluster
                let band = |s: f64| -> i8 {
                    let e = share.expected;
                    let x = if s >= e { (s - e) / (1.0 - e).max(1e-9) } else { (s - e) / e.max(1e-9) };
                    if x >= 0.7 { 1 } else if x <= -0.7 { -1 } else { 0 }
                };
                let rows: Vec<(usize, i8)> = share.share.iter().enumerate().filter_map(|(i, s)| s.map(|s| (i, band(s)))).collect();
                let pct = |v: &[(usize, i8)], b: i8| 100.0 * v.iter().filter(|r| r.1 == b).count() as f64 / v.len().max(1) as f64;
                t.push_str(&format!("All {} events of the two groups: {:.1} % in regions dominated by {na}, {:.1} % dominated by {nb}, {:.1} % mixed.\n", fmt_n(rows.len()), pct(&rows, -1), pct(&rows, 1), pct(&rows, 0)));
                if let Some(c) = &self.disc.clus {
                    if c.labels.len() == share.share.len() {
                        t.push_str("By cluster (events of the two groups; % in regions dominated by A / by B):\ncluster\tevents\t% A-dominated\t% B-dominated\n");
                        for k in 0..c.n_clusters {
                            let sub: Vec<(usize, i8)> = rows.iter().copied().filter(|(i, _)| c.labels[*i] == Some(k)).collect();
                            if sub.is_empty() {
                                continue;
                            }
                            let name = self.disc.names.get(k).cloned().unwrap_or_else(|| format!("Cluster {}", k + 1));
                            t.push_str(&format!("{name}\t{}\t{:.1}\t{:.1}\n", sub.len(), pct(&sub, -1), pct(&sub, 1)));
                        }
                    }
                }
                let fig = self.single_map_figure(560).ok_or("nothing to draw")?;
                let png = crate::raster::to_png(&crate::raster::rasterize(&fig, 110.0, false)?, 110.0)?;
                Ok(ToolOutput { text: t, png: Some(png), is_error: false, data: None })
            }
            "trex" => {
                // T-REX (Barone et al. 2021): equal numbers of events from the two groups, the share of each event's
                // 60 nearest map neighbours from the second, regions of great change (<= 5% or >= 95%)
                let labels = self.compare_labels(Partition::Group)?;
                let find = |key: &str| -> R<usize> {
                    let want = text(input, key).ok_or(format!("trex needs '{key}' (a sample group name; groups: {})", labels.names.join(", ")))?;
                    labels.names.iter().position(|n| n == want).ok_or(format!("no sample group '{want}' among the pooled events; groups: {}", labels.names.join(", ")))
                };
                let (a, b) = (find("group_a")?, find("group_b")?);
                if a == b {
                    return Err("group_a and group_b must differ".into());
                }
                let emb = self.disc.emb.clone().unwrap();
                let (ia, ib): (Vec<usize>, Vec<usize>) = {
                    let side = |g: usize| (0..labels.label.len()).filter(|&i| labels.label[i] == Some(g)).collect::<Vec<_>>();
                    (side(a), side(b))
                };
                let m = ia.len().min(ib.len());
                if m < 30 {
                    return Err(format!("too few pooled events to compare ({} and {})", ia.len(), ib.len()));
                }
                let seed = num(input, "seed").map_or(1, |v| v as u64);
                let mut rng = sf_core::rng::Rng::new(seed);
                let pick = |v: &[usize], rng: &mut sf_core::rng::Rng| -> Vec<usize> { if v.len() > m { rng.choose_sorted(v.len(), m).into_iter().map(|i| v[i]).collect() } else { v.to_vec() } };
                let rows: Vec<usize> = pick(&ia, &mut rng).into_iter().chain(pick(&ib, &mut rng)).collect();
                let second: Vec<bool> = (0..rows.len()).map(|r| r >= m).collect();
                let xy: Vec<f64> = rows.iter().flat_map(|&i| [emb.xy[i * 2], emb.xy[i * 2 + 1]]).collect();
                let k = num(input, "k").map_or(60, |v| (v as usize).clamp(5, 500)).min(rows.len());
                let span = {
                    let (mut lo, mut hi) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
                    for p in xy.chunks(2) {
                        for c in 0..2 {
                            lo[c] = lo[c].min(p[c]);
                            hi[c] = hi[c].max(p[c]);
                        }
                    }
                    (hi[0] - lo[0]).max(hi[1] - lo[1])
                };
                let eps = num(input, "eps").unwrap_or(0.01 * span);
                let min_region = num(input, "min_events").map_or(10, |v| (v as usize).max(1));
                let r = sf_core::trex::trex(&xy, &second, k, eps, min_region)?;
                let (na, nb) = (labels.names[a].clone(), labels.names[b].clone());
                let counts: Vec<usize> = (0..5u8).map(|bn| r.bin.iter().filter(|&&x| x == bn).count()).collect();
                let feats = &emb.input.request.features;
                let d = feats.len();
                let mut t = format!(
                    "T-REX (Barone et al. 2021) between {na} and {nb}: {m} events from each (seeded, seed {seed}), on the {} map; for every event the share of its {k} nearest map neighbours (itself included) that come from {nb}.\nDegree of change {:.2}% (events in the [0,5] and [95,100] bins), direction {:+.2} (+1 = all of it more {nb}, -1 = all more {na}).\nBins (% from {nb}): {}.\n",
                    emb.input.request.method.label(),
                    r.degree,
                    r.direction,
                    sf_core::trex::BIN_LABELS.iter().zip(&counts).map(|(l, c)| format!("{l} {c}")).collect::<Vec<_>>().join(", ")
                );
                // what sets each region apart: marker medians against all events compared, in robust SD
                let med = |v: &mut Vec<f64>| -> f64 {
                    v.sort_by(|x, y| x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal));
                    if v.is_empty() { f64::NAN } else if v.len() % 2 == 1 { v[v.len() / 2] } else { (v[v.len() / 2 - 1] + v[v.len() / 2]) / 2.0 }
                };
                let mut regions = Vec::new();
                t.push_str(&format!("Regions of great change (single linkage at {eps:.3} map units, at least {min_region} events): {}{}\n", r.regions.len(), if r.scattered > 0 { format!("; {} outer-bin events lie scattered in smaller groups", r.scattered) } else { String::new() }));
                for (q, reg) in r.regions.iter().enumerate() {
                    let mut shifts = Vec::new();
                    for j in 0..d {
                        let mut inside: Vec<f64> = reg.events.iter().map(|&e| emb.input.feats[rows[e] * d + j]).collect();
                        let mut all: Vec<f64> = rows.iter().map(|&i| emb.input.feats[i * d + j]).collect();
                        let (mi, ma) = (med(&mut inside), med(&mut all));
                        let mut dev: Vec<f64> = all.iter().map(|v| (v - ma).abs()).collect();
                        let sd = (1.4826 * med(&mut dev)).max(1e-9);
                        shifts.push((j, (mi - ma) / sd));
                    }
                    shifts.sort_by(|x, y| y.1.abs().partial_cmp(&x.1.abs()).unwrap_or(std::cmp::Ordering::Equal));
                    let marker = |j: usize| self.session.marker(&feats[j]).unwrap_or_else(|| feats[j].clone());
                    let pheno: Vec<String> = shifts.iter().filter(|s| s.1.abs() >= 1.0).take(5).map(|s| format!("{}{} ({:+.1} SD)", marker(s.0), if s.1 > 0.0 { "high" } else { "low" }, s.1)).collect();
                    t.push_str(&format!(
                        "- region {}: {} events, more {} (mean {:.0}% from {nb}); differs by {}\n",
                        q + 1,
                        reg.events.len(),
                        if reg.expanded { &nb } else { &na },
                        reg.mean_change,
                        if pheno.is_empty() { "no marker by 1 SD or more".to_string() } else { pheno.join(", ") }
                    ));
                    regions.push(
                        Json::obj()
                            .with("events", Json::num(reg.events.len() as f64))
                            .with("more_in", Json::Str(if reg.expanded { nb.clone() } else { na.clone() }))
                            .with("mean_change", Json::num(reg.mean_change))
                            .with("markers", Json::Arr(shifts.iter().map(|s| Json::obj().with("marker", Json::Str(marker(s.0))).with("shift_sd", Json::num(s.1))).collect())),
                    );
                }
                t.push_str("Events are the replicates here: T-REX finds where the two groups differ on the map, not whether the difference holds across donors (compare samples or groups with population_stats for that).");
                let data = Json::obj()
                    .with("group_a", Json::Str(na))
                    .with("group_b", Json::Str(nb))
                    .with("events_per_group", Json::num(m as f64))
                    .with("k", Json::num(k as f64))
                    .with("eps", Json::num(eps))
                    .with("degree_pct", Json::num(r.degree))
                    .with("direction", Json::num(r.direction))
                    .with("bins", Json::Arr(sf_core::trex::BIN_LABELS.iter().zip(&counts).map(|(l, c)| Json::obj().with("bin", Json::Str(l.to_string())).with("events", Json::num(*c as f64))).collect()))
                    .with("regions", Json::Arr(regions));
                Ok(ToolOutput::ok(t).with_data(data))
            }
            o => Err(format!("test must be cross_entropy, inside_clusters, changed_regions or trex, not '{o}'")),
        }
    }

    /// Turn the map into an ordinary plot ("Map events" with channels Map-1 / Map-2 in every pooled sample) so gates
    /// can be drawn on it with create_gate, like on any plot.
    fn d_map_gating(&mut self) -> R<String> {
        self.d_status();
        let emb = self.disc.emb.clone().ok_or("there is no map yet: run_dim_reduction, then wait_for_job")?;
        self.status.clear();
        self.disc_open_map();
        if !self.status.starts_with("The map is now a plot") {
            return Err(if self.status.is_empty() { "the map could not be opened for gating".into() } else { self.status.clone() });
        }
        let (mut x0, mut x1, mut y0, mut y1) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
        for p in emb.xy.chunks(2) {
            if p[0].is_finite() && p[1].is_finite() {
                (x0, x1, y0, y1) = (x0.min(p[0]), x1.max(p[0]), y0.min(p[1]), y1.max(p[1]));
            }
        }
        // the map population sits under the population the events were pooled from: give its real path
        let si = emb.input.request.samples.first().copied().unwrap_or(0);
        let mut path = emb.input.request.restrict.clone();
        path.push(embed::MAP_POPULATION.to_string());
        let refs: Vec<&str> = path.iter().map(String::as_str).collect();
        if self.session.tree(si).find(&refs).is_none() {
            path = vec![embed::MAP_POPULATION.to_string()];
        }
        let path_json = Json::Arr(path.iter().map(|p| Json::Str(p.clone())).collect()).write();
        Ok(format!(
            "{} Map-1 runs from {x0:.2} to {x1:.2}, Map-2 from {y0:.2} to {y1:.2} (linear axes). Look with view_plot (population {path_json}, x_channel Map-1, y_channel Map-2), then draw with create_gate with parent {path_json} (polygon, rectangle or ellipse; apply_to all_samples to give it to every pooled sample). Only pooled events have a map position. compare_on_map with by \"map_gate\" tests the populations gated on the map.",
            self.status
        ))
    }

    fn d_naming(&mut self, input: &Json) -> R<String> {
        let si = self.disc.input.as_ref().map(|i| i.request.samples[0]).ok_or("pool events first (run_dim_reduction or run_clustering)")?;
        let tf = self.disc.input.as_ref().unwrap().request.transform;
        let feats = self.disc.input.as_ref().unwrap().request.features.clone();
        if let Some(Json::Obj(m)) = input.get("thresholds") {
            for (k, v) in m {
                let ch = self.channel_arg(si, k)?;
                if !feats.contains(&ch) {
                    return Err(format!("{k} is not one of the pooled markers"));
                }
                let raw = v.as_f64().ok_or(format!("the threshold of {k} must be a number (in the channel's data values)"))?;
                self.disc.thresholds.insert(ch.clone(), tf.apply(raw));
                self.disc.thr_basis.insert(ch, "set by an AI agent".into()); // the value is shown beside it already (ALTRA-34)
            }
        }
        if let Some(rules) = input.get("rules").and_then(Json::as_arr) {
            let mut out = Vec::new();
            for r in rules {
                let name = text(r, "name").ok_or("every rule needs a name")?.to_string();
                let mut clauses = Vec::new();
                for (key, pos) in [("positive", true), ("negative", false)] {
                    for m in strings(r, key).unwrap_or_default() {
                        let ch = self.channel_arg(si, &m)?;
                        if !feats.contains(&ch) {
                            return Err(format!("rule {name}: {m} is not one of the pooled markers"));
                        }
                        clauses.push((ch, pos));
                    }
                }
                if clauses.is_empty() {
                    return Err(format!("rule {name} has no positive or negative markers"));
                }
                out.push(super::discover_view::RuleUi { name, clauses });
            }
            self.disc.rules = out;
        }
        if let Some(m) = text(input, "name_method") {
            self.disc.name_method = match m {
                "zscore" => NameMethod::ZScore,
                "otsu" => NameMethod::OtsuEvents,
                "median" => NameMethod::GlobalMedian,
                "thresholds" => NameMethod::Threshold,
                o => return Err(format!("name_method must be zscore, otsu, median or thresholds, not '{o}'")),
            };
        }
        let missing: Vec<String> = self.disc.rules.iter().flat_map(|r| r.clauses.iter().map(|c| c.0.clone())).filter(|c| !self.disc.thresholds.contains_key(c)).map(|c| self.session.channel_label(&c)).collect();
        self.disc_rename();
        let mut t = format!("Naming: {}. Thresholds: {}. Rules: {}.", self.disc.name_method.label(), if self.disc.thresholds.is_empty() { "none".to_string() } else { self.disc.thresholds.iter().map(|(c, v)| format!("{} {:.0} ({})", self.session.channel_label(c), tf.invert(*v), self.disc.thr_basis.get(c).cloned().unwrap_or_default())).collect::<Vec<_>>().join(", ") }, if self.disc.rules.is_empty() { "none".to_string() } else { self.disc.rules.iter().map(|r| format!("{} = {}", r.name, r.clauses.iter().map(|(c, p)| format!("{}{}", self.session.marker(c).unwrap_or_else(|| c.clone()), if *p { "+" } else { "-" })).collect::<Vec<_>>().join(" "))).collect::<Vec<_>>().join("; ") });
        if !missing.is_empty() {
            t.push_str(&format!(" Warning: no threshold for {}, so rules using them never match and name no cluster; set them with 'thresholds' (data values, e.g. from an FMO or a valley in channel_summary).", missing.join(", ")));
        }
        if !self.disc.names.is_empty() {
            t.push_str(&format!(" Cluster names now: {}.", self.disc.names.iter().enumerate().map(|(i, n)| format!("{} {n}", i + 1)).collect::<Vec<_>>().join(", ")));
        }
        Ok(t)
    }

    fn d_scope(input: &Json) -> R<Scope> {
        match text(input, "scope").unwrap_or("all_events") {
            "all_events" | "full" => Ok(Scope::FullFile),
            "pooled" | "map" => Ok(Scope::Embedded),
            s => Err(format!("scope must be all_events or pooled, not '{s}'")),
        }
    }

    fn d_approve(&mut self, input: &Json) -> R<String> {
        self.d_status();
        self.d_need_clusters()?;
        let k = self.disc.clus.as_ref().unwrap().n_clusters;
        let which: Vec<usize> = match input.get("clusters").and_then(Json::as_arr) {
            Some(a) if !a.is_empty() => a.iter().map(|v| v.as_f64().filter(|&x| x >= 1.0 && x as usize <= k && x.fract() == 0.0).map(|x| x as usize - 1).ok_or(format!("clusters are numbered 1 to {k} (as describe_clusters lists them)"))).collect::<R<_>>()?,
            _ => (0..k).collect(),
        };
        if let Some(names) = input.get("names").and_then(Json::as_arr) {
            if names.len() != which.len() {
                return Err(format!("{} names for {} clusters", names.len(), which.len()));
            }
            for (&c, n) in which.iter().zip(names) {
                if let Some(s) = n.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    self.put_names(&[c], s);
                }
            }
        }
        let scope = Self::d_scope(input)?;
        self.disc.picked = (0..k).map(|c| which.contains(&c)).collect();
        self.status.clear();
        self.disc_approve_clusters(scope);
        if self.status.starts_with("Not approved") || self.status.starts_with("Tick") {
            return Err(self.status.clone());
        }
        Ok(format!("{} Populations: {}. {} Read them with get_gating_tree and population_stats.", self.status, which.iter().map(|&c| self.disc.names.get(c).cloned().unwrap_or_default()).collect::<Vec<_>>().join(", "), self.d_where_approved(scope)))
    }

    /// Where approved populations were put, and which events they cover, said plainly (an agent reads % of parent).
    fn d_where_approved(&self, scope: Scope) -> String {
        let parent = self.disc.input.as_ref().map(|i| i.request.restrict.clone()).unwrap_or_default();
        let at = if parent.is_empty() { "All Events".to_string() } else { parent.join(" ▸ ") };
        match scope {
            Scope::FullFile => format!("They sit under {at} in each pooled sample and hold every event of {at} (not only the pooled ones), so % of parent is of {at}. Events that were not pooled were placed: {}.", self.disc.clus.as_ref().and_then(|c| c.model.as_ref()).map(|m| m.how()).unwrap_or_default()),
            Scope::Embedded => format!("They sit under {at} in each pooled sample but hold ONLY the pooled events (the ones on the map), so their % of parent is a share of {at}'s pooled subset, not of all its events; approve with scope all_events for whole-file populations."),
        }
    }

    fn d_approve_rules(&mut self, input: &Json) -> R<String> {
        if self.disc.input.is_none() {
            return Err("pool events first (run_dim_reduction or run_clustering)".into());
        }
        if self.disc.rules.is_empty() {
            return Err("there are no rules: set them with set_cluster_naming".into());
        }
        let scope = Self::d_scope(input)?;
        self.status.clear();
        self.disc_approve_rules(scope);
        if self.status.starts_with("Not approved") {
            return Err(self.status.clone());
        }
        Ok(format!("{} {} Read them with get_gating_tree and population_stats.", self.status, self.d_where_approved(scope)))
    }

    /// The map as a picture (png/svg/pdf), or every pooled event as CSV: sample, row, map position, cluster, markers.
    fn d_export(&mut self, input: &Json) -> R<String> {
        self.d_status();
        let path = std::path::PathBuf::from(text(input, "path").ok_or("'path' is required (.csv, .png, .tiff, .webp, .svg or .pdf)")?);
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        if text(input, "picture") == Some("cluster_figure") {
            let f = self.cluster_figure().ok_or("there are no clusters yet; run_clustering first")?;
            let fig = f.whole(1600.0, Default::default(), 2.0).scaled(super::picture::PAPER);
            let dpi = super::assistant_export::max_dpi(fig.width, fig.height).min(300.0).floor().max(10.0);
            super::plot_export::save_figure(&fig, &path, dpi, "StreamFLOW clusters")?;
            return Ok(format!("Saved the cluster figure to {} ({} clusters in tree order, {} markers, {} samples).", path.display(), f.names.len(), f.markers.len(), f.samples.len()));
        }
        if ext != "csv" {
            if self.disc.emb.is_none() {
                return Err("there is no map yet".into());
            }
            self.disc_ensure_range();
            return self.save_map(&path);
        }
        let inp = self.disc.input.clone().ok_or("there are no pooled events yet")?;
        let feats: Vec<String> = inp.request.features.iter().map(|f| self.session.channel_label(f)).collect();
        // the map and the clusters are written only when they belong to exactly these pooled events (same rows, in
        // the same order); otherwise a column would describe other events
        let xy = match self.disc.emb.as_ref() {
            Some(e) if e.input.rows == inp.rows && e.xy.len() == 2 * inp.n() => Some(e.xy.clone()),
            Some(_) => return Err("the map was made from other pooled events than the current ones (the pooling changed since); run_dim_reduction again, or export the pooled events after it".into()),
            None => None,
        };
        let clus = match self.disc.clus.clone() {
            Some(c) if c.labels.len() == inp.n() => Some(c),
            Some(_) => return Err("the clusters do not belong to the current pooled events; run_clustering again".into()),
            None => None,
        };
        let q = |s: &str| if s.contains([',', '"', '\n']) { format!("\"{}\"", s.replace('"', "\"\"")) } else { s.to_string() };
        let mut out = String::from("sample,event");
        if xy.is_some() {
            out.push_str(",map_1,map_2");
        }
        if clus.is_some() {
            out.push_str(",cluster,cluster_name");
        }
        for f in &feats {
            out.push_str(&format!(",{}", q(f)));
        }
        out.push('\n');
        let d = inp.d();
        for (i, &(si, row)) in inp.rows.iter().enumerate() {
            out.push_str(&format!("{},{}", q(&self.session.sample(si).name), row));
            if let Some(xy) = &xy {
                out.push_str(&format!(",{:.4},{:.4}", xy[2 * i], xy[2 * i + 1]));
            }
            if let Some(c) = &clus {
                match c.labels[i] {
                    Some(l) => out.push_str(&format!(",{},{}", l + 1, q(self.disc.names.get(l).map_or("", |s| s.as_str())))),
                    None => out.push_str(",,"),
                }
            }
            for j in 0..d {
                out.push_str(&format!(",{:.4}", inp.request.transform.invert(inp.feats[i * d + j])));
            }
            out.push('\n');
        }
        std::fs::write(&path, out).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(format!("Saved {} pooled events to {} (marker columns in the channels' data values; event = row in the sample's file).", fmt_n(inp.n()), path.display()))
    }
}
