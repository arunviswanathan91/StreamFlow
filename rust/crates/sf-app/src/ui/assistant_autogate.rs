//! Automatic gating and clustering, part 2, for AI agents (engine and MCP only; their screens wait for an approved
//! demo):
//! * `meta_cluster_samples`: immunoClust's two stages (after Sörensen et al. 2015, `sf_core::immunoclust`): each
//!   sample's events clustered alone by a t-mixture on a fitted asinh scale, then the clusters of all samples
//!   meta-clustered so the same population is matched across samples.
//! * `phenotype_tree`: CyCadas (Bioinformatics 2024, `sf_core::cycadas`, MIT code ported with its notice): per-marker
//!   thresholds on the current clusters' medians, a phenotype tree of the clusters, and differential abundance.
//! * `transfer_thresholds`: flowLearn (Lux et al. 2018, `sf_core::flowlearn`, from the paper only): a prototype
//!   sample's 1-D gate edges moved to other samples by aligning the parent's densities (DDTW).

use super::assistant_tools::{fmt_val, path_arg, path_text};
use super::App;
use crate::assist::ToolOutput;
use sf_core::cycadas;
use sf_core::flowlearn;
use sf_core::immunoclust;
use sf_core::json::Json;
use sf_gating::{GateKind, GateTree, NodeKind};

type R<T> = Result<T, String>;

fn num(input: &Json, key: &str) -> Option<f64> {
    input.get(key).and_then(Json::as_f64).filter(|v| v.is_finite())
}

fn strings(input: &Json, key: &str) -> Option<Vec<String>> {
    input.get(key).and_then(Json::as_arr).map(|a| a.iter().filter_map(|v| v.as_str().map(|s| s.trim().to_string())).filter(|s| !s.is_empty()).collect())
}

fn jnum(v: f64) -> Json {
    if v.is_finite() { Json::num(v) } else { Json::Null }
}

fn median(v: &mut [f64]) -> f64 {
    v.sort_by(f64::total_cmp);
    let n = v.len();
    if n == 0 {
        f64::NAN
    } else if n % 2 == 1 {
        v[n / 2]
    } else {
        0.5 * (v[n / 2 - 1] + v[n / 2])
    }
}

impl App {
    pub(super) fn run_autogate_tool(&mut self, name: &str, input: &Json) -> Option<ToolOutput> {
        let r = match name {
            "meta_cluster_samples" => self.ag_meta(input),
            "phenotype_tree" => self.ag_tree(input),
            "transfer_thresholds" => self.ag_transfer(input),
            _ => return None,
        };
        Some(r.unwrap_or_else(ToolOutput::err))
    }

    /// The samples a command works on: `samples`, else every loaded sample.
    fn ag_samples(&self, input: &Json) -> R<Vec<usize>> {
        let n = self.session.samples().len();
        if n == 0 {
            return Err("No samples are loaded (open_files first).".into());
        }
        match input.get("samples").and_then(Json::as_arr) {
            Some(a) if !a.is_empty() => a.iter().map(|v| v.as_f64().filter(|&i| i >= 0.0 && (i as usize) < n && i.fract() == 0.0).map(|i| i as usize).ok_or(format!("samples are numbered 0 to {}", n - 1))).collect(),
            _ => Ok((0..n).collect()),
        }
    }

    // ---- meta_cluster_samples ----------------------------------------------------------------------------

    fn ag_meta(&mut self, input: &Json) -> R<ToolOutput> {
        let samples = self.ag_samples(input)?;
        if samples.len() < 2 {
            return Err("meta-clustering matches clusters across samples: give at least two samples".into());
        }
        let path = path_arg(input, "population")?;
        let first = samples[0];
        let markers: Vec<String> = match strings(input, "markers") {
            Some(m) if !m.is_empty() => m,
            _ => super::discover_view::default_features(self.session.sample(first)),
        };
        if markers.is_empty() {
            return Err("no markers to cluster on: give 'markers'".into());
        }
        let per = num(input, "events_per_sample").map_or(5000, |v| (v as usize).clamp(200, 20_000));
        let bias = num(input, "bias").unwrap_or(0.3);
        let meta_bias = num(input, "meta_bias").unwrap_or(0.2);
        let seed = num(input, "seed").map_or(1, |v| v.max(0.0) as u64);
        if !(bias > 0.0) || !(meta_bias > 0.0) {
            return Err("bias and meta_bias must be above 0".into());
        }
        let d = markers.len();
        struct Done {
            sample: usize,
            raw: Vec<f64>,
            n: usize,
            total: usize,
            res: immunoclust::CellResult,
        }
        let mut done: Vec<Done> = Vec::new();
        let mut skipped = Vec::new();
        let mut chans_first: Vec<String> = Vec::new();
        for &s in &samples {
            let node = match self.node_at(s, &path) {
                Ok(n) => n,
                Err(e) => {
                    skipped.push(format!("sample {s}: {e}"));
                    continue;
                }
            };
            let chans: Vec<String> = match markers.iter().map(|m| self.channel_arg(s, m)).collect::<R<Vec<_>>>() {
                Ok(c) => c,
                Err(e) => {
                    skipped.push(format!("sample {s}: {e}"));
                    continue;
                }
            };
            if chans_first.is_empty() {
                chans_first = chans.clone();
            }
            let cols: Vec<Vec<f64>> = chans.iter().map(|c| self.session.population_values(s, node, c)).collect::<R<Vec<_>>>()?;
            let m = cols[0].len();
            let ok: Vec<usize> = (0..m).filter(|&i| cols.iter().all(|c| c[i].is_finite())).collect();
            if ok.len() < 200 {
                skipped.push(format!("sample {s}: only {} events in {}", ok.len(), path_text(&path)));
                continue;
            }
            let mut rng = sf_core::rng::Rng::new(seed.wrapping_add(s as u64));
            let pick: Vec<usize> = if ok.len() > per { rng.choose_sorted(ok.len(), per).into_iter().map(|i| ok[i]).collect() } else { ok.clone() };
            let raw: Vec<f64> = pick.iter().flat_map(|&i| cols.iter().map(move |c| c[i])).collect();
            let fluor: Vec<bool> = chans.iter().map(|c| crate::embed::immunoclust_transformable(c)).collect();
            let p = immunoclust::CellParams { bias, seed, ..Default::default() };
            let res = immunoclust::cell_cluster(&raw, pick.len(), d, &fluor, &p).map_err(|e| format!("sample {s}: {e}"))?;
            done.push(Done { sample: s, raw, n: pick.len(), total: m, res });
        }
        if done.len() < 2 {
            return Err(format!("fewer than two samples could be clustered{}", if skipped.is_empty() { String::new() } else { format!(": {}", skipped.join("; ")) }));
        }
        // one common scale: each channel's median fitted asinh factor
        let a_common: Vec<f64> = (0..d)
            .map(|j| {
                let mut v: Vec<f64> = done.iter().map(|x| x.res.a[j]).collect();
                if v.iter().all(|&a| a > 0.0) { median(&mut v) } else { 0.0 }
            })
            .collect();
        let mut objs = Vec::new();
        let mut owner: Vec<(usize, usize)> = Vec::new(); // (index in done, cell cluster)
        for (di, x) in done.iter().enumerate() {
            let y = immunoclust::apply_transform(&x.raw, x.n, d, &a_common);
            let ridge: Vec<f64> = (0..d)
                .map(|j| {
                    let col: Vec<f64> = (0..x.n).map(|i| y[i * d + j]).collect();
                    let m = col.iter().sum::<f64>() / x.n as f64;
                    (1e-6 * col.iter().map(|v| (v - m).powi(2)).sum::<f64>() / x.n as f64).max(1e-12)
                })
                .collect();
            for c in 0..x.res.n_clusters {
                if let Some(o) = immunoclust::cluster_object(&y, d, &x.res.labels, c, x.sample, &ridge) {
                    objs.push(o);
                    owner.push((di, c));
                }
            }
        }
        let meta = immunoclust::meta_cluster(&objs, d, &immunoclust::MetaParams { bias: meta_bias, seed, ..Default::default() })?;
        let k = meta.n_meta;
        // events per meta-cluster and sample
        let mut events = vec![vec![0usize; k]; done.len()];
        for (o, &(di, _)) in owner.iter().enumerate() {
            events[di][meta.assign[o]] += objs[o].events;
        }
        let labels: Vec<String> = chans_first.iter().map(|c| self.session.channel_label(c)).collect();
        let back = |j: usize, v: f64| if a_common[j] > 0.0 { v.sinh() / a_common[j] } else { v };
        let mut t = format!(
            "immunoClust-style meta-clustering (after Sörensen et al. 2015) of {} in {} samples, on {d} markers ({}).\nStage 1, each sample alone: a mixture of t distributions (nu 5) on asinh(a x) of each fluorescence channel, a fitted per sample (scatter stays linear), clusters split while the ICL (bias {bias}) improved; up to {} events per sample (a seeded draw, seed {seed}).\n",
            path_text(&path),
            done.len(),
            labels.join(", "),
            per
        );
        for x in &done {
            t.push_str(&format!(
                "  sample {} ({}): {} cell clusters from {} of {} events; fitted cofactors (1/a): {}\n",
                x.sample,
                self.session.sample(x.sample).name,
                x.res.n_clusters,
                x.n,
                x.total,
                x.res.a.iter().zip(&labels).map(|(a, l)| if *a > 0.0 { format!("{l} {:.0}", 1.0 / a) } else { format!("{l} linear") }).collect::<Vec<_>>().join(", ")
            ));
        }
        t.push_str(&format!(
            "Stage 2: the {} cell clusters, put on one scale (each channel's median fitted cofactor: {}), meta-clustered as Gaussian objects (probability of a cell cluster under a meta-cluster = their Bhattacharyya coefficient), meta-clusters split while the ICL (bias {meta_bias}) improved: {} meta-clusters (by step: {}).\n",
            objs.len(),
            a_common.iter().zip(&labels).map(|(a, l)| if *a > 0.0 { format!("{l} {:.0}", 1.0 / a) } else { format!("{l} linear") }).collect::<Vec<_>>().join(", "),
            k,
            meta.history.iter().map(|(k, _)| k.to_string()).collect::<Vec<_>>().join(" -> ")
        ));
        let mut rows = Vec::new();
        for c in 0..k {
            let centre: Vec<String> = (0..d).map(|j| format!("{} {}", labels[j], fmt_val(back(j, meta.means[c * d + j])))).collect();
            let present = (0..done.len()).filter(|&di| events[di][c] > 0).count();
            let shares: Vec<String> = done.iter().enumerate().map(|(di, x)| format!("{}: {:.1}%", x.sample, 100.0 * events[di][c] as f64 / x.n as f64)).collect();
            t.push_str(&format!("\nMeta-cluster {} (in {present} of {} samples): centre {}\n  % of each sample's analysed events: {}\n", c + 1, done.len(), centre.join(", "), shares.join(", ")));
            let low: Vec<f64> = owner.iter().enumerate().filter(|(o, _)| meta.assign[*o] == c).map(|(o, _)| meta.confidence[o]).collect();
            rows.push(
                Json::obj()
                    .with("meta_cluster", Json::num((c + 1) as f64))
                    .with("centre", Json::Obj((0..d).map(|j| (labels[j].clone(), jnum(back(j, meta.means[c * d + j])))).collect()))
                    .with("samples_present", Json::num(present as f64))
                    .with("cell_clusters", Json::num(low.len() as f64))
                    .with("min_assignment_probability", jnum(low.iter().cloned().fold(f64::INFINITY, f64::min)))
                    .with(
                        "per_sample",
                        Json::Arr(done.iter().enumerate().map(|(di, x)| Json::obj().with("sample", Json::num(x.sample as f64)).with("events", Json::num(events[di][c] as f64)).with("pct", jnum(100.0 * events[di][c] as f64 / x.n as f64))).collect()),
                    ),
            );
        }
        let unsure = meta.confidence.iter().filter(|&&p| p < 0.9).count();
        if unsure > 0 {
            t.push_str(&format!("\n{unsure} cell cluster(s) sit between meta-clusters (assignment probability below 0.9): read those meta-clusters' shares with care.\n"));
        }
        if !skipped.is_empty() {
            t.push_str(&format!("\nLeft out: {}.\n", skipped.join("; ")));
        }
        t.push_str("\nPercentages are of the events analysed per sample (a seeded draw from the population when it holds more). The meta-clusters are not populations yet: compare a meta-cluster's shares between groups with compare_groups after gating it, or cluster the pooled events with run_clustering to make populations.");
        let data = Json::obj()
            .with("method", Json::obj().with("requested", Json::Str("immunoclust".into())).with("actual", Json::Str("immunoclust".into())).with("bias", Json::num(bias)).with("meta_bias", Json::num(meta_bias)).with("seed", Json::num(seed as f64)))
            .with("markers", Json::Arr(labels.iter().map(|l| Json::Str(l.clone())).collect()))
            .with("common_cofactors", Json::Arr(a_common.iter().map(|a| if *a > 0.0 { Json::num(1.0 / a) } else { Json::Null }).collect()))
            .with(
                "samples",
                Json::Arr(done.iter().map(|x| Json::obj().with("sample", Json::num(x.sample as f64)).with("analysed_events", Json::num(x.n as f64)).with("population_events", Json::num(x.total as f64)).with("cell_clusters", Json::num(x.res.n_clusters as f64))).collect()),
            )
            .with("meta_clusters", Json::Arr(rows));
        self.status = format!("AI agent meta-clustered {} samples into {k} meta-clusters.", done.len());
        Ok(ToolOutput::ok(t).with_data(data))
    }

    // ---- phenotype_tree -----------------------------------------------------------------------------------

    fn ag_tree(&mut self, input: &Json) -> R<ToolOutput> {
        self.d_status();
        let (inp, c) = match (&self.disc.input, &self.disc.clus) {
            (Some(i), Some(c)) => (i.clone(), c.clone()),
            _ => return Err("there are no clusters yet: run_clustering, wait_for_job, then phenotype_tree".into()),
        };
        let (k, d) = (c.n_clusters, inp.d());
        if k < 2 {
            return Err("a phenotype tree needs at least two clusters".into());
        }
        let tf = inp.request.transform;
        let feats = inp.request.features.clone();
        let labels: Vec<String> = feats.iter().map(|f| self.session.channel_label(f)).collect();
        let short: Vec<String> = feats.iter().map(|f| self.session.marker(f).unwrap_or_else(|| f.clone())).collect();
        let find = |name: &str| -> R<usize> {
            let low = name.trim().to_ascii_lowercase();
            (0..d).find(|&j| feats[j].to_ascii_lowercase() == low || short[j].to_ascii_lowercase() == low).ok_or(format!("'{name}' is not one of the clustered markers ({})", short.join(", ")))
        };
        // clusters with no events have no median: they take the bottom of each scale
        let med: Vec<f64> = c.medians.iter().map(|v| if v.is_finite() { *v } else { f64::NEG_INFINITY }).collect();
        let finite_med: Vec<f64> = (0..k * d).map(|t| if med[t].is_finite() { med[t] } else { (0..k).map(|cc| med[cc * d + t % d]).filter(|v| v.is_finite()).fold(f64::INFINITY, f64::min) }).collect();
        let range = cycadas::scale_range(&finite_med, k, d);
        let scaled = cycadas::normalize01(&finite_med, k, d);
        let to_scaled = |j: usize, data: f64| -> f64 {
            let (lo, hi) = range[j];
            // not clamped: a given threshold above every cluster's median scales above 1 and makes none positive,
            // one below them all scales below 0 and makes them all positive
            if hi > lo { (tf.apply(data) - lo) / (hi - lo) } else { 0.0 }
        };
        let to_data = |j: usize, s: f64| -> f64 {
            let (lo, hi) = range[j];
            tf.invert(lo + s * (hi - lo))
        };
        // thresholds: estimated (CyCadas) unless given in data values
        let mut given: Vec<Option<f64>> = vec![None; d];
        if let Some(Json::Obj(m)) = input.get("thresholds") {
            for (key, v) in m.iter() {
                let j = find(key)?;
                let x = v.as_f64().filter(|x| x.is_finite()).ok_or(format!("threshold of {key} must be a number (a data value)"))?;
                given[j] = Some(x);
            }
        }
        let mut th = Vec::with_capacity(d);
        let mut marker_rows = Vec::new();
        let mut t = format!(
            "CyCadas phenotype tree (Bioinformatics 2024) on the {k} clusters of {} ({} pooled events). Each marker's cluster medians are scaled 0-1 between their 1st and 99th percentile; a threshold splits them (the midpoint of a 1-D 2-means or a 2-component mixture, whichever separates better by silhouette), and a cluster is positive at or above it.\nThresholds (scaled, and in data values):\n",
            c.actual.label(),
            super::assistant_discover::fmt_n(inp.n())
        );
        for j in 0..d {
            let col: Vec<f64> = (0..k).map(|cc| scaled[cc * d + j]).collect();
            let est = cycadas::estimate_threshold(&col);
            let (ts, source) = match given[j] {
                Some(x) => (to_scaled(j, x), "given"),
                None => (est.threshold, if est.method == "gmm" { "estimated (mixture)" } else if est.method == "kmeans" { "estimated (2-means)" } else { "estimated (one value)" }),
            };
            th.push(ts);
            let pos = (0..k).filter(|&cc| scaled[cc * d + j] >= ts).count();
            t.push_str(&format!(
                "  {}: {:.3} = {} ({source}); bimodality {:.3}{}; {pos} of {k} clusters positive\n",
                labels[j],
                ts,
                fmt_val(given[j].unwrap_or_else(|| to_data(j, ts))),
                est.bimodality,
                if est.bimodal { "" } else { " (below 0.555: not clearly bimodal, check this threshold)" }
            ));
            marker_rows.push(
                Json::obj()
                    .with("marker", Json::Str(short[j].clone()))
                    .with("channel", Json::Str(feats[j].clone()))
                    .with("threshold_scaled", jnum(ts))
                    .with("threshold_value", jnum(given[j].unwrap_or_else(|| to_data(j, ts))))
                    .with("bimodality", jnum(est.bimodality))
                    .with("bimodal", Json::Bool(est.bimodal))
                    .with("source", Json::Str(source.into())),
            );
        }
        // the tree
        let mut nodes = vec![cycadas::Node { name: "Unassigned".into(), parent: 0, positive: vec![], negative: vec![] }];
        if let Some(arr) = input.get("tree").and_then(Json::as_arr) {
            for (i, nd) in arr.iter().enumerate() {
                let name = nd.get("name").and_then(Json::as_str).map(str::trim).filter(|s| !s.is_empty()).ok_or(format!("tree node {}: a 'name' is required", i + 1))?.to_string();
                if nodes.iter().any(|x| x.name == name) {
                    return Err(format!("tree node '{name}' appears twice"));
                }
                let parent = match nd.get("parent").and_then(Json::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                    None => 0,
                    Some(p) => nodes.iter().position(|x| x.name == p).ok_or(format!("tree node '{name}': its parent '{p}' must be listed before it"))?,
                };
                let list = |key: &str| -> R<Vec<usize>> { nd.get(key).and_then(Json::as_arr).map(|a| a.iter().filter_map(Json::as_str).map(&find).collect()).unwrap_or(Ok(vec![])) };
                let (positive, negative) = (list("positive")?, list("negative")?);
                if positive.is_empty() && negative.is_empty() {
                    return Err(format!("tree node '{name}': give 'positive' and/or 'negative' markers"));
                }
                nodes.push(cycadas::Node { name, parent, positive, negative });
            }
        }
        let cell = cycadas::assign_tree(&nodes, &scaled, k, d, &th)?;
        // per-sample cluster counts
        let mut sample_ids: Vec<usize> = inp.rows.iter().map(|r| r.0).collect();
        sample_ids.sort_unstable();
        sample_ids.dedup();
        let mut counts = vec![vec![0.0; k]; sample_ids.len()];
        for (i, l) in c.labels.iter().enumerate() {
            if let Some(l) = l {
                let s = sample_ids.binary_search(&inp.rows[i].0).unwrap();
                counts[s][*l] += 1.0;
            }
        }
        let pooled: Vec<f64> = (0..k).map(|cc| counts.iter().map(|r| r[cc]).sum()).collect();
        let comp = cycadas::composition(&nodes, &cell, &pooled);
        let pheno = |cc: usize| -> String { (0..d).map(|j| format!("{}{}", short[j], if scaled[cc * d + j] >= th[j] { "+" } else { "-" })).collect::<Vec<_>>().join(" ") };
        t.push_str("\nClusters (phenotype at these thresholds -> tree node):\n");
        let mut cl_rows = Vec::new();
        for cc in 0..k {
            let name = self.disc.names.get(cc).cloned().unwrap_or_else(|| format!("Cluster {}", cc + 1));
            t.push_str(&format!("  Cluster {} \"{name}\" ({} events): {} -> {}\n", cc + 1, super::assistant_discover::fmt_n(c.counts[cc]), pheno(cc), nodes[cell[cc]].name));
            cl_rows.push(Json::obj().with("cluster", Json::num((cc + 1) as f64)).with("events", Json::num(c.counts[cc] as f64)).with("phenotype", Json::Str(pheno(cc))).with("node", Json::Str(nodes[cell[cc]].name.clone())));
        }
        let has_children = |nd: usize| nodes.iter().enumerate().skip(1).any(|(i, x)| x.parent == nd && i != nd);
        if nodes.len() > 1 {
            t.push_str("\nPhenotype tree (pooled events; total = with sub-phenotypes, own = the node's own clusters):\n");
            for (i, nd) in nodes.iter().enumerate() {
                let depth = {
                    let (mut dd, mut p) = (0, i);
                    while p != 0 {
                        p = nodes[p].parent;
                        dd += 1;
                    }
                    dd
                };
                let def: Vec<String> = nd.positive.iter().map(|&j| format!("{}+", short[j])).chain(nd.negative.iter().map(|&j| format!("{}-", short[j]))).collect();
                t.push_str(&format!(
                    "  {}{}{}: {:.2}% total, {:.2}% own ({} clusters){}\n",
                    "  ".repeat(depth),
                    nd.name,
                    if def.is_empty() { String::new() } else { format!(" [{}]", def.join(" ")) },
                    comp[i].total,
                    comp[i].remaining,
                    cell.iter().filter(|&&x| x == i).count(),
                    comp[i].of_parent.map(|p| format!(", {p:.1}% of {}", nodes[nd.parent].name)).unwrap_or_default()
                ));
            }
        } else {
            t.push_str("\nNo tree given: pass 'tree' (nodes with name, parent, positive and negative markers, parents first) to sort the clusters into phenotypes.\n");
        }
        let per_sample_pct: Vec<Vec<f64>> = counts.iter().map(|row| cycadas::composition(&nodes, &cell, row).into_iter().map(|c| c.total).collect()).collect();
        let node_rows: Vec<Json> = nodes
            .iter()
            .enumerate()
            .map(|(i, nd)| {
                Json::obj()
                    .with("name", Json::Str(nd.name.clone()))
                    .with("parent", if i == 0 { Json::Null } else { Json::Str(nodes[nd.parent].name.clone()) })
                    .with("clusters", Json::num(cell.iter().filter(|&&x| x == i).count() as f64))
                    .with("pct_total", jnum(comp[i].total))
                    .with("pct_own", jnum(comp[i].remaining))
                    .with("pct_of_parent", comp[i].of_parent.map_or(Json::Null, jnum))
                    .with("per_sample_pct_total", Json::Arr(sample_ids.iter().zip(&per_sample_pct).map(|(s, p)| Json::obj().with("sample", Json::num(*s as f64)).with("pct", jnum(p[i]))).collect()))
            })
            .collect();
        let mut data = Json::obj()
            .with("method", Json::obj().with("requested", Json::Str("cycadas".into())).with("actual", Json::Str("cycadas".into())).with("clustering", Json::Str(c.actual.label().into())))
            .with("markers", Json::Arr(marker_rows))
            .with("clusters", Json::Arr(cl_rows))
            .with("nodes", Json::Arr(node_rows));
        // differential abundance between groups
        if input.get("groups").is_some() {
            let groups = self.parse_groups(input, 2)?;
            let cond: Vec<Option<usize>> = sample_ids.iter().map(|s| groups.iter().position(|g| g.1.contains(s))).collect();
            let used = cond.iter().filter(|c| c.is_some()).count();
            if used < 2 {
                return Err("no pooled sample is in the groups given: pool the grouped samples in run_clustering".into());
            }
            let (_, rows) = cycadas::differential_abundance(&nodes, &cell, &counts, &cond, groups.len())?;
            t.push_str(&format!(
                "\nDifferential abundance (CyCadas): each phenotype's own share of each pooled sample's events, every pair of groups compared by Mann-Whitney, Holm-adjusted over the pairs of one phenotype ({used} samples in {} groups; samples are the replicates):\n",
                groups.len()
            ));
            let mut da = Vec::new();
            for r in &rows {
                let label = if has_children(r.node) { format!("{} (own)", nodes[r.node].name) } else { nodes[r.node].name.clone() };
                t.push_str(&format!("  {label}: {} vs {}: p {:.4}, Holm {:.4}\n", groups[r.a].0, groups[r.b].0, r.p, r.p_adjusted));
                da.push(Json::obj().with("phenotype", Json::Str(label)).with("group_a", Json::Str(groups[r.a].0.clone())).with("group_b", Json::Str(groups[r.b].0.clone())).with("p", jnum(r.p)).with("p_holm", jnum(r.p_adjusted)));
            }
            if rows.is_empty() {
                t.push_str("  no phenotype varies between the samples\n");
            }
            data = data.with("differential_abundance", Json::Arr(da));
        }
        t.push_str("Thresholds act on cluster medians, so a cluster is wholly positive or negative: a population split across one threshold needs more clusters, not a different threshold.");
        Ok(ToolOutput::ok(t).with_data(data))
    }

    // ---- transfer_thresholds -------------------------------------------------------------------------------

    fn ag_transfer(&mut self, input: &Json) -> R<ToolOutput> {
        let n = self.session.samples().len();
        if n == 0 {
            return Err("No samples are loaded (open_files first).".into());
        }
        let protos: Vec<usize> = match input.get("prototypes").and_then(Json::as_arr) {
            Some(a) if !a.is_empty() => a.iter().map(|v| v.as_f64().filter(|&i| i >= 0.0 && (i as usize) < n && i.fract() == 0.0).map(|i| i as usize).ok_or(format!("prototypes are sample numbers 0 to {}", n - 1))).collect::<R<_>>()?,
            _ => vec![self.sample_arg(input)?],
        };
        let path = path_arg(input, "population")?;
        let suggest = num(input, "suggest_prototypes").map(|v| v.max(1.0) as usize);
        let apply = input.get("apply").and_then(Json::as_bool).unwrap_or(false);
        let targets: Vec<usize> = self.ag_samples(input)?.into_iter().filter(|t| !protos.contains(t)).collect();
        // the gate to move: the population's own gate in the first prototype
        if path.is_empty() {
            return Err("name the gated population whose edges to move ('population'), e.g. [\"Lymphocytes\", \"CD3+\"]".into());
        }
        let src = protos[0];
        let node = self.node_at(src, &path)?;
        let gate = match self.session.tree(src).kind(node).map_err(|e| e.to_string())? {
            NodeKind::Gate(g) => g.clone(),
            _ => return Err(format!("{} is not a drawn gate", path_text(&path))),
        };
        if !matches!(gate.kind, GateKind::Interval | GateKind::Rectangle) || gate.invert {
            return Err(format!("{} is not an interval or rectangle gate: flowLearn moves 1-D thresholds (gate edges at right angles to the axes)", path_text(&path)));
        }
        let parent_path = path[..path.len() - 1].to_vec();
        let mut axes: Vec<(String, sf_core::scale::ScaleSpec, Vec<f64>)> = vec![(gate.x_chan.clone(), gate.x_scale.clone(), gate.xs.clone())];
        if let (GateKind::Rectangle, Some(y)) = (&gate.kind, &gate.y_chan) {
            axes.push((y.clone(), gate.y_scale.clone(), gate.ys.clone()));
        }
        // every gated prototype must carry the same gate
        let mut proto_gates = vec![gate.clone()];
        for &p in &protos[1..] {
            let nd = self.node_at(p, &path)?;
            match self.session.tree(p).kind(nd).map_err(|e| e.to_string())? {
                NodeKind::Gate(g) if g.x_chan == gate.x_chan && g.y_chan == gate.y_chan && g.kind == gate.kind => proto_gates.push(g.clone()),
                _ => return Err(format!("prototype {p}'s {} is not the same kind of gate on the same channels", path_text(&path))),
            }
        }
        let all: Vec<usize> = protos.iter().chain(&targets).copied().collect();
        let pr: Vec<&str> = parent_path.iter().map(String::as_str).collect();
        // densities of the parent on each axis, on the gate's own scale, on a grid shared by every sample
        let mut dens: Vec<Vec<Vec<f64>>> = Vec::new(); // [axis][sample in all]
        let mut grids = Vec::new();
        let mut values: Vec<Vec<Vec<f64>>> = Vec::new();
        let mut skipped = Vec::new();
        let mut usable = vec![true; all.len()];
        for (chan, spec, _) in &axes {
            let tr = spec.build()?;
            let mut vals = Vec::new();
            for (ai, &s) in all.iter().enumerate() {
                let p = if pr.is_empty() { Some(GateTree::ROOT) } else { self.session.tree(s).find(&pr) };
                let v = match p {
                    Some(p) => self.session.population_values(s, p, chan).map(|v| v.into_iter().map(|x| tr.forward(x)).filter(|x| x.is_finite()).collect::<Vec<f64>>()).unwrap_or_default(),
                    None => vec![],
                };
                if v.len() < 50 && usable[ai] {
                    usable[ai] = false;
                    skipped.push(format!("sample {s}: {} events in {} with {chan}", v.len(), path_text(&parent_path)));
                }
                vals.push(v);
            }
            let pooled: Vec<f64> = vals.iter().enumerate().filter(|(i, _)| usable[*i]).flat_map(|(_, v)| v.iter().copied()).collect();
            if pooled.is_empty() {
                return Err(format!("no events of {} on {chan}", path_text(&parent_path)));
            }
            let (lo, hi) = (sf_core::stats::percentile(&pooled, 0.1), sf_core::stats::percentile(&pooled, 99.9));
            let pad = 0.05 * (hi - lo).max(1e-9);
            let grid = flowlearn::Grid { lo: lo - pad, hi: hi + pad, m: 512 };
            let dd: Vec<Vec<f64>> = vals.iter().enumerate().map(|(i, v)| if usable[i] { flowlearn::kde(v, &grid).unwrap_or_default() } else { vec![] }).collect();
            dens.push(dd);
            grids.push(grid);
            values.push(vals);
        }
        for pi in 0..protos.len() {
            if !usable[pi] {
                return Err(format!("prototype sample {} has too few events in {}", protos[pi], path_text(&parent_path)));
            }
        }
        let axis_labels: Vec<String> = axes.iter().map(|(c, _, _)| self.session.channel_label(c)).collect();
        // k-medoids suggestion of prototypes (per axis), from all samples given
        if let Some(np) = suggest {
            let idx: Vec<usize> = (0..all.len()).filter(|&i| usable[i]).collect();
            let m = idx.len();
            let mut t = format!("flowLearn prototypes (Lux et al. 2018): each sample's density of {} on each axis (512 points, Gaussian kernel, Silverman bandwidth), L1 distances between samples, k-medoids with k = {np}:\n", path_text(&parent_path));
            let mut rows = Vec::new();
            for (a, (chan, _, _)) in axes.iter().enumerate() {
                let dist: Vec<f64> = (0..m * m).map(|q| flowlearn::l1(&dens[a][idx[q / m]], &dens[a][idx[q % m]], grids[a].step())).collect();
                let (med, assign) = flowlearn::k_medoids(&dist, m, np)?;
                let medoids: Vec<usize> = med.iter().map(|&q| all[idx[q]]).collect();
                t.push_str(&format!("  {}: gate sample(s) {}; ", axis_labels[a], medoids.iter().map(|s| s.to_string()).collect::<Vec<_>>().join(", ")));
                t.push_str(&format!("represented: {}\n", (0..m).map(|q| format!("{}->{}", all[idx[q]], medoids[assign[q]])).collect::<Vec<_>>().join(", ")));
                rows.push(Json::obj().with("channel", Json::Str(chan.clone())).with("prototypes", Json::Arr(medoids.iter().map(|&s| Json::num(s as f64)).collect())));
            }
            t.push_str("Gate the prototype sample(s) (the same gate name under the same parent), then call transfer_thresholds with prototypes and without suggest_prototypes.");
            return Ok(ToolOutput::ok(t).with_data(Json::obj().with("axes", Json::Arr(rows))));
        }
        let mut t = format!(
            "flowLearn threshold transfer (Lux et al. 2018) of {} from prototype sample(s) {}: each sample's density of {} on each gate axis (512 points, Gaussian kernel, Silverman bandwidth, on the gate's own scale) aligned to its nearest prototype's (L1) by derivative dynamic time warping; each gate edge moves to the point it is matched with.\n",
            path_text(&path),
            protos.iter().map(|s| s.to_string()).collect::<Vec<_>>().join(", "),
            path_text(&parent_path)
        );
        let mut rows = Vec::new();
        let mut applied = 0;
        for (ti, &s) in targets.iter().enumerate() {
            let ai = protos.len() + ti;
            if !usable[ai] {
                continue;
            }
            let mut moved = gate.clone();
            let mut parts = Vec::new();
            let mut axis_rows = Vec::new();
            for (a, (chan, spec, _)) in axes.iter().enumerate() {
                let tr = spec.build()?;
                // the nearest prototype on this axis
                let (pi, dist) = (0..protos.len()).map(|pi| (pi, flowlearn::l1(&dens[a][pi], &dens[a][ai], grids[a].step()))).min_by(|x, y| x.1.total_cmp(&y.1)).unwrap();
                let edges = if a == 0 { &proto_gates[pi].xs } else { &proto_gates[pi].ys };
                let path_w = flowlearn::ddtw_path(&dens[a][pi], &dens[a][ai])?;
                let mut new_edges = Vec::new();
                let mut edge_rows = Vec::new();
                for &e in edges.iter() {
                    let g = &grids[a];
                    // an edge beyond the data (an open end) stays where it is
                    let ne = if e <= g.lo || e >= g.hi { e } else { g.at(flowlearn::map_index(&path_w, g.index(e), g.m)) };
                    let (de, dn) = (tr.inverse(e), tr.inverse(ne));
                    edge_rows.push(Json::obj().with("prototype_value", jnum(de)).with("moved_value", jnum(dn)).with("shift", jnum(dn - de)).with("shift_on_scale", jnum(ne - e)).with("open_end", Json::Bool(e <= g.lo || e >= g.hi)));
                    new_edges.push(ne);
                    let _ = de;
                }
                let desc: Vec<String> = edges.iter().zip(&new_edges).map(|(e, ne)| if (e - ne).abs() < 1e-12 { format!("{} (kept)", fmt_val(tr.inverse(*e))) } else { format!("{} -> {} ({:+})", fmt_val(tr.inverse(*e)), fmt_val(tr.inverse(*ne)), fmt_val(tr.inverse(*ne) - tr.inverse(*e))) }).collect();
                parts.push(format!("{} [from sample {}, L1 {:.3}]: {}", axis_labels[a], protos[pi], dist, desc.join(", ")));
                axis_rows.push(Json::obj().with("channel", Json::Str(chan.clone())).with("prototype", Json::num(protos[pi] as f64)).with("l1_distance", jnum(dist)).with("edges", Json::Arr(edge_rows)));
                if a == 0 {
                    moved.xs = new_edges;
                } else {
                    moved.ys = new_edges;
                }
            }
            // % of parent inside a plain copy and inside the moved gate
            let inside = |g: &sf_gating::Gate| -> f64 {
                let xs = &values[0][ai];
                let total = xs.len().max(1) as f64;
                let count = (0..xs.len()).filter(|&i| g.contains(xs[i], if axes.len() > 1 { values[1][ai].get(i).copied().unwrap_or(f64::NAN) } else { 0.0 })).count();
                100.0 * count as f64 / total
            };
            let (plain, now) = (inside(&gate), inside(&moved));
            let mut line = format!("  sample {s} ({}): plain copy {plain:.2}%, moved {now:.2}% of parent; {}", self.session.sample(s).name, parts.join("; "));
            if apply {
                match self.ag_put_gate(s, &path, moved.clone()) {
                    Ok(()) => {
                        applied += 1;
                        line.push_str(" [applied]");
                    }
                    Err(e) => line.push_str(&format!(" [{e}]")),
                }
            }
            t.push_str(&line);
            t.push('\n');
            rows.push(Json::obj().with("sample", Json::num(s as f64)).with("pct_plain_copy", jnum(plain)).with("pct_moved", jnum(now)).with("axes", Json::Arr(axis_rows)));
        }
        if !skipped.is_empty() {
            t.push_str(&format!("Left out: {}.\n", skipped.join("; ")));
        }
        if apply {
            t.push_str(&format!("Applied to {applied} sample(s), one undo step each.\n"));
        } else {
            t.push_str("Nothing was changed: call again with apply true to put the moved gates on these samples (one undo step each), after checking a few with view_plot.\n");
        }
        t.push_str("A large L1 distance means the sample's density is unlike its prototype's: gate that sample as a further prototype rather than trust a transfer (suggest_prototypes finds representative samples).");
        let data = Json::obj()
            .with("method", Json::obj().with("requested", Json::Str("flowlearn".into())).with("actual", Json::Str("flowlearn".into())))
            .with("population", Json::Arr(path.iter().map(|p| Json::Str(p.clone())).collect()))
            .with("prototypes", Json::Arr(protos.iter().map(|&p| Json::num(p as f64)).collect()))
            .with("samples", Json::Arr(rows));
        Ok(ToolOutput::ok(t).with_data(data))
    }

    /// Put a moved gate on sample `t`: edit its same-named gate, or paste one under the parent (one undo step).
    fn ag_put_gate(&mut self, t: usize, path: &[String], gate: sf_gating::Gate) -> R<()> {
        let refs: Vec<&str> = path.iter().map(String::as_str).collect();
        match self.session.tree(t).find(&refs) {
            Some(tn) => match self.session.synced_group(t, tn) {
                Some(g) => Err(format!("not applied: this gate moves together in every sample of '{g}' (synced)")),
                None => self.session.edit_gate(t, tn, gate).map(|_| ()),
            },
            None => {
                let pr: Vec<&str> = refs[..refs.len() - 1].to_vec();
                let p = if pr.is_empty() { Some(GateTree::ROOT) } else { self.session.tree(t).find(&pr) };
                match p {
                    Some(p) => self.session.paste_gate(t, p, gate, refs.last().unwrap()).map(|_| ()),
                    None => Err("not applied: the parent population is missing".into()),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sample::LoadedSample;
    use sf_core::rng::Rng;

    fn j(s: &str) -> Json {
        Json::parse(s).unwrap()
    }

    fn g(r: &mut Rng) -> f64 {
        let (u, v) = (r.next_f64().max(1e-300), r.next_f64());
        (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
    }

    /// Samples of three lineages (CD4 T, CD8 T and CD3- cells, a known count each), every sample's positives shifted by `shift`
    /// times its index (a known, growing shift), the second half of the samples with twice the CD8 T cells.
    fn app(samples: usize, shift: f64) -> App {
        let mut app = App::new();
        // no window: wait_for_job waits in place for the clustering, as it does for a script or headless agent
        app.set_headless();
        for s in 0..samples {
            let mut r = Rng::new(40 + s as u64);
            let mut ev: Vec<f32> = Vec::new();
            let k = 1.0 + shift * s as f64;
            let cd8 = if 2 * s >= samples { 1200 } else { 600 };
            for (count, cd3, cd4, cd8) in [(1500, true, true, false), (cd8, true, false, true), (800, false, false, false)] {
                for _ in 0..count {
                    let val = |on: bool, m: f64, r: &mut Rng| if on { (k * m * (1.0 + 0.12 * g(r))) as f32 } else { (120.0 * g(r)) as f32 };
                    ev.extend([(60_000.0 + 5000.0 * g(&mut r)) as f32, (20_000.0 + 3000.0 * g(&mut r)) as f32]);
                    let (a, b, c) = (val(cd3, 15_000.0, &mut r), val(cd4, 8_000.0, &mut r), val(cd8, 20_000.0, &mut r));
                    ev.extend([a, b, c]);
                }
            }
            app.session.add_sample(LoadedSample::synthetic(&format!("s{s}.fcs"), &["FSC-A", "SSC-A", "CD3-A", "CD4-A", "CD8-A"], vec![262_144.0; 5], ev));
        }
        for (c, m) in [("CD3-A", "CD3"), ("CD4-A", "CD4"), ("CD8-A", "CD8")] {
            assert!(!app.run_tool("set_marker", &j(&format!(r#"{{"channel":"{c}","marker":"{m}"}}"#))).is_error);
        }
        app
    }

    #[test]
    fn meta_clustering_matches_each_lineage_across_samples() {
        let mut a = app(4, 0.05);
        let out = a.run_tool("meta_cluster_samples", &j(r#"{"markers":["CD3","CD4","CD8"],"events_per_sample":3000}"#));
        assert!(!out.is_error, "{}", out.text);
        let d = out.data.clone().unwrap();
        let metas = d.get("meta_clusters").and_then(Json::as_arr).unwrap();
        assert_eq!(metas.len(), 3, "{}", out.text);
        // every meta-cluster in every sample, and the CD8 T share doubles in samples 2 and 3
        for m in metas {
            assert_eq!(m.get("samples_present").and_then(Json::as_f64), Some(4.0), "{}", out.text);
        }
        let cd8_of = |m: &Json| m.get("centre").and_then(Json::as_obj).and_then(|c| c.iter().find(|(k, _)| k.contains("CD8")).and_then(|(_, v)| v.as_f64())).unwrap_or(0.0);
        let cd8 = metas.iter().find(|m| cd8_of(m) > 5000.0).expect("a CD8 meta-cluster");
        let pct: Vec<f64> = cd8.get("per_sample").and_then(Json::as_arr).unwrap().iter().map(|p| p.get("pct").and_then(Json::as_f64).unwrap()).collect();
        assert!((pct[0] - 100.0 * 600.0 / 2900.0).abs() < 2.0 && (pct[3] - 100.0 * 1200.0 / 3500.0).abs() < 2.0, "{pct:?}");
        assert_eq!(d.get("method").and_then(|m| m.get("actual")).and_then(Json::as_str), Some("immunoclust"));
        assert!(a.run_tool("meta_cluster_samples", &j(r#"{"samples":[0]}"#)).is_error);
    }

    #[test]
    fn the_phenotype_tree_sorts_clusters_and_tests_abundance() {
        let mut a = app(8, 0.0);
        let r = a.run_tool("run_clustering", &j(r#"{"method":"kmeans","k":6,"markers":["CD3","CD4","CD8"],"events_per_sample":1500,"seed":2}"#));
        assert!(!r.is_error, "{}", r.text);
        a.run_tool("wait_for_job", &j("{}"));
        let tree = r#"{"tree":[{"name":"T","positive":["CD3"]},{"name":"CD4 T","parent":"T","positive":["CD4"],"negative":["CD8"]},{"name":"CD8 T","parent":"T","positive":["CD8"],"negative":["CD4"]}],"groups":{"one":[0,1,2,3],"two":[4,5,6,7]}}"#;
        let out = a.run_tool("phenotype_tree", &j(tree));
        assert!(!out.is_error, "{}", out.text);
        let d = out.data.clone().unwrap();
        let node = |name: &str| d.get("nodes").and_then(Json::as_arr).unwrap().iter().find(|n| n.get("name").and_then(Json::as_str) == Some(name)).cloned().unwrap();
        let total = |name: &str| node(name).get("pct_total").and_then(Json::as_f64).unwrap();
        // 1500 events drawn per sample, so the pooled share is the mean of the samples' shares: 1500 CD4 T, 600 or
        // 1200 CD8 T and 800 double negatives per sample
        let (cd4, cd8) = (50.0 * (1500.0 / 2900.0 + 1500.0 / 3500.0), 50.0 * (600.0 / 2900.0 + 1200.0 / 3500.0));
        assert!((total("CD4 T") - cd4).abs() < 1.5, "{cd4}\n{}", out.text);
        assert!((total("CD8 T") - cd8).abs() < 1.5, "{cd8}\n{}", out.text);
        assert!((total("T") - cd4 - cd8).abs() < 1.5, "{}", out.text);
        let da = d.get("differential_abundance").and_then(Json::as_arr).unwrap();
        let p8 = da.iter().find(|r| r.get("phenotype").and_then(Json::as_str) == Some("CD8 T")).and_then(|r| r.get("p")).and_then(Json::as_f64).unwrap();
        assert!(p8 < 0.05, "CD8 T doubles in group two: p {p8}\n{}", out.text);
        // a given threshold is used and reported
        let given = a.run_tool("phenotype_tree", &j(r#"{"thresholds":{"CD8":1000000}}"#));
        assert!(given.text.contains("(given)") && given.text.contains("0 of 6 clusters positive"), "{}", given.text);
        assert!(a.run_tool("phenotype_tree", &j(r#"{"tree":[{"name":"x","parent":"nope","positive":["CD3"]}]}"#)).is_error);
    }

    #[test]
    fn thresholds_move_with_a_known_shift_and_can_be_applied() {
        // every sample's positives 25% brighter than the last sample's: a gate on the brighter half of the CD3+ cells
        // (its edge at their median on the prototype) must follow them, where a plain copy keeps nearly all of them
        let mut a = app(4, 0.25);
        let gate = r#"{"sample":0,"parent":[],"name":"T","type":"interval","x_channel":"CD3-A","x_min":15000,"x_max":262144}"#;
        assert!(!a.run_tool("create_gate", &j(gate)).is_error);
        let out = a.run_tool("transfer_thresholds", &j(r#"{"sample":0,"population":["T"]}"#));
        assert!(!out.is_error, "{}", out.text);
        let d = out.data.clone().unwrap();
        let rows = d.get("samples").and_then(Json::as_arr).unwrap();
        assert_eq!(rows.len(), 3);
        for r in rows {
            // half the CD3+ cells (1500 CD4 T + the CD8 T) of all events
            let s = r.get("sample").and_then(Json::as_f64).unwrap() as usize;
            let want = if s >= 2 { 50.0 * 2700.0 / 3500.0 } else { 50.0 * 2100.0 / 2900.0 };
            let (moved, plain) = (r.get("pct_moved").and_then(Json::as_f64).unwrap(), r.get("pct_plain_copy").and_then(Json::as_f64).unwrap());
            assert!((moved - want).abs() < 5.0, "sample {s}: {moved} against {want}\n{}", out.text);
            let edge = &r.get("axes").and_then(Json::as_arr).unwrap()[0].get("edges").and_then(Json::as_arr).unwrap()[0];
            assert_eq!(edge.get("open_end").and_then(Json::as_bool), Some(false));
            // the edge moves up roughly with the population (x 1.25^s), so a plain copy overshoots
            let shift = edge.get("shift").and_then(Json::as_f64).unwrap();
            let expected = 15_000.0 * 0.25 * s as f64;
            assert!((shift - expected).abs() < 0.35 * expected, "sample {s}: shift {shift} against {expected}\n{}", out.text);
            if s == 3 {
                assert!(plain > moved + 15.0, "a plain copy keeps nearly every CD3+ cell: {plain} against {moved}");
            }
        }
        assert!(out.text.contains("Nothing was changed"));
        let applied = a.run_tool("transfer_thresholds", &j(r#"{"sample":0,"population":["T"],"apply":true}"#));
        assert!(applied.text.contains("Applied to 3 sample(s)"), "{}", applied.text);
        assert!(a.session.tree(3).find(&["T"]).is_some());
        // prototypes suggested by k-medoids
        let sug = a.run_tool("transfer_thresholds", &j(r#"{"sample":0,"population":["T"],"suggest_prototypes":2}"#));
        assert!(!sug.is_error && sug.text.contains("k-medoids"), "{}", sug.text);
        // not a 1-D threshold gate
        assert!(a.run_tool("transfer_thresholds", &j(r#"{"sample":0,"population":[]}"#)).is_error);
    }

    #[test]
    fn run_clustering_takes_flowpeaks_and_immunoclust() {
        let mut a = app(2, 0.0);
        for m in ["flowpeaks", "immunoclust"] {
            let r = a.run_tool("run_clustering", &j(&format!(r#"{{"method":"{m}","markers":["CD3","CD4","CD8"],"events_per_sample":1500,"seed":3}}"#)));
            assert!(!r.is_error, "{m}: {}", r.text);
            a.run_tool("wait_for_job", &j("{}"));
            let desc = a.run_tool("describe_clusters", &j("{}"));
            assert!(!desc.is_error, "{}", desc.text);
            let c = a.disc.clus.as_ref().unwrap();
            assert_eq!(c.actual, c.requested);
            assert!(c.n_clusters >= 3 && c.n_clusters <= 6, "{m}: {} clusters\n{}", c.n_clusters, desc.text);
            assert!(desc.text.contains(if m == "flowpeaks" { "flowPeaks" } else { "immunoClust" }), "{}", desc.text);
        }
    }
}
