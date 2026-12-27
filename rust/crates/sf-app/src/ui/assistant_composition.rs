//! `compare_composition` for AI agents: the populations under one parent are a composition (their shares add up to
//! the parent), so a rise in one population pushes the others' percentages down. This tool tests them as one:
//! per population with log-ratios (CLR) and with a count model that takes covariates (age, sex, batch), and the
//! composition as a whole (PERMANOVA on Aitchison distances, its dispersion check, the CODAK kernel test and a
//! Dirichlet-multinomial likelihood-ratio test).

use super::diff_view::{CompositionReport, CompositionRow};
use super::App;
use crate::assist::ToolOutput;
use sf_core::compositional::{clr_tests, dm_lrt, kernel_test, permanova_aitchison, permdisp_aitchison, replace_zeros, CompositionKernel, ZeroHandling};
use sf_core::glm::{abundance_test, AbundanceMethod, Design};
use sf_core::json::Json;
use sf_core::ptest::{p_adjust, Adjust};
use sf_gating::GateTree;
use std::collections::BTreeMap;

type R<T> = Result<T, String>;

fn text<'a>(input: &'a Json, key: &str) -> Option<&'a str> {
    input.get(key).and_then(Json::as_str).map(str::trim).filter(|s| !s.is_empty())
}

fn path_of(v: &Json) -> Vec<String> {
    v.as_arr().map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).filter(|s| s != "All Events").collect()).unwrap_or_default()
}

fn fmt_p(p: f64) -> String {
    if !p.is_finite() {
        "-".into()
    } else if p < 1e-4 {
        format!("{p:.1e}")
    } else {
        format!("{p:.4}")
    }
}

/// A covariate: numbers, or labels (a factor).
pub(super) enum Covariate {
    Numeric(Vec<f64>),
    Factor(Vec<String>),
}

/// covariates: {"age": {"0": 34, "1": 51, ...}, "sex": {"0": "F", ...}}, a value for every sample in `samples`, all
/// numbers or all labels.
pub(super) fn parse_covariates(input: &Json, samples: &[usize]) -> R<BTreeMap<String, Covariate>> {
    let mut covs: BTreeMap<String, Covariate> = BTreeMap::new();
    if let Some(Json::Obj(m)) = input.get("covariates") {
        for (cname, vals) in m {
            let Json::Obj(by) = vals else { return Err(format!("covariate {cname}: {{\"sample number\": value, ...}} for every sample")) };
            let mut nums = Vec::new();
            let mut labels = Vec::new();
            for &s in samples {
                let v = by.get(&s.to_string()).ok_or(format!("covariate {cname} has no value for sample {s}"))?;
                match v {
                    Json::Num(x) => nums.push(*x),
                    Json::Str(t) => labels.push(t.clone()),
                    _ => return Err(format!("covariate {cname}, sample {s}: a number or a label")),
                }
            }
            let c = match (nums.len(), labels.len()) {
                (n, 0) if n == samples.len() => Covariate::Numeric(nums),
                (0, n) if n == samples.len() => Covariate::Factor(labels),
                _ => return Err(format!("covariate {cname}: all numbers or all labels")),
            };
            covs.insert(cname.clone(), c);
        }
    }
    Ok(covs)
}

impl App {
    pub(super) fn run_composition_tool(&mut self, name: &str, input: &Json) -> Option<ToolOutput> {
        let r = match name {
            "compare_composition" => self.k_compare(input),
            _ => return None,
        };
        Some(r.map(ToolOutput::ok).unwrap_or_else(ToolOutput::err))
    }

    fn k_compare(&mut self, input: &Json) -> R<String> {
        if self.session.samples().is_empty() {
            return Err("No samples are loaded.".into());
        }
        let groups = self.parse_groups(input, 2)?;
        let parent = path_of(input.get("parent").unwrap_or(&Json::Null));
        let first = groups[0].1[0];
        // the parts: the populations given, else the parent's children in the first sample
        let parts: Vec<Vec<String>> = match input.get("populations").and_then(Json::as_arr) {
            Some(list) => list.iter().map(path_of).filter(|p| !p.is_empty()).collect(),
            None => {
                let tree = self.session.tree(first);
                let refs: Vec<&str> = parent.iter().map(String::as_str).collect();
                let node = if parent.is_empty() { GateTree::ROOT } else { tree.find(&refs).ok_or(format!("sample {first} has no population {}", parent.join(" > ")))? };
                tree.children(node).map_err(|e| e.to_string())?.iter().filter_map(|&c| tree.path(c).ok()).collect()
            }
        };
        if parts.len() < 2 {
            let parent_name = if parent.is_empty() { "All Events".to_string() } else { parent.join(" > ") };
            let what = match (parts.first(), input.get("populations").is_some()) {
                (None, true) => "no populations were listed".to_string(),
                (None, false) => format!("{parent_name} has no child populations in sample {first}"),
                (Some(p), true) => format!("only {} was listed", p.join(" > ")),
                (Some(p), false) => format!("{parent_name} has one child population in sample {first} ({})", p.last().cloned().unwrap_or_default()),
            };
            return Err(format!(
                "a composition needs at least two populations, and {what}. One population against the rest of its parent is a single proportion: compare it with compare_groups (statistic \"% of parent\"). For a composition, give a parent with two or more child populations, or list two or more in 'populations'"
            ));
        }
        // samples in group order, their group index, and the counts
        let mut samples: Vec<usize> = Vec::new();
        let mut group: Vec<usize> = Vec::new();
        for (gi, (_, m)) in groups.iter().enumerate() {
            for &s in m {
                if samples.contains(&s) {
                    return Err(format!("sample {s} is in two groups"));
                }
                samples.push(s);
                group.push(gi);
            }
        }
        let mut counts: Vec<Vec<f64>> = Vec::new(); // per sample, per part (plus the rest of the parent)
        let mut totals: Vec<f64> = Vec::new();
        for &s in &samples {
            let mut row = Vec::new();
            for p in &parts {
                let refs: Vec<&str> = p.iter().map(String::as_str).collect();
                let node = self.session.tree(s).find(&refs).ok_or(format!("sample {s} ({}) has no population {}", self.session.sample(s).name, p.join(" > ")))?;
                row.push(self.session.count(s, node) as f64);
            }
            let pref: Vec<&str> = parent.iter().map(String::as_str).collect();
            let pnode = if parent.is_empty() { GateTree::ROOT } else { self.session.tree(s).find(&pref).ok_or(format!("sample {s} has no population {}", parent.join(" > ")))? };
            let total = self.session.count(s, pnode) as f64;
            let sum: f64 = row.iter().sum();
            if total < sum {
                return Err(format!("sample {s}: the populations hold more events ({sum}) than the parent ({total}); they must be disjoint parts of it"));
            }
            row.push(total - sum);
            counts.push(row);
            totals.push(total);
        }
        let mut names: Vec<String> = parts.iter().map(|p| p.last().cloned().unwrap_or_default()).collect();
        // the rest of the parent is a part of its own when the populations do not cover it
        let rest_used = counts.iter().any(|r| *r.last().unwrap() > 0.0);
        if rest_used {
            names.push("(rest of parent)".into());
        } else {
            counts.iter_mut().for_each(|r| {
                r.pop();
            });
        }
        if totals.iter().any(|&t| t <= 0.0) {
            return Err("a sample has no events in the parent population".into());
        }
        let k = names.len();
        let parent_name = if parent.is_empty() { "All Events".to_string() } else { parent.join(" > ") };
        let mut out = format!("Composition of {parent_name}: {k} parts, {} samples in {} groups ({}).\n", samples.len(), groups.len(), groups.iter().map(|(g, m)| format!("{g} n={}", m.len())).collect::<Vec<_>>().join(", "));

        // zeros: log-ratios need them replaced; the counts models use the counts as they are
        let rep = replace_zeros(&counts, &ZeroHandling::default())?;
        if rep.zeros_replaced > 0 {
            let worst: Vec<String> = rep.zeros_per_part.iter().enumerate().filter(|&(_, &z)| z > 0).map(|(i, z)| format!("{} ({z})", names[i])).collect();
            out.push_str(&format!("{} zero count(s) replaced for the log-ratio tests ({}): {}.\n", rep.zeros_replaced, rep.method, worst.join(", ")));
        }

        // per population: CLR (Welch / ANOVA) and the count model with covariates
        let level = 0.95;
        let clr = clr_tests(&rep.data, &group, level)?;
        let clr_q = p_adjust(&clr.iter().map(|t| t.p).collect::<Vec<_>>(), Adjust::BH);

        let method = match text(input, "model").unwrap_or("quasibinomial") {
            "quasibinomial" | "quasi" => AbundanceMethod::QuasiBinomial,
            "negbin" | "negative_binomial" => AbundanceMethod::NegBin,
            "logit" | "moderated" => AbundanceMethod::LogitLinear,
            "binomial" => AbundanceMethod::Binomial,
            m => return Err(format!("model must be quasibinomial, negbin, logit or binomial, not '{m}'")),
        };
        let covs = parse_covariates(input, &samples)?;
        let glm_rows = if groups.len() == 2 {
            let glabels: Vec<String> = group.iter().map(|&g| groups[g].0.clone()).collect();
            let mut b = Design::builder(samples.len()).factor_with_reference("group", &glabels, &groups[0].0);
            for (cname, c) in &covs {
                b = match c {
                    Covariate::Numeric(v) => b.numeric(cname, v),
                    Covariate::Factor(v) => b.factor(cname, v),
                };
            }
            let design = b.build()?;
            let col = format!("group[T.{}]", groups[1].0);
            let contrast = design.contrast(&[(col.as_str(), 1.0)])?;
            let per_part: Vec<Vec<f64>> = (0..k).map(|j| counts.iter().map(|r| r[j]).collect()).collect();
            let res = abundance_test(&per_part, &totals, &design, &contrast, method, level)?;
            let ps: Vec<f64> = res.rows.iter().map(|r| r.as_ref().map_or(f64::NAN, |r| r.p)).collect();
            let tested: Vec<f64> = ps.iter().copied().filter(|p| p.is_finite()).collect();
            let qt = p_adjust(&tested, Adjust::BH);
            let mut qi = qt.into_iter();
            let qs: Vec<f64> = ps.iter().map(|p| if p.is_finite() { qi.next().unwrap_or(f64::NAN) } else { f64::NAN }).collect();
            Some((res, qs, design.names().to_vec()))
        } else {
            None
        };

        // the table
        let share = |si: usize, j: usize| 100.0 * counts[si][j] / totals[si];
        out.push_str(&format!("\nPer population (mean % of {parent_name} per group; CLR = log-ratio to the geometric mean of all parts, Welch/ANOVA; q = Benjamini-Hochberg):\n"));
        out.push_str(&format!("  {:<22}", "population"));
        for (g, _) in &groups {
            out.push_str(&format!(" {:>9}", g.chars().take(9).collect::<String>()));
        }
        out.push_str(&format!(" {:>9} {:>9}", "CLR p", "CLR q"));
        if glm_rows.is_some() {
            out.push_str(&format!(" {:>10} {:>9} {:>9}", "model est", "model p", "model q"));
        }
        out.push('\n');
        // the rows as the Stats Comparison panel shows them, printed from the same report
        let mut report = CompositionReport { parent: parent_name.clone(), groups: groups.iter().map(|g| g.0.clone()).collect(), rows: Vec::new(), permanova: (f64::NAN, f64::NAN, f64::NAN), dispersion_p: None, kernel_p: None, dm_p: None };
        for j in 0..k {
            let means = (0..groups.len()).map(|gi| { let v: Vec<f64> = (0..samples.len()).filter(|&i| group[i] == gi).map(|i| share(i, j)).collect(); v.iter().sum::<f64>() / v.len() as f64 }).collect();
            let model = glm_rows.as_ref().map(|(res, qs, _)| res.rows[j].as_ref().map(|r| (r.estimate, r.p, qs[j])).map_err(|e| e.to_string()));
            report.rows.push(CompositionRow { name: names[j].clone(), means, clr_p: clr[j].p, clr_q: clr_q[j], model });
        }
        for x in &report.rows {
            out.push_str(&format!("  {:<22}", x.name.chars().take(22).collect::<String>()));
            for m in &x.means {
                out.push_str(&format!(" {:>9.2}", m));
            }
            out.push_str(&format!(" {:>9} {:>9}", fmt_p(x.clr_p), fmt_p(x.clr_q)));
            match &x.model {
                Some(Ok((est, p, q))) => out.push_str(&format!(" {:>10.3} {:>9} {:>9}", est, fmt_p(*p), fmt_p(*q))),
                Some(Err(e)) => out.push_str(&format!("  not tested: {e}")),
                None => {}
            }
            out.push('\n');
        }
        if let Some((res, _, cols)) = &glm_rows {
            let what = match method {
                AbundanceMethod::QuasiBinomial => "quasi-binomial GLM of each count out of the parent (estimate = log odds ratio)",
                AbundanceMethod::NegBin => "negative binomial GLM with the parent count as exposure (estimate = log fold change of the share)",
                AbundanceMethod::LogitLinear => "linear model of the empirical logit with moderated t (estimate = log odds ratio)",
                AbundanceMethod::Binomial => "binomial GLM (ignores sample-to-sample variation: p-values are too small for biological replicates)",
            };
            out.push_str(&format!("Model: {what}, {} vs {}, adjusted for {}.\n", groups[1].0, groups[0].0, if covs.is_empty() { "nothing (no covariates given)".to_string() } else { cols.iter().filter(|c| *c != "Intercept" && !c.starts_with("group[")).cloned().collect::<Vec<_>>().join(", ") }));
            if let Some((d0, s0)) = res.prior {
                out.push_str(&format!("Moderation prior: d0 {d0:.2}, s0² {s0:.4}.\n"));
            }
        } else {
            out.push_str("The count model with covariates compares two groups; with more groups only the CLR ANOVA is given per population.\n");
        }

        // the composition as a whole
        let perms = input.get("permutations").and_then(Json::as_f64).map(|v| v as usize).filter(|&v| (99..=99_999).contains(&v)).unwrap_or(999);
        let seed = input.get("seed").and_then(Json::as_f64).map(|v| v as u64).unwrap_or(1);
        let strata: Option<Vec<usize>> = match text(input, "strata") {
            Some(cname) => match covs.get(cname) {
                Some(Covariate::Factor(v)) => {
                    let levels: Vec<&String> = {
                        let mut l: Vec<&String> = v.iter().collect();
                        l.sort();
                        l.dedup();
                        l
                    };
                    Some(v.iter().map(|x| levels.iter().position(|l| *l == x).unwrap()).collect())
                }
                _ => return Err(format!("strata names a label covariate (e.g. donor), and '{cname}' is not one")),
            },
            None => None,
        };
        let st = strata.as_deref();
        out.push_str(&format!("\nThe composition as a whole ({perms} permutations{}, seed {seed}):\n", if st.is_some() { " within strata" } else { "" }));
        let pm = permanova_aitchison(&rep.data, &group, st, perms, seed)?;
        report.permanova = (pm.pseudo_f, pm.r2, pm.p);
        out.push_str(&format!("  PERMANOVA (Aitchison distance): pseudo-F {:.3}, R² {:.3}, p {}\n", pm.pseudo_f, pm.r2, fmt_p(pm.p)));
        match permdisp_aitchison(&rep.data, &group, st, perms, seed) {
            Ok(pd) => {
                report.dispersion_p = Some(pd.p_permutation);
                out.push_str(&format!(
                    "  Dispersion (PERMDISP): mean distance to the group centre {}; F {:.3}, p {}\n",
                    groups.iter().zip(&pd.group_mean_distance).map(|((g, _), d)| format!("{g} {d:.3}")).collect::<Vec<_>>().join(", "),
                    pd.f,
                    fmt_p(pd.p_permutation)
                ));
                if pd.p_permutation < 0.05 && pm.p < 0.05 {
                    out.push_str("  Caution: the groups differ in spread, so part of the PERMANOVA difference may be spread rather than a shift in composition.\n");
                }
            }
            Err(e) => out.push_str(&format!("  Dispersion check not possible: {e}\n")),
        }
        match kernel_test(&rep.data, &group, CompositionKernel::Aitchison, st, perms, seed) {
            Ok(kt) => {
                report.kernel_p = Some(kt.p);
                out.push_str(&format!("  Kernel test (CODAK, Aitchison kernel): statistic {:.4}, p {}\n", kt.statistic, fmt_p(kt.p)));
            }
            Err(e) => out.push_str(&format!("  Kernel test not possible: {e}\n")),
        }
        let int_counts: Vec<Vec<u64>> = counts.iter().map(|r| r.iter().map(|&v| v as u64).collect()).collect();
        match dm_lrt(&int_counts, &group) {
            Ok(dm) => {
                report.dm_p = Some(dm.p);
                out.push_str(&format!("  Dirichlet-multinomial likelihood ratio: statistic {:.2} on {:.0} df, p {} (chi-square approximation)\n", dm.statistic, dm.df, fmt_p(dm.p)));
                for n in &dm.notes {
                    out.push_str(&format!("    note: {n}\n"));
                }
            }
            Err(e) => out.push_str(&format!("  Dirichlet-multinomial test not possible: {e}\n")),
        }
        self.cmp.diff.composition = Some(report);
        out.push_str("Read the per-population q values for which populations changed and the whole-composition tests for whether the mix changed at all; a percentage change in one population alone can come from another population growing.");
        Ok(out)
    }
}
