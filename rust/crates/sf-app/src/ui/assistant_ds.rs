//! `differential_state` for AI agents: does a marker's level inside a cluster differ between two groups of samples?
//! The diffcyt-DS approach (Weber et al. 2019) written from the papers: one value per sample, cluster and marker
//! (the median on the scale the clustering used), a linear model per cluster x marker with the group and any
//! covariates, and empirical-Bayes moderated t statistics that share variance information across all of them
//! (Smyth 2004; `sf_core::glm::moderated_linear`), with Benjamini-Hochberg q values.

use super::assistant_composition::{parse_covariates, Covariate};
use super::diff_view::{DsReport, DsRow};
use super::App;
use crate::assist::ToolOutput;
use sf_core::glm::{moderated_linear, Design};
use sf_core::json::Json;
use sf_core::ptest::{p_adjust, Adjust};
use std::collections::BTreeMap;

type R<T> = Result<T, String>;

fn fmt_p(p: f64) -> String {
    if p < 1e-4 { format!("{p:.1e}") } else { format!("{p:.4}") }
}

impl App {
    pub(super) fn run_ds_tool(&mut self, name: &str, input: &Json) -> Option<ToolOutput> {
        let r = match name {
            "differential_state" => self.ds_run(input),
            _ => return None,
        };
        Some(r.map(ToolOutput::ok).unwrap_or_else(ToolOutput::err))
    }

    fn ds_run(&mut self, input: &Json) -> R<String> {
        self.d_status();
        let (Some(inp), Some(res)) = (self.disc.input.as_ref(), self.disc.clus.as_ref()) else {
            return Err("there are no clusters yet: run_dim_reduction (or run_clustering on its own), run_clustering, then wait_for_job".into());
        };
        let groups = self.parse_groups(input, 2)?;
        if groups.len() != 2 {
            return Err("give exactly two groups; the first is the reference (the estimate is second minus first)".into());
        }
        let pooled: std::collections::BTreeSet<usize> = inp.rows.iter().map(|r| r.0).collect();
        let mut samples: Vec<usize> = Vec::new();
        let mut labels: Vec<String> = Vec::new();
        for (g, members) in &groups {
            for &s in members {
                if samples.contains(&s) {
                    return Err(format!("sample {s} is in both groups"));
                }
                if !pooled.contains(&s) {
                    return Err(format!("sample {s} ({}) was not pooled for the clustering; run_dim_reduction or run_clustering with it", self.session.sample(s).name));
                }
                samples.push(s);
                labels.push(g.clone());
            }
        }
        let feats = inp.request.features.clone();
        // the channels to test: the clustering markers by default; any other channel ('state' markers) is read from
        // the events and put on the same scale
        let chans: Vec<String> = match input.get("markers").and_then(Json::as_arr) {
            Some(a) => a.iter().map(|m| self.find_channel(samples[0], m.as_str().unwrap_or_default())).collect::<R<Vec<_>>>()?,
            None => feats.clone(),
        };
        if chans.is_empty() {
            return Err("'markers' is empty".into());
        }
        let in_feats: Vec<Option<usize>> = chans.iter().map(|c| feats.iter().position(|f| f == c)).collect();
        let n_state = in_feats.iter().filter(|f| f.is_none()).count();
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

        // per (sample, cluster): the transformed values of every channel tested
        let (k, d, m) = (res.n_clusters, inp.d(), chans.len());
        let tf = inp.request.transform;
        let slot: BTreeMap<usize, usize> = samples.iter().enumerate().map(|(i, &s)| (s, i)).collect();
        let cols: Vec<Vec<Option<usize>>> = samples.iter().map(|&s| chans.iter().map(|c| self.session.sample(s).channel_index(c)).collect()).collect();
        let mut vals: Vec<Vec<Vec<f64>>> = vec![vec![Vec::new(); m]; samples.len() * k];
        for (i, &(s, row)) in inp.rows.iter().enumerate() {
            let (Some(&si), Some(c)) = (slot.get(&s), res.labels[i]) else { continue };
            let smp = self.session.sample(s);
            let nch = smp.channels.len();
            for j in 0..m {
                let v = match (in_feats[j], cols[si][j]) {
                    (Some(f), _) => inp.feats[i * d + f],
                    (None, Some(col)) => tf.apply(smp.events[row as usize * nch + col] as f64),
                    (None, None) => f64::NAN,
                };
                if v.is_finite() {
                    vals[si * k + c][j].push(v);
                }
            }
        }
        let min_events = crate::embed::MIN_EVENTS_FOR_MEDIAN;
        let mut keys: Vec<(usize, usize)> = Vec::new();
        let mut y: Vec<Vec<f64>> = Vec::new();
        for c in 0..k {
            for j in 0..m {
                keys.push((c, j));
                y.push((0..samples.len()).map(|si| { let v = &vals[si * k + c][j]; if v.len() >= min_events { sf_core::stats::median(v) } else { f64::NAN } }).collect());
            }
        }
        let (rows, (d0, s0)) = moderated_linear(&y, &design, &contrast)?;
        let ok: Vec<usize> = (0..rows.len()).filter(|&r| rows[r].is_ok()).collect();
        let q = p_adjust(&ok.iter().map(|&r| rows[r].as_ref().map_or(1.0, |x| x.p)).collect::<Vec<_>>(), Adjust::BH);
        let mut table: Vec<(usize, f64)> = ok.iter().zip(&q).map(|(&r, &qv)| (r, qv)).collect();
        table.sort_by(|a, b| a.1.total_cmp(&b.1).then(rows[a.0].as_ref().map_or(1.0, |x| x.p).total_cmp(&rows[b.0].as_ref().map_or(1.0, |x| x.p))));
        let alpha = input.get("alpha").and_then(Json::as_f64).filter(|a| *a > 0.0 && *a < 1.0).unwrap_or(0.05);
        let top = input.get("top").and_then(Json::as_f64).map_or(20, |t| t.max(1.0) as usize);
        let hits = table.iter().filter(|t| t.1 < alpha).count();
        let name = |c: usize| self.disc.names.get(c).cloned().filter(|n| !n.is_empty()).unwrap_or_else(|| format!("Cluster {}", c + 1));
        let mname = |j: usize| self.session.marker(&chans[j]).map_or(chans[j].clone(), |mk| format!("{mk} ({})", chans[j]));
        let adjusted: Vec<String> = design.names().iter().filter(|c| *c != "Intercept" && !c.starts_with("group[")).cloned().collect();
        let mut out = format!(
            "Differential state, {} vs {} ({} vs {} samples): the median of each marker inside each cluster, per sample, on the clustering scale ({}); a linear model per cluster x marker with the group{}; moderated t (empirical Bayes, Smyth 2004: prior df {}, prior variance {:.4}); Benjamini-Hochberg q over the {} cluster x marker rows tested.\n",
            groups[1].0,
            groups[0].0,
            groups[1].1.len(),
            groups[0].1.len(),
            inp.request.transform.describe(),
            if adjusted.is_empty() { " (no covariates given)".to_string() } else { format!(", adjusted for {}", adjusted.join(", ")) },
            if d0.is_infinite() { "infinite: the rows' variances differ no more than chance".to_string() } else { format!("{d0:.1}") },
            s0,
            ok.len()
        );
        out.push_str(&format!("{hits} row(s) with q < {alpha}. Top {}:\n", top.min(table.len())));
        out.push_str(&format!("  {:<18} {:<22} {:>9} {:>9} {:>9} {:>8} {:>10} {:>9}\n", "cluster", "marker", groups[0].0.chars().take(9).collect::<String>(), groups[1].0.chars().take(9).collect::<String>(), "estimate", "t", "p", "q"));
        // every tested row, smallest q first, as the Stats Comparison panel shows them; the top ones are printed
        let mut report = DsReport { reference: groups[0].0.clone(), other: groups[1].0.clone(), alpha, rows: Vec::new(), top, skipped: 0, type_markers: n_state < m };
        for &(r, qv) in &table {
            let (c, j) = keys[r];
            let x = rows[r].as_ref().unwrap();
            let mean = |g: &str| {
                let v: Vec<f64> = (0..samples.len()).filter(|&i| labels[i] == g && y[r][i].is_finite()).map(|i| y[r][i]).collect();
                if v.is_empty() { f64::NAN } else { v.iter().sum::<f64>() / v.len() as f64 }
            };
            report.rows.push(DsRow { cluster: name(c), marker: mname(j), mean_ref: mean(&groups[0].0), mean_other: mean(&groups[1].0), estimate: x.estimate, t: x.t, p: x.p, q: qv });
        }
        for x in report.rows.iter().take(top) {
            out.push_str(&format!(
                "  {:<18} {:<22} {:>9.3} {:>9.3} {:>+9.3} {:>8.2} {:>10} {:>9}{}\n",
                x.cluster.chars().take(18).collect::<String>(),
                x.marker.chars().take(22).collect::<String>(),
                x.mean_ref,
                x.mean_other,
                x.estimate,
                x.t,
                fmt_p(x.p),
                fmt_p(x.q),
                if x.q < alpha { " *" } else { "" }
            ));
        }
        let skipped: Vec<String> = rows.iter().enumerate().filter_map(|(r, x)| x.as_ref().err().map(|e| format!("{} / {}: {e}", name(keys[r].0), mname(keys[r].1)))).collect();
        if !skipped.is_empty() {
            out.push_str(&format!("{} row(s) not tested (a sample needs at least {min_events} events in a cluster to count): {}{}\n", skipped.len(), skipped.iter().take(5).cloned().collect::<Vec<_>>().join("; "), if skipped.len() > 5 { "; ..." } else { "" }));
        }
        report.skipped = skipped.len();
        self.cmp.diff.ds = Some(report);
        out.push_str("Group means are of the per-sample medians; the estimate is the adjusted difference on the same scale. Each sample is one unit of analysis.");
        if n_state < m {
            out.push_str(" A marker that was used to make the clusters partly defines them, so a difference in it can reflect where the cluster borders fall: test 'state' markers left out of the clustering by naming them in 'markers' (diffcyt's type/state split).");
        }
        Ok(out)
    }
}
