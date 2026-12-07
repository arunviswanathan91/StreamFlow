//! `compare_clusters_mixed` for AI agents: the MASC test (Fonseka et al. 2018, written from the paper) for each
//! current cluster: a logistic mixed model of cluster membership on the condition (and covariates) with a random
//! intercept per subject, so samples from one donor are not independent evidence; likelihood-ratio test of the
//! condition, odds ratio with a Wald interval, Benjamini-Hochberg q (`sf_core::glmm`).

use super::assistant_composition::{parse_covariates, Covariate};
use super::diff_view::{MascReport, MascRow};
use super::App;
use crate::assist::ToolOutput;
use sf_core::glm::Design;
use sf_core::glmm::glmm_lrt;
use sf_core::json::Json;
use sf_core::ptest::{p_adjust, Adjust};
use std::collections::BTreeMap;

type R<T> = Result<T, String>;

fn fmt_p(p: f64) -> String {
    if !p.is_finite() { "-".into() } else if p < 1e-4 { format!("{p:.1e}") } else { format!("{p:.4}") }
}

impl App {
    pub(super) fn run_masc_tool(&mut self, name: &str, input: &Json) -> Option<ToolOutput> {
        let r = match name {
            "compare_clusters_mixed" => self.masc_run(input),
            _ => return None,
        };
        Some(r.map(ToolOutput::ok).unwrap_or_else(ToolOutput::err))
    }

    fn masc_run(&mut self, input: &Json) -> R<String> {
        self.d_status();
        let (Some(inp), Some(res)) = (self.disc.input.as_ref(), self.disc.clus.as_ref()) else {
            return Err("there are no clusters yet: run_clustering (after run_dim_reduction, or on its own), then wait_for_job".into());
        };
        let groups = self.parse_groups(input, 2)?;
        if groups.len() != 2 {
            return Err("give exactly two groups; the first is the reference (odds ratio = second vs first)".into());
        }
        let pooled: std::collections::BTreeSet<usize> = inp.rows.iter().map(|r| r.0).collect();
        let (mut samples, mut labels) = (Vec::new(), Vec::new());
        for (g, members) in &groups {
            for &s in members {
                if samples.contains(&s) {
                    return Err(format!("sample {s} is in both groups"));
                }
                if !pooled.contains(&s) {
                    return Err(format!("sample {s} ({}) was not pooled for the clustering", self.session.sample(s).name));
                }
                samples.push(s);
                labels.push(g.clone());
            }
        }
        // the random-effect unit: the subject of each sample, or the sample itself
        let subj: Vec<String> = match input.get("subjects") {
            Some(Json::Obj(m)) => samples.iter().map(|s| m.get(&s.to_string()).and_then(|v| v.as_str().map(str::to_string).or_else(|| v.as_f64().map(|x| x.to_string()))).ok_or(format!("subjects: no subject for sample {s}"))).collect::<R<Vec<_>>>()?,
            None => samples.iter().map(|s| s.to_string()).collect(),
            _ => return Err("subjects: {\"sample number\": \"subject\", ...}".into()),
        };
        let by_subject = input.get("subjects").is_some();
        let mut ids: Vec<String> = subj.clone();
        ids.sort();
        ids.dedup();
        let group_of: Vec<usize> = subj.iter().map(|s| ids.iter().position(|x| x == s).unwrap()).collect();
        let covs = parse_covariates(input, &samples)?;
        let mut b = Design::builder(samples.len()).factor_with_reference("group", &labels, &groups[0].0);
        for (cname, c) in &covs {
            b = match c {
                Covariate::Numeric(v) => b.numeric(cname, v),
                Covariate::Factor(v) => b.factor(cname, v),
            };
        }
        let design = b.build()?;
        let gcol = design.index_of(&format!("group[T.{}]", groups[1].0)).ok_or("the group column is missing from the design")?;
        let p = design.p();
        let x = design.matrix().to_vec();
        // counts per sample and cluster
        let slot: BTreeMap<usize, usize> = samples.iter().enumerate().map(|(i, &s)| (s, i)).collect();
        let k = res.n_clusters;
        let mut cnt = vec![vec![0.0; samples.len()]; k];
        let mut tot = vec![0.0; samples.len()];
        for (i, &(s, _)) in inp.rows.iter().enumerate() {
            let Some(&si) = slot.get(&s) else { continue };
            tot[si] += 1.0;
            if let Some(c) = res.labels[i] {
                cnt[c][si] += 1.0;
            }
        }
        let mut rows: Vec<(usize, R<(f64, f64, sf_core::glmm::GlmmFit)>)> = Vec::new();
        for c in 0..k {
            rows.push((c, glmm_lrt(&cnt[c], &tot, &x, p, &group_of, gcol)));
        }
        let ps: Vec<f64> = rows.iter().map(|r| r.1.as_ref().map_or(f64::NAN, |v| v.1)).collect();
        let tested: Vec<f64> = ps.iter().copied().filter(|v| v.is_finite()).collect();
        let mut qi = p_adjust(&tested, Adjust::BH).into_iter();
        let qs: Vec<f64> = ps.iter().map(|v| if v.is_finite() { qi.next().unwrap_or(f64::NAN) } else { f64::NAN }).collect();
        let name = |c: usize| self.disc.names.get(c).cloned().filter(|s| !s.is_empty()).unwrap_or_else(|| format!("Cluster {}", c + 1));
        let mut out = format!(
            "MASC (Fonseka et al. 2018): per cluster, a logistic mixed model of cluster membership ~ group{} + (1 | {}), {} samples ({} vs {}), {} random-effect unit(s); likelihood-ratio test of the group (1 df), odds ratio {} vs {} with a 95% Wald interval, Benjamini-Hochberg q. Fitted on each sample's pooled events (adaptive Gauss-Hermite quadrature).\n",
            if covs.is_empty() { String::new() } else { format!(" + {}", covs.keys().cloned().collect::<Vec<_>>().join(" + ")) },
            if by_subject { "subject" } else { "sample" },
            samples.len(),
            groups[1].0,
            groups[0].0,
            ids.len(),
            groups[1].0,
            groups[0].0
        );
        out.push_str(&format!("  {:<20} {:>8} {:>8} {:>9} {:>19} {:>8} {:>10} {:>9}\n", "cluster", groups[0].0.chars().take(8).collect::<String>(), groups[1].0.chars().take(8).collect::<String>(), "OR", "95% CI", "sigma", "p", "q"));
        let mut order: Vec<usize> = (0..k).collect();
        order.sort_by(|&a, &b| ps[a].total_cmp(&ps[b]));
        let pct = |c: usize, g: &str| {
            let v: Vec<f64> = (0..samples.len()).filter(|&i| labels[i] == g).map(|i| 100.0 * cnt[c][i] / tot[i].max(1.0)).collect();
            v.iter().sum::<f64>() / v.len().max(1) as f64
        };
        // the rows as the Stats Comparison panel shows them, printed from the same report
        let mut report = MascReport { reference: groups[0].0.clone(), other: groups[1].0.clone(), by_subject, units: ids.len(), samples: samples.len(), rows: Vec::new(), failed: Vec::new() };
        for c in order {
            match &rows[c].1 {
                Ok((_, pv, fit)) => {
                    let (est, se) = (fit.beta[gcol], fit.se[gcol]);
                    report.rows.push(MascRow { cluster: name(c), pct_ref: pct(c, &groups[0].0), pct_other: pct(c, &groups[1].0), or: est.exp(), lo: (est - 1.959964 * se).exp(), hi: (est + 1.959964 * se).exp(), sigma: fit.sigma, p: *pv, q: qs[c], converged: fit.converged });
                }
                Err(e) => report.failed.push(format!("{}: {e}", name(c))),
            }
        }
        let mut hits = 0;
        for r in &report.rows {
            let sig = r.q < 0.05;
            hits += sig as usize;
            out.push_str(&format!(
                "  {:<20} {:>7.2}% {:>7.2}% {:>9.3} {:>8.3} to {:<8.3} {:>8.3} {:>10} {:>9}{}{}\n",
                r.cluster.chars().take(20).collect::<String>(),
                r.pct_ref,
                r.pct_other,
                r.or,
                r.lo,
                r.hi,
                r.sigma,
                fmt_p(r.p),
                fmt_p(r.q),
                if sig { " *" } else { "" },
                if r.converged { "" } else { " (not converged)" }
            ));
        }
        let failed = report.failed.clone();
        self.cmp.diff.masc = Some(report);
        out.push_str(&format!("{hits} cluster(s) with q < 0.05."));
        if !failed.is_empty() {
            out.push_str(&format!(" Not fitted: {}.", failed.join("; ")));
        }
        out.push_str(if by_subject { " Samples of one subject share its random effect, so a donor's own level is not mistaken for the condition." } else { " Each sample is its own random-effect unit (sample-to-sample variation beyond binomial counting); give 'subjects' when several samples come from one donor." });
        Ok(out)
    }
}
