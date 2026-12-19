//! `compare_hyperspheres` for AI agents: differential abundance without clusters (Lun, Richard & Marioni 2017,
//! written from the paper): each sample's cells counted inside hyperspheres around sampled cells of the pooled
//! events, every hypersphere's counts tested between two groups with a count model that takes covariates, and the
//! spatial FDR over the marker space (`sf_core::hypersphere`). Uses the events pooled by run_dim_reduction or
//! run_clustering, on their transformed scale.

use super::assistant_composition::{parse_covariates, Covariate};
use super::diff_view::{HyperReport, HyperTop};
use super::App;
use crate::assist::ToolOutput;
use sf_core::glm::{abundance_test, AbundanceMethod, Design};
use sf_core::hypersphere::{choose_centres, hypersphere_counts, spatial_fdr};
use sf_core::json::Json;
use std::collections::BTreeMap;

type R<T> = Result<T, String>;

fn fmt_p(p: f64) -> String {
    if !p.is_finite() { "-".into() } else if p < 1e-4 { format!("{p:.1e}") } else { format!("{p:.4}") }
}

impl App {
    pub(super) fn run_hyper_tool(&mut self, name: &str, input: &Json) -> Option<ToolOutput> {
        let r = match name {
            "compare_hyperspheres" => self.hs_run(input),
            _ => return None,
        };
        Some(r.map(ToolOutput::ok).unwrap_or_else(ToolOutput::err))
    }

    fn hs_run(&mut self, input: &Json) -> R<String> {
        self.d_status();
        let Some(inp) = self.disc.input.as_ref() else {
            return Err("there are no pooled events yet: run_dim_reduction (or run_clustering) on the samples of both groups, then wait_for_job".into());
        };
        let groups = self.parse_groups(input, 2)?;
        if groups.len() != 2 {
            return Err("give exactly two groups; the first is the reference (log fold change = second vs first)".into());
        }
        let pooled: std::collections::BTreeSet<usize> = inp.rows.iter().map(|r| r.0).collect();
        let (mut samples, mut labels) = (Vec::new(), Vec::new());
        for (g, members) in &groups {
            for &s in members {
                if samples.contains(&s) {
                    return Err(format!("sample {s} is in both groups"));
                }
                if !pooled.contains(&s) {
                    return Err(format!("sample {s} ({}) was not pooled; run_dim_reduction or run_clustering with it", self.session.sample(s).name));
                }
                samples.push(s);
                labels.push(g.clone());
            }
        }
        let slot: BTreeMap<usize, usize> = samples.iter().enumerate().map(|(i, &s)| (s, i)).collect();
        let d = inp.d();
        // the events of the samples in the groups
        let keep: Vec<usize> = (0..inp.n()).filter(|&i| slot.contains_key(&inp.rows[i].0) && (0..d).all(|j| inp.feats[i * d + j].is_finite())).collect();
        let n = keep.len();
        let x: Vec<f64> = keep.iter().flat_map(|&i| inp.feats[i * d..(i + 1) * d].iter().copied()).collect();
        let sample_of: Vec<usize> = keep.iter().map(|&i| slot[&inp.rows[i].0]).collect();
        let mut totals = vec![0.0; samples.len()];
        for &s in &sample_of {
            totals[s] += 1.0;
        }
        if totals.iter().any(|&t| t == 0.0) {
            return Err("a sample in the groups has no pooled events".into());
        }
        let tol = input.get("tol").and_then(Json::as_f64).filter(|t| *t > 0.0).unwrap_or(0.5);
        let radius = tol * (d as f64).sqrt();
        let m = input.get("hyperspheres").and_then(Json::as_f64).map_or(1000, |v| v.clamp(10.0, 20_000.0) as usize);
        let seed = input.get("seed").and_then(Json::as_f64).map_or(1, |v| v.max(0.0) as u64);
        let min_count = input.get("min_count").and_then(Json::as_f64).filter(|v| *v >= 0.0).unwrap_or(5.0);
        let alpha = input.get("alpha").and_then(Json::as_f64).filter(|a| *a > 0.0 && *a < 1.0).unwrap_or(0.1);
        let method = match input.get("model").and_then(Json::as_str).unwrap_or("negbin") {
            "negbin" | "negative_binomial" => AbundanceMethod::NegBin,
            "quasibinomial" | "quasi" => AbundanceMethod::QuasiBinomial,
            m => return Err(format!("model must be negbin or quasibinomial, not '{m}'")),
        };
        let centres = choose_centres(n, m, seed);
        let counts = hypersphere_counts(&x, n, d, &sample_of, samples.len(), &centres, radius);
        let tested: Vec<usize> = (0..centres.len()).filter(|&c| counts[c].iter().sum::<f64>() / samples.len() as f64 >= min_count).collect();
        if tested.len() < 2 {
            return Err(format!("{} hypersphere(s) hold at least {min_count} events per sample on average; raise tol (now {tol}) or lower min_count", tested.len()));
        }
        let covs = parse_covariates(input, &samples)?;
        let mut b = Design::builder(samples.len()).factor_with_reference("group", &labels, &groups[0].0);
        for (cname, c) in &covs {
            b = match c {
                Covariate::Numeric(v) => b.numeric(cname, v),
                Covariate::Factor(v) => b.factor(cname, v),
            };
        }
        let design = b.build()?;
        let contrast = design.contrast(&[(format!("group[T.{}]", groups[1].0).as_str(), 1.0)])?;
        let rows: Vec<Vec<f64>> = tested.iter().map(|&c| counts[c].clone()).collect();
        let res = abundance_test(&rows, &totals, &design, &contrast, method, 0.95)?;
        let p: Vec<f64> = res.rows.iter().map(|r| r.as_ref().map_or(f64::NAN, |r| r.p)).collect();
        let coords: Vec<f64> = tested.iter().flat_map(|&c| x[centres[c] * d..(centres[c] + 1) * d].iter().copied()).collect();
        let q = spatial_fdr(&coords, d, &p);
        let est: Vec<f64> = res.rows.iter().map(|r| r.as_ref().map_or(f64::NAN, |r| r.estimate)).collect();
        let sig: Vec<usize> = (0..tested.len()).filter(|&t| q[t] < alpha).collect();
        let up = sig.iter().filter(|&&t| est[t] > 0.0).count();
        let feats = &inp.request.features;
        let mname = |j: usize| self.session.marker(&feats[j]).unwrap_or_else(|| feats[j].clone());
        let mut out = format!(
            "Hyperspheres (Lun et al. 2017): {} centres drawn from {} pooled events of {} samples ({} vs {}), radius {:.3} = tol {tol} x sqrt({d} markers) on the {} scale; {} hold at least {min_count} events per sample on average and were tested with the {} model{} (estimate = log fold change of the share, {} vs {}). Spatial FDR (weighted Benjamini-Hochberg, weight 1/local density of hyperspheres).\n",
            centres.len(),
            n,
            samples.len(),
            groups[1].0,
            groups[0].0,
            radius,
            inp.request.transform.describe(),
            tested.len(),
            if method == AbundanceMethod::NegBin { "negative binomial" } else { "quasi-binomial" },
            if covs.is_empty() { String::new() } else { format!(" adjusted for {}", covs.keys().cloned().collect::<Vec<_>>().join(", ")) },
            groups[1].0,
            groups[0].0
        );
        let untestable = res.rows.iter().filter(|r| r.is_err()).count();
        out.push_str(&format!("{} hypersphere(s) with spatial FDR < {alpha}: {up} more abundant in {}, {} less.{}\n", sig.len(), groups[1].0, sig.len() - up, if untestable > 0 { format!(" {untestable} could not be fitted (e.g. all zero in one group).") } else { String::new() }));
        let mut report = HyperReport {
            reference: groups[0].0.clone(),
            other: groups[1].0.clone(),
            alpha,
            drawn: centres.len(),
            tested: tested.len(),
            up,
            down: sig.len() - up,
            untestable,
            by_cluster: Vec::new(),
            points: (0..tested.len()).map(|t| (est[t], p[t], q[t])).collect(),
            markers: (0..d).take(12).map(|j| mname(j)).collect(),
            top: Vec::new(),
        };
        // by cluster, when there are clusters: where the changed hyperspheres sit
        if let Some(clus) = self.disc.clus.as_ref().filter(|c| c.labels.len() == inp.n()) {
            let mut per: BTreeMap<usize, (usize, usize, usize)> = BTreeMap::new();
            for (t, &c) in tested.iter().enumerate() {
                if let Some(k) = clus.labels[keep[centres[c]]] {
                    let e = per.entry(k).or_default();
                    e.0 += 1;
                    if q[t] < alpha {
                        if est[t] > 0.0 { e.1 += 1 } else { e.2 += 1 }
                    }
                }
            }
            out.push_str("By cluster (hyperspheres centred in it: tested / up / down):\n");
            for (k, (tt, u, dn)) in &per {
                let name = self.disc.names.get(*k).cloned().filter(|s| !s.is_empty()).unwrap_or_else(|| format!("Cluster {}", k + 1));
                report.by_cluster.push((name.clone(), *tt, *u, *dn));
                out.push_str(&format!("  {name}: {tt} / {u} / {dn}{}\n", if *u + *dn > 0 && (*u + *dn) * 2 >= *tt { "  <- most of it changed" } else { "" }));
            }
        }
        let mut order: Vec<usize> = (0..tested.len()).filter(|&t| q[t].is_finite()).collect();
        order.sort_by(|&a, &b| q[a].total_cmp(&q[b]).then(p[a].total_cmp(&p[b])));
        let top = input.get("top").and_then(Json::as_f64).map_or(8, |v| v.max(1.0) as usize);
        let shown: Vec<usize> = (0..d).take(12).collect();
        out.push_str(&format!("Top {} (centre's marker values: {}):\n", top.min(order.len()), shown.iter().map(|&j| mname(j)).collect::<Vec<_>>().join(", ")));
        for &t in order.iter().take(top) {
            let c = centres[tested[t]];
            report.top.push(HyperTop { logfc: est[t], p: p[t], q: q[t], mean_events: counts[tested[t]].iter().sum::<f64>() / samples.len() as f64, at: shown.iter().map(|&j| x[c * d + j]).collect() });
        }
        for h in &report.top {
            out.push_str(&format!(
                "  logFC {:+.2}  p {}  q {}  mean events {:.1}  at [{}]\n",
                h.logfc,
                fmt_p(h.p),
                fmt_p(h.q),
                h.mean_events,
                h.at.iter().map(|v| format!("{v:.2}")).collect::<Vec<_>>().join(", ")
            ));
        }
        self.cmp.diff.hyper = Some(report);
        out.push_str("Each sample is one unit (its counts, not its cells, are the data). Hyperspheres overlap, so neighbouring ones report the same change: read them as regions, and see where they sit with the clusters or on the map.");
        Ok(out)
    }
}
