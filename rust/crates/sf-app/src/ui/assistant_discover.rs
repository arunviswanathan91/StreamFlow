//! Discovery commands for AI agents: dimensionality reduction (UMAP, t-SNE), clustering (FlowSOM, PhenoGraph,
//! k-means, Bayesian mixture, FlowGrid), describing what was found, pictures of the map, and turning clusters, marker
//! rules or nothing-but-thresholds into real populations. They drive the Dim. Reduction screen's own state, so the
//! user sees the same map and clusters when they open it.
//!
//! Maps and clusters run on a worker thread. A command starts the job and returns at once; `wait_for_job` waits for
//! it (in the MCP process when a window is open, so the window never freezes) and `job_status` / `cancel_job` look at
//! or drop it.

use super::discover_view::{default_features, ColorBy};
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

fn fmt_n(n: usize) -> String {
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

/// The longest a single wait may take: MCP clients give up on a call after about a minute.
pub const MAX_WAIT_S: f64 = 50.0;

impl App {
    pub(super) fn run_discover_tool(&mut self, name: &str, input: &Json) -> Option<ToolOutput> {
        let r = match name {
            "run_dim_reduction" => self.d_embed(input).map(ToolOutput::ok),
            "run_clustering" => self.d_cluster(input).map(ToolOutput::ok),
            "job_status" => Ok(ToolOutput::ok(self.d_status())),
            "wait_for_job" => Ok(ToolOutput::ok(self.d_wait(input))),
            "cancel_job" => Ok(ToolOutput::ok(match self.disc_cancel_jobs() {
                Some(j) => format!("Stopped waiting for {j}. Its result will be ignored."),
                None => "Nothing was running.".into(),
            })),
            "describe_clusters" => self.d_describe(input).map(ToolOutput::ok),
            "view_map" => self.d_view(input),
            "set_cluster_naming" => self.d_naming(input).map(ToolOutput::ok),
            "approve_clusters" => self.d_approve(input).map(ToolOutput::ok),
            "approve_rules" => self.d_approve_rules(input).map(ToolOutput::ok),
            "export_map" => self.d_export(input).map(ToolOutput::ok),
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
            self.disc.logicle = false;
        }
        if let Some(s) = num(input, "seed") {
            self.disc.seed = s.max(0.0) as u64;
        }
        Ok(())
    }

    fn d_pool_text(&self) -> String {
        let n = self.disc.sel.iter().filter(|&&s| s).count();
        let feats: Vec<String> = self.disc.features.iter().filter(|f| f.1).map(|f| self.session.channel_label(&f.0)).collect();
        let tf = if self.disc.logicle { "logicle".to_string() } else if self.disc.cofactor > 0.0 { format!("arcsinh (cofactor {})", self.disc.cofactor) } else { "untransformed".into() };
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
            "umap" => self.disc.umap = true,
            "tsne" | "t-sne" => self.disc.umap = false,
            m => return Err(format!("method must be umap or tsne, not '{m}'")),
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
        self.status.clear();
        self.disc_run_embedding();
        if !self.disc.is_busy() {
            return Err(if self.status.is_empty() { "the map could not start".into() } else { self.status.clone() });
        }
        self.ai.job_note = None;
        let m = if self.disc.umap { format!("UMAP (n_neighbors {}, min_dist {})", self.disc.n_neighbors, self.disc.min_dist) } else { format!("t-SNE (perplexity {})", self.disc.perplexity) };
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
                "phenograph" | "leiden" | "louvain" => ClusterMethod::PhenoGraph,
                "kmeans" => ClusterMethod::KMeans,
                "bayesian" | "gmm" | "dpgmm" => ClusterMethod::Bayesian,
                "flowgrid" => ClusterMethod::FlowGrid,
                _ => return Err(format!("method must be flowsom, phenograph, kmeans, bayesian or flowgrid, not '{m}'")),
            };
        }
        if let Some(k) = num(input, "k") {
            self.disc.k = (k as usize).clamp(2, 200);
        }
        match text(input, "scale") {
            Some("zscore") => (self.disc.zscore, self.disc.minmax) = (true, false),
            Some("minmax") => (self.disc.zscore, self.disc.minmax) = (false, true),
            Some("none") => (self.disc.zscore, self.disc.minmax) = (false, false),
            Some(s) => return Err(format!("scale must be none, zscore or minmax, not '{s}'")),
            None => {}
        }
        if pooling || self.disc.input.is_none() {
            self.d_pool_settings(input)?;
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
            if self.disc.cluster_method.uses_k() { format!(" (k {})", self.disc.k) } else { String::new() }
        ))
    }

    /// Collect a finished job and say where things stand.
    fn d_status(&mut self) -> String {
        let busy = self.disc.is_busy();
        self.status.clear();
        self.poll_jobs();
        if busy && !self.disc.is_busy() {
            self.ai.job_note = Some(self.status.clone());
        }
        if let Some(j) = self.disc.job_label() {
            return format!("running: {j}");
        }
        let mut t = String::from("done. ");
        if let Some(n) = &self.ai.job_note {
            t.push_str(n);
            t.push(' ');
        }
        match (&self.disc.emb, &self.disc.clus) {
            (Some(e), _) => t.push_str(&format!("Map: {} of {} pooled events. ", e.input.request.method.label(), fmt_n(e.input.n()))),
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

    fn d_need_clusters(&self) -> R<()> {
        if self.disc.clus.is_none() {
            return Err("there are no clusters yet: run_clustering, then wait_for_job".into());
        }
        Ok(())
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
            "{} clusters ({}; separation {:.2}: {}) on {} pooled events. Marker values are cluster medians on the {} scale used for clustering; z = how far above (+) or below (-) the average cluster.\n",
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
        for k in 0..c.n_clusters {
            let name = self.disc.names.get(k).cloned().unwrap_or_else(|| format!("Cluster {}", k + 1));
            t.push_str(&format!("\nCluster {} \"{name}\": {} events ({:.1}%)\n  ", k + 1, fmt_n(c.counts[k]), 100.0 * c.counts[k] as f64 / total as f64));
            let cells: Vec<String> = (0..d)
                .map(|j| {
                    let v = c.medians[k * d + j];
                    let z = if stats[j].1 > 0.0 { (v - stats[j].0) / stats[j].1 } else { 0.0 };
                    format!("{} {:.2} (z {:+.1})", feats[j], v, z)
                })
                .collect();
            t.push_str(&cells.join(", "));
        }
        if input.get("by_group").and_then(Json::as_bool).unwrap_or(false) {
            if self.session.groups.is_empty() {
                t.push_str("\n\nNo sample groups are defined (create_sample_group), so there is no comparison by group.");
            } else {
                if let Some(g) = self.clusters_by_group_text() {
                    t.push_str("\n\nCluster sizes by group (tab-separated; % of each sample's pooled events, tests across groups):\n");
                    t.push_str(&g);
                }
                if let Some(m) = self.markers_by_group_text() {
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
            "marker" => {
                let m = text(input, "marker").ok_or("color_by marker needs 'marker'")?;
                let si = self.disc.emb.as_ref().unwrap().input.request.samples[0];
                let ch = self.channel_arg(si, m)?;
                ColorBy::Marker(feats.iter().position(|f| *f == ch).ok_or(format!("{m} is not one of the map's markers"))?)
            }
            o => return Err(format!("color_by must be density, cluster, sample, population, rules or marker, not '{o}'")),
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
        Ok(ToolOutput { text: t, png: Some(png), is_error: false })
    }

    /// How clusters are named, the marker thresholds positivity is judged by, and rules (named marker combinations).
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
                self.disc.thr_basis.insert(ch, format!("set by an AI agent ({raw})"));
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
        let mut t = format!("Naming: {}. Thresholds: {}. Rules: {}.", self.disc.name_method.label(), if self.disc.thresholds.is_empty() { "none".to_string() } else { self.disc.thresholds.iter().map(|(c, v)| format!("{} {:.0} ({})", self.session.channel_label(c), tf.invert(*v), self.disc.thr_basis.get(c).cloned().unwrap_or_default())).collect::<Vec<_>>().join(", ") }, if self.disc.rules.is_empty() { "none".to_string() } else { self.disc.rules.iter().map(|r| format!("{} = {}", r.name, r.clauses.iter().map(|(c, p)| format!("{}{}", self.session.channel_label(c), if *p { "+" } else { "-" })).collect::<String>())).collect::<Vec<_>>().join("; ") });
        if !missing.is_empty() {
            t.push_str(&format!(" Warning: no threshold for {}, so rules using them call nothing positive; set them with 'thresholds' (data values, e.g. from an FMO or a valley in channel_summary).", missing.join(", ")));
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
                    if self.disc.names.len() < k {
                        self.disc_rename();
                    }
                    self.disc.names[c] = s.to_string();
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
        Ok(format!("{} Populations: {}. They sit under All Events in each pooled sample; read them with get_gating_tree and population_stats.", self.status, which.iter().map(|&c| self.disc.names.get(c).cloned().unwrap_or_default()).collect::<Vec<_>>().join(", ")))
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
        Ok(format!("{} Read them with get_gating_tree and population_stats.", self.status))
    }

    /// The map as a picture (png/svg/pdf), or every pooled event as CSV: sample, row, map position, cluster, markers.
    fn d_export(&mut self, input: &Json) -> R<String> {
        self.d_status();
        let path = std::path::PathBuf::from(text(input, "path").ok_or("'path' is required (.csv, .png, .svg or .pdf)")?);
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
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
