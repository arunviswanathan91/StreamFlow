//! `compare_samples` for AI agents: how different are whole samples, every marker at once? Distances between the
//! samples' event distributions by optimal transport (sliced Wasserstein, or the Sinkhorn divergence), which samples
//! stand apart and on which markers, and - with groups - whether the groups differ (PERMANOVA on the distances).

use super::App;
use crate::assist::ToolOutput;
use sf_core::json::Json;
use sf_gating::GateTree;

type R<T> = Result<T, String>;

fn text<'a>(input: &'a Json, key: &str) -> Option<&'a str> {
    input.get(key).and_then(Json::as_str).map(str::trim).filter(|s| !s.is_empty())
}

fn fmt_p(p: f64) -> String {
    if p < 1e-4 { format!("{p:.1e}") } else { format!("{p:.4}") }
}

impl App {
    pub(super) fn run_ot_tool(&mut self, name: &str, input: &Json) -> Option<ToolOutput> {
        let r = match name {
            "compare_samples" => self.o_compare(input),
            _ => return None,
        };
        Some(r.map(ToolOutput::ok).unwrap_or_else(ToolOutput::err))
    }

    fn o_compare(&mut self, input: &Json) -> R<String> {
        use sf_core::ot::{lot_embedding, random_directions, sinkhorn_divergence, sliced_wasserstein_directions, wasserstein_1d};
        let n_all = self.session.samples().len();
        if n_all < 2 {
            return Err("Load at least two samples to compare.".into());
        }
        let samples: Vec<usize> = match input.get("samples").and_then(Json::as_arr) {
            Some(a) => a.iter().map(|v| v.as_f64().filter(|&i| i >= 0.0 && (i as usize) < n_all).map(|i| i as usize).ok_or(format!("samples are numbered 0 to {}", n_all - 1))).collect::<R<_>>()?,
            None => (0..n_all).collect(),
        };
        if samples.len() < 2 {
            return Err("give at least two samples".into());
        }
        if samples.len() > 60 {
            return Err(format!("{} samples: compare at most 60 at a time (pairs grow with the square)", samples.len()));
        }
        let groups = match input.get("groups") {
            Some(_) => Some(self.parse_groups(input, 2)?),
            None => None,
        };
        let first = samples[0];
        let channels: Vec<String> = match input.get("markers").and_then(Json::as_arr) {
            Some(list) => list.iter().filter_map(Json::as_str).map(|c| self.find_channel(first, c)).collect::<R<_>>()?,
            None => super::discover_view::default_features(self.session.sample(first)),
        };
        if channels.is_empty() {
            return Err("no markers to compare: name them in 'markers'".into());
        }
        let labels: Vec<String> = channels.iter().map(|c| self.session.channel_label(c)).collect();
        let path: Vec<String> = input.get("population").and_then(Json::as_arr).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).filter(|s| s != "All Events").collect()).unwrap_or_default();
        let refs: Vec<&str> = path.iter().map(String::as_str).collect();
        let cofactor = input.get("cofactor").and_then(Json::as_f64).filter(|c| *c > 0.0).unwrap_or(150.0);
        let (sinkhorn, lot) = match text(input, "method").unwrap_or("sliced") {
            "sliced" | "sliced_wasserstein" => (false, false),
            "sinkhorn" | "sinkhorn_divergence" => (true, false),
            "lot" | "linear_ot" => (false, true),
            m => return Err(format!("method must be sliced, sinkhorn or lot, not '{m}'")),
        };
        let per = input.get("events_per_sample").and_then(Json::as_f64).map(|v| v as usize).filter(|&v| v >= 50).unwrap_or(if sinkhorn || lot { 1000 } else { 2000 });
        if lot && per > 5000 {
            return Err("LOT stores a reference x events matrix per sample: use at most 5000 events per sample".into());
        }
        if sinkhorn && per > 3000 {
            return Err("the Sinkhorn divergence stores an events x events matrix per pair: use at most 3000 events per sample".into());
        }
        let seed = input.get("seed").and_then(Json::as_f64).map(|v| v as u64).unwrap_or(1);
        let d = channels.len();
        // each sample's events: rows of d transformed values (seeded subsample)
        let mut clouds: Vec<Vec<f64>> = Vec::new();
        for (k, &s) in samples.iter().enumerate() {
            if let Some(c) = channels.iter().find(|c| self.session.sample(s).channel_index(c).is_none()) {
                return Err(format!("sample {s} ({}) has no channel {c}", self.session.sample(s).name));
            }
            let node = if path.is_empty() { GateTree::ROOT } else { self.session.tree(s).find(&refs).ok_or(format!("sample {s} has no population {}", path.join(" > ")))? };
            let mut rows = self.session.population_rows(s, node)?;
            if rows.len() < 20 {
                return Err(format!("sample {s} ({}) has only {} events in the population: too few to compare", self.session.sample(s).name, rows.len()));
            }
            if rows.len() > per {
                let mut rng = sf_core::rng::Rng::new(seed + k as u64);
                rows = rng.choose_sorted(rows.len(), per).into_iter().map(|i| rows[i]).collect();
            }
            let smp = self.session.sample(s);
            let dc = smp.channels.len();
            let idx: Vec<usize> = channels.iter().map(|c| smp.channel_index(c).unwrap()).collect();
            let mut flat = Vec::with_capacity(rows.len() * d);
            for &r in &rows {
                let v: Vec<f64> = idx.iter().map(|&c| crate::batch_norm::forward(smp.events[r * dc + c] as f64, cofactor)).collect();
                if v.iter().all(|x| x.is_finite()) {
                    flat.extend(v);
                }
            }
            clouds.push(flat);
        }
        let n = samples.len();
        let mut dist = vec![0.0; n * n];
        let mut note;
        // LOT: every sample's transport map from one shared reference cloud, as a vector (kept for the group reading)
        let mut lot_parts: Option<(Vec<f64>, usize, Vec<Vec<f64>>)> = None;
        if lot {
            // reference: an equal, seeded share of every sample's events, pooled
            let ref_n = input.get("reference_size").and_then(Json::as_f64).map(|v| v as usize).filter(|&v| (50..=1000).contains(&v)).unwrap_or(300);
            let each = (ref_n / n).max(1);
            let mut reference = Vec::new();
            for (k, c) in clouds.iter().enumerate() {
                let m = c.len() / d;
                let mut rng = sf_core::rng::Rng::new(seed + 1000 + k as u64);
                for i in rng.choose_sorted(m, each.min(m)) {
                    reference.extend_from_slice(&c[i * d..(i + 1) * d]);
                }
            }
            let nr = reference.len() / d;
            let mean: Vec<f64> = (0..d).map(|j| (0..nr).map(|i| reference[i * d + j]).sum::<f64>() / nr as f64).collect();
            let var: f64 = (0..d).map(|j| (0..nr).map(|i| (reference[i * d + j] - mean[j]).powi(2)).sum::<f64>() / nr as f64).sum();
            let mut eps = 0.05 * var.max(1e-9);
            let mut embeds = Vec::new();
            let mut raised = false;
            for c in &clouds {
                let e = match lot_embedding(&reference, None, d, c, None, eps) {
                    Ok(e) => e,
                    Err(_) if !raised => {
                        // one retry with a wider blur for every sample, so all embeddings share one eps
                        raised = true;
                        eps *= 5.0;
                        embeds.clear();
                        let mut again = Vec::new();
                        for c2 in &clouds {
                            again.push(lot_embedding(&reference, None, d, c2, None, eps)?);
                        }
                        embeds = again;
                        break;
                    }
                    Err(e) => return Err(e),
                };
                embeds.push(e);
            }
            for a in 0..n {
                for b in a + 1..n {
                    let v = embeds[a].iter().zip(&embeds[b]).map(|(x, y)| (x - y).powi(2)).sum::<f64>().sqrt();
                    dist[a * n + b] = v;
                    dist[b * n + a] = v;
                }
            }
            note = format!(
                "linear optimal transport (LOT; Wang et al. 2013, Moosmüller & Cloninger 2023): each sample's entropic transport map from one shared reference of {nr} pooled events (eps = {eps:.3}, {}% of the reference's total variance), distances between the maps approximate Wasserstein-2 in arcsinh units, {n} transport problems instead of {} pairs",
                if raised { 25 } else { 5 },
                n * (n - 1) / 2
            );
            lot_parts = Some((reference, nr, embeds));
        } else if sinkhorn {
            // eps from the pooled variance, so the blur is the same for every pair
            let pooled: Vec<f64> = clouds.concat();
            let m = pooled.len() / d;
            let var: f64 = (0..d)
                .map(|j| {
                    let col: Vec<f64> = (0..m).map(|i| pooled[i * d + j]).collect();
                    let mean = col.iter().sum::<f64>() / m as f64;
                    col.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / m as f64
                })
                .sum();
            let eps = 0.05 * var;
            let mut unconverged = 0;
            for a in 0..n {
                for b in a + 1..n {
                    let r = sinkhorn_divergence(&clouds[a], None, &clouds[b], None, d, eps, 5000, 1e-6)?;
                    if !r.converged {
                        unconverged += 1;
                    }
                    let v = r.divergence.max(0.0).sqrt();
                    dist[a * n + b] = v;
                    dist[b * n + a] = v;
                }
            }
            note = format!("Sinkhorn divergence (eps = 5% of the total variance, {eps:.3}), shown as its square root (comparable to a Wasserstein-2 distance in arcsinh units)");
            if unconverged > 0 {
                note.push_str(&format!("; {unconverged} pair(s) did not fully converge in 5000 iterations"));
            }
        } else {
            let dirs = random_directions(d, 200, seed);
            for a in 0..n {
                for b in a + 1..n {
                    let v = sliced_wasserstein_directions(&clouds[a], None, &clouds[b], None, d, &dirs, 2.0)?;
                    dist[a * n + b] = v;
                    dist[b * n + a] = v;
                }
            }
            note = "sliced Wasserstein-2 distance over 200 seeded directions, in arcsinh units".to_string();
        }
        let where_ = if path.is_empty() { "All Events".to_string() } else { path.join(" > ") };
        let name = |s: usize| self.session.sample(s).name.trim_end_matches(".fcs").to_string();
        let mut out = format!("Compared {n} samples on {where_}, {d} markers ({}), up to {per} events each (seeded), arcsinh cofactor {cofactor}: {note}.\n", labels.join(", "));
        if n <= 12 {
            out.push_str("Distances:\n         ");
            for b in 0..n {
                out.push_str(&format!(" {:>7}", format!("s{}", samples[b])));
            }
            out.push('\n');
            for a in 0..n {
                out.push_str(&format!("  {:>6} ", format!("s{}", samples[a])));
                for b in 0..n {
                    out.push_str(&format!(" {:>7.3}", dist[a * n + b]));
                }
                out.push('\n');
            }
        }
        // who stands apart: each sample's median distance to the others, robust z across samples
        let med: Vec<f64> = (0..n).map(|a| sf_core::stats::median(&(0..n).filter(|&b| b != a).map(|b| dist[a * n + b]).collect::<Vec<_>>())).collect();
        let centre = sf_core::stats::median(&med);
        let mad = 1.4826 * sf_core::stats::median(&med.iter().map(|m| (m - centre).abs()).collect::<Vec<_>>());
        let mut order: Vec<usize> = (0..n).collect();
        order.sort_by(|a, b| med[*b].total_cmp(&med[*a]));
        out.push_str("Median distance to the other samples (largest first):\n");
        for &a in order.iter().take(8) {
            let z = if mad > 0.0 { (med[a] - centre) / mad } else { 0.0 };
            out.push_str(&format!("  sample {} {}: {:.3}{}\n", samples[a], name(samples[a]), med[a], if z > 3.0 { format!("  <- stands apart (robust z {z:.1})") } else { String::new() }));
        }
        // what makes the most distant sample different: per marker, its 1-D distance to all the others pooled
        let top = order[0];
        let rest: Vec<usize> = (0..n).filter(|&b| b != top).collect();
        let mut per_marker: Vec<(f64, usize)> = (0..d)
            .map(|j| {
                let mine: Vec<f64> = clouds[top].chunks(d).map(|r| r[j]).collect();
                let others: Vec<f64> = rest.iter().flat_map(|&b| clouds[b].chunks(d).map(move |r| r[j])).collect();
                (wasserstein_1d(&mine, None, &others, None, 1.0).unwrap_or(0.0), j)
            })
            .collect();
        per_marker.sort_by(|a, b| b.0.total_cmp(&a.0));
        out.push_str(&format!(
            "Sample {} differs from the others most on: {} (1-D Wasserstein-1 in arcsinh units).\n",
            samples[top],
            per_marker.iter().take(3).map(|(v, j)| format!("{} {v:.3}", labels[*j])).collect::<Vec<_>>().join(", ")
        ));
        // the Batches tab reads these numbers, not its own
        let mut report = super::batches_view::DistReport {
            samples: samples.clone(),
            population: crate::stats_table::pop_label(&path),
            method: (if lot { "linear optimal transport" } else if sinkhorn { "Sinkhorn divergence" } else { "sliced Wasserstein-2" }).to_string(),
            dist: dist.clone(),
            z: med.iter().map(|m| if mad > 0.0 { (m - centre) / mad } else { 0.0 }).collect(),
            med: med.clone(),
            top,
            top_markers: per_marker.iter().take(3).map(|(v, j)| (labels[*j].clone(), *v)).collect(),
            groups: None,
        };
        // groups: PERMANOVA on these distances
        if let Some(groups) = groups {
            let mut members: Vec<(usize, usize)> = Vec::new(); // (index in `samples`, group)
            for (gi, (_, m)) in groups.iter().enumerate() {
                for s in m {
                    let k = samples.iter().position(|x| x == s).ok_or(format!("sample {s} is in a group but not among the samples compared"))?;
                    members.push((k, gi));
                }
            }
            let m = members.len();
            let sub: Vec<f64> = members.iter().flat_map(|&(a, _)| members.iter().map(move |&(b, _)| (a, b))).map(|(a, b)| dist[a * n + b]).collect();
            let group: Vec<usize> = members.iter().map(|x| x.1).collect();
            let perms = input.get("permutations").and_then(Json::as_f64).map(|v| v as usize).filter(|&v| (99..=99_999).contains(&v)).unwrap_or(999);
            let pm = sf_core::compositional::permanova(&sub, m, &group, None, perms, seed)?;
            let (mut within, mut between) = (Vec::new(), Vec::new());
            for a in 0..m {
                for b in a + 1..m {
                    if group[a] == group[b] { within.push(sub[a * m + b]) } else { between.push(sub[a * m + b]) }
                }
            }
            let mean = |v: &[f64]| if v.is_empty() { f64::NAN } else { v.iter().sum::<f64>() / v.len() as f64 };
            out.push_str(&format!(
                "Groups ({}): mean distance within groups {:.3}, between groups {:.3}; PERMANOVA on these distances pseudo-F {:.3}, R² {:.3}, p {} ({perms} permutations).\n",
                groups.iter().map(|(g, m)| format!("{g} n={}", m.len())).collect::<Vec<_>>().join(", "),
                mean(&within),
                mean(&between),
                pm.pseudo_f,
                pm.r2,
                fmt_p(pm.p)
            ));
            report.groups = Some(super::batches_view::GroupDist { within: mean(&within), between: mean(&between), pseudo_f: pm.pseudo_f, r2: pm.r2, p: pm.p, perms });
            // LOT can say where the groups differ: the difference of the first two groups' mean transport maps,
            // per marker (share of its squared length) and where in the reference it is largest
            if let (Some((reference, nr, embeds)), true) = (&lot_parts, groups.len() >= 2) {
                let avg = |gi: usize| -> Vec<f64> {
                    let ks: Vec<usize> = members.iter().filter(|x| x.1 == gi).map(|x| x.0).collect();
                    (0..nr * d).map(|t| ks.iter().map(|&k| embeds[k][t]).sum::<f64>() / ks.len().max(1) as f64).collect()
                };
                let (g0, g1) = (avg(0), avg(1));
                let delta: Vec<f64> = g1.iter().zip(&g0).map(|(a, b)| a - b).collect();
                let total: f64 = delta.iter().map(|x| x * x).sum::<f64>().max(1e-300);
                let mut share: Vec<(f64, usize)> = (0..d).map(|j| ((0..*nr).map(|i| delta[i * d + j].powi(2)).sum::<f64>() / total, j)).collect();
                share.sort_by(|a, b| b.0.total_cmp(&a.0));
                // the reference events that move most between the groups, and which way on the top marker
                let mut moved: Vec<(f64, usize)> = (0..*nr).map(|i| ((0..d).map(|j| delta[i * d + j].powi(2)).sum::<f64>(), i)).collect();
                moved.sort_by(|a, b| b.0.total_cmp(&a.0));
                let top_k = (*nr / 10).max(1);
                let jtop = share[0].1;
                let shift: f64 = moved[..top_k].iter().map(|&(_, i)| delta[i * d + jtop] / (1.0 / *nr as f64).sqrt()).sum::<f64>() / top_k as f64;
                let centre: Vec<String> = (0..d).map(|j| format!("{} {:.2}", labels[j], sf_core::stats::median(&moved[..top_k].iter().map(|&(_, i)| reference[i * d + j]).collect::<Vec<_>>()))).collect();
                out.push_str(&format!(
                    "Where {} differs from {} (difference of the groups' mean transport maps): carried by {}; the tenth of the reference that moves most sits at {} (arcsinh medians) and moves by {:+.2} on {} on average.\n",
                    groups[1].0,
                    groups[0].0,
                    share.iter().take(3).map(|(s, j)| format!("{} {:.0}%", labels[*j], 100.0 * s)).collect::<Vec<_>>().join(", "),
                    centre.join(", "),
                    shift,
                    labels[jtop]
                ));
            }
        }
        out.push_str("A sample that stands apart may be a real biological outlier, a staining or instrument problem, or a different batch: look at it with view_plot before excluding or normalising it.");
        self.xs.dist = Some(report);
        Ok(out)
    }
}
