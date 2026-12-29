//! Analysis commands for AI agents: cell cycle, proliferation, apoptosis, a statistical comparison between groups,
//! sample groups, and switching the screen. Each runs the module's own code with the module's own settings (so the
//! module screen shows the same result when the user opens it) and returns its numbers.

use super::{App, Module};
use crate::assist::ToolOutput;
use crate::stats_table::node_stat;
use sf_core::json::Json;
use sf_gating::GateTree;

type R<T> = Result<T, String>;

fn path_of(input: &Json, key: &str) -> Vec<String> {
    input.get(key).and_then(Json::as_arr).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).filter(|s| s != "All Events").collect()).unwrap_or_default()
}

fn text<'a>(input: &'a Json, key: &str) -> Option<&'a str> {
    input.get(key).and_then(Json::as_str).map(str::trim).filter(|s| !s.is_empty())
}

impl App {
    pub(super) fn run_analysis_tool(&mut self, name: &str, input: &Json) -> Option<ToolOutput> {
        let r = match name {
            "run_cell_cycle" => self.a_cycle(input),
            "run_proliferation" => self.a_prolif(input),
            "run_apoptosis" => self.a_apop(input),
            "compare_groups" => self.a_compare(input).map(|mut o| {
                let used: Vec<usize> = self.parse_groups(input, 1).unwrap_or_default().into_iter().flat_map(|g| g.1).collect();
                if let Some(w) = self.qc_mixed(&used) {
                    o.push_str(&format!("\nWarning: these files were not cleaned alike: {w}"));
                }
                o
            }),
            "screen_populations" => self.a_screen(input),
            "summary_plot" => return Some(self.a_summary(input).unwrap_or_else(ToolOutput::err)),
            "create_sample_group" => self.a_group(input),
            "edit_sample_group" => self.a_edit_group(input),
            "show_module" => self.a_show(input),
            _ => return None,
        };
        Some(r.map(ToolOutput::ok).unwrap_or_else(ToolOutput::err))
    }

    /// Point the analysis settings at a sample, population and (by name or marker) channels; checks they exist.
    fn ana_target(&mut self, input: &Json, channels: &[&str]) -> R<Vec<String>> {
        if self.session.samples().is_empty() {
            return Err("No samples are loaded.".into());
        }
        let n = self.session.samples().len();
        let si = match input.get("sample").and_then(Json::as_f64) {
            Some(v) if v >= 0.0 && (v as usize) < n => v as usize,
            Some(v) => return Err(format!("sample {v} does not exist; samples are numbered 0 to {}", n - 1)),
            None => self.ws.tree_sample.min(n - 1),
        };
        let path = path_of(input, "population");
        if !path.is_empty() {
            let r: Vec<&str> = path.iter().map(String::as_str).collect();
            if self.session.tree(si).find(&r).is_none() {
                return Err(format!("sample {si} has no population {}", path.join(" > ")));
            }
        }
        let mut out = Vec::new();
        for key in channels {
            let given = text(input, key).ok_or_else(|| format!("'{key}' is required"))?;
            out.push(self.find_channel(si, given)?);
        }
        self.ana.sample = si;
        self.ana.restrict = path;
        Ok(out)
    }

    /// A channel by name or marker. One resolver for every tool: after compensation a marker names both the raw and
    /// the Comp- detector, and `channel_arg` takes the processed one (a second copy here refused the marker).
    pub(super) fn find_channel(&self, si: usize, name: &str) -> R<String> {
        self.channel_arg(si, name)
    }

    fn where_label(&self) -> String {
        format!("sample {} ({}), {}", self.ana.sample, self.session.sample(self.ana.sample).name, if self.ana.restrict.is_empty() { "All Events".to_string() } else { self.ana.restrict.join(" > ") })
    }

    fn a_cycle(&mut self, input: &Json) -> R<String> {
        let ch = self.ana_target(input, &["channel"])?;
        self.ana.cycle_channel = ch[0].clone();
        self.ana.dj_fox = !matches!(text(input, "model"), Some("watson"));
        let flag = |k: &str| input.get(k).and_then(Json::as_bool).unwrap_or(false);
        self.ana.cycle_model = sf_core::analysis::CycleOptions {
            free_ratio: flag("free_ratio"),
            poisson_weights: flag("poisson_weights"),
            s_shape: if matches!(text(input, "s_phase"), Some("quadratic")) { sf_core::analysis::SShape::Quadratic } else { sf_core::analysis::SShape::Flat },
            debris: flag("debris"),
            ..Default::default()
        };
        self.set_module(Module::CellCycle);
        self.run_cell_cycle();
        let (_, r) = self.ana.cycle.as_ref().ok_or_else(|| self.status.clone())?;
        Ok(format!(
            "Cell cycle of {} on {} ({} model{}, {} events): G0/G1 {:.1} %, S {:.1} %, G2/M {:.1} %{}. G1 peak at {:.0} (CV {:.1} %), G2 at {:.0} (CV {:.1} %, ratio {:.2}). Fit R² {:.3}. The Cell Cycle screen shows the fit; a screenshot shows it to you.{}",
            self.where_label(),
            ch[0],
            if self.ana.dj_fox { "Dean-Jett-Fox" } else { "Watson" },
            {
                let m = &self.ana.cycle_model;
                let parts: Vec<&str> = [(m.free_ratio, "free G2/G1 ratio"), (m.poisson_weights, "Poisson weights"), (m.s_shape == sf_core::analysis::SShape::Quadratic, "quadratic S"), (m.debris, "debris")].iter().filter(|p| p.0).map(|p| p.1).collect();
                if parts.is_empty() { String::new() } else { format!(" with {}", parts.join(", ")) }
            },
            r.n,
            r.g1_pct,
            r.s_pct,
            r.g2_pct,
            r.debris_pct.map(|d| format!(" of the cells; debris {d:.1} % of all events, left out")).unwrap_or_default(),
            r.mu_g1,
            r.cv_g1,
            r.mu_g2,
            r.cv_g2,
            r.mu_g2 / r.mu_g1.max(1e-9),
            r.r2,
            if r.r2 < 0.9 { " The fit is poor (R² < 0.9): check the gating (single cells, no debris) and the channel (linear DNA dye)." } else { "" }
        ))
    }

    fn a_prolif(&mut self, input: &Json) -> R<String> {
        let ch = self.ana_target(input, &["channel"])?;
        self.ana.prolif_channel = ch[0].clone();
        if let Some(g) = input.get("generations").and_then(Json::as_f64).filter(|g| (1.0..=15.0).contains(g)) {
            self.ana.generations = g as usize;
        }
        self.set_module(Module::Proliferation);
        self.run_proliferation();
        let (_, r) = self.ana.prolif.as_ref().ok_or_else(|| self.status.clone())?;
        let gens: Vec<String> = r.generations.iter().map(|g| format!("gen {}: {:.1} %", g.number, g.pct)).collect();
        Ok(format!("Proliferation of {} on {} ({} events): proliferation index {:.2}, division index {:.2}, {:.1} % of the starting cells divided, expansion index {:.2} (cells now per starting cell), replication index {:.2} (per starting cell that divided). {}.", self.where_label(), ch[0], r.n, r.pi, r.di, r.pct_divided, r.ei, r.ri, gens.join(", ")))
    }

    fn a_apop(&mut self, input: &Json) -> R<String> {
        let ch = self.ana_target(input, &["annexin_channel", "viability_channel"])?;
        self.ana.annexin_channel = ch[0].clone();
        self.ana.pi_channel = ch[1].clone();
        self.ana.control = match input.get("control_sample").and_then(Json::as_f64) {
            Some(c) if c >= 0.0 && (c as usize) < self.session.samples().len() => Some(self.session.sample(c as usize).name.clone()),
            Some(c) => return Err(format!("control sample {c} does not exist")),
            None => None,
        };
        self.set_module(Module::Apoptosis);
        self.run_apoptosis();
        let (_, r, _) = self.ana.apop.as_ref().ok_or_else(|| self.status.clone())?;
        let q = r.quadrants;
        // an UNSTAINED control sets the cut at the edge of unstained cells, but Annexin-stained live cells sit a little
        // brighter: on real eosinophil data that called 9 % "early apoptotic" where the stained tubes' gap gave 2 %
        let unstained_control = self.ana.control.as_deref().is_some_and(|c| {
            let l = c.to_ascii_lowercase();
            l.contains("unstain") || l.contains("blank") || l.contains("unlabel")
        });
        let caution = if unstained_control {
            " Caution: the thresholds come from an UNSTAINED tube. Annexin-stained live cells sit a little brighter than unstained ones, so a cut at the unstained edge can fall inside the stained negative population and overcall early apoptosis. Look at the stained tube (view_plot on the two channels): if the negative cloud reaches past the cut, set the cross in the gap of the stained tube instead (a quadrant gate, or an FMO / untreated stained tube as control_sample)."
        } else {
            ""
        };
        Ok(format!(
            "Apoptosis of {} ({} events): live {:.1} %, early apoptotic {:.1} %, late apoptotic {:.1} %, necrotic {:.1} %. Thresholds: {} at {:.0} ({:?}), {} at {:.0} ({:?}).{}{caution}",
            self.where_label(),
            r.n,
            q.live,
            q.early,
            q.late,
            q.necrotic,
            ch[0],
            r.annexin_threshold,
            r.annexin_basis,
            ch[1],
            r.pi_threshold,
            r.pi_basis,
            if r.annexin_basis.is_doubtful() || r.pi_basis.is_doubtful() { " Warning: a threshold is an automatic guess with weak support; give an unstained or untreated tube as control_sample." } else { "" }
        ))
    }

    fn a_compare(&mut self, input: &Json) -> R<String> {
        let n = self.session.samples().len();
        if n == 0 {
            return Err("No samples are loaded.".into());
        }
        let groups = self.parse_groups(input, 2)?;
        let metric = super::assistant_tools::parse_metric(text(input, "metric").unwrap_or("pct_parent"))?;
        let chan = match text(input, "channel") {
            Some(c) => self.find_channel(groups[0].1[0], c)?,
            None if metric.needs_channel() => return Err("this metric needs a 'channel'".into()),
            None => String::new(),
        };
        let path = path_of(input, "population");
        let refs: Vec<&str> = path.iter().map(String::as_str).collect();
        let mut raw = Vec::new();
        let mut table = String::new();
        for (g, members) in &groups {
            let mut vals = Vec::new();
            for &si in members {
                let node = if path.is_empty() { Some(GateTree::ROOT) } else { self.session.tree(si).find(&refs) };
                let v = node.and_then(|nd| node_stat(&mut self.session, si, nd, metric, &chan)).unwrap_or(f64::NAN);
                table.push_str(&format!("  {g}: sample {si} {} = {}\n", self.session.sample(si).name, if v.is_finite() { format!("{v:.4}") } else { "missing".into() }));
                vals.push(v);
            }
            raw.push((g.clone(), vals));
        }
        let paired = input.get("paired").and_then(Json::as_bool).unwrap_or(false);
        let family = match text(input, "test") {
            Some(t) => sf_core::htest::Family::parse(t).ok_or(format!("test '{t}': use 'rank' (Mann-Whitney / Wilcoxon / Kruskal-Wallis / Friedman) or 'parametric' (Welch t / paired t / Welch ANOVA / repeated-measures ANOVA)"))?,
            None => sf_core::htest::Family::Rank,
        };
        // pairing by subject (a sample -> subject map, or an FCS keyword), not by list order
        let subject_of: Option<Vec<Option<String>>> = match (input.get("subjects"), text(input, "subject_keyword")) {
            (Some(Json::Obj(m)), _) => {
                let mut v = vec![None; n];
                for (k, s) in m {
                    let si: usize = k.trim().parse().ok().filter(|&i: &usize| i < n).ok_or(format!("subjects: '{k}' is not a sample number 0 to {}", n - 1))?;
                    v[si] = Some(s.as_str().map(str::to_string).or_else(|| s.as_f64().map(|x| x.to_string())).ok_or(format!("subjects: sample {si} needs a subject name"))?);
                }
                Some(v)
            }
            (Some(_), _) => return Err("subjects is an object {\"sample number\": \"subject\"}".into()),
            (None, Some(kw)) => Some((0..n).map(|si| self.session.sample(si).keywords.iter().find(|(k, _)| k.eq_ignore_ascii_case(kw)).map(|(_, v)| v.trim().to_string()).filter(|v| !v.is_empty())).collect()),
            (None, None) => None,
        };
        let mut pairing_note = String::new();
        if let Some(subj) = &subject_of {
            if !paired {
                return Err("subjects pair the samples: give paired true as well".into());
            }
            // per group: subject -> values (duplicates are averaged)
            let mut per: Vec<std::collections::BTreeMap<String, Vec<f64>>> = Vec::new();
            let mut no_subject = Vec::new();
            for (gi, (_, members)) in groups.iter().enumerate() {
                let mut m: std::collections::BTreeMap<String, Vec<f64>> = Default::default();
                for (vi, &si) in members.iter().enumerate() {
                    match &subj[si] {
                        Some(s) => m.entry(s.clone()).or_default().push(raw[gi].1[vi]),
                        None => no_subject.push(si),
                    }
                }
                per.push(m);
            }
            let common: Vec<String> = per[0].keys().filter(|s| per.iter().all(|m| m.contains_key(*s))).cloned().collect();
            if common.len() < 2 {
                return Err(format!("fewer than two subjects have a sample in every group (subjects per group: {})", per.iter().zip(&groups).map(|(m, (g, _))| format!("{g}: {}", m.keys().cloned().collect::<Vec<_>>().join(", "))).collect::<Vec<_>>().join("; ")));
            }
            for (gi, (g, _)) in groups.iter().enumerate() {
                raw[gi] = (g.clone(), common.iter().map(|s| { let v = &per[gi][s]; v.iter().sum::<f64>() / v.len() as f64 }).collect());
            }
            pairing_note = format!("  Paired by subject ({} subjects): {}
", common.len(), common.join(", "));
            let unmatched: Vec<String> = per.iter().zip(&groups).flat_map(|(m, (g, _))| m.keys().filter(|s| !common.contains(s)).map(move |s| format!("{s} ({g})"))).collect();
            if !unmatched.is_empty() {
                pairing_note.push_str(&format!("  Left out, not in every group: {}
", unmatched.join(", ")));
            }
            let dup: Vec<String> = per.iter().zip(&groups).flat_map(|(m, (g, _))| m.iter().filter(|(s, v)| v.len() > 1 && common.contains(s)).map(move |(s, v)| format!("{s} in {g} ({} samples)", v.len()))).collect();
            if !dup.is_empty() {
                pairing_note.push_str(&format!("  Averaged, more than one sample per subject and group: {}
", dup.join(", ")));
            }
            if !no_subject.is_empty() {
                pairing_note.push_str(&format!("  Left out, no subject: sample(s) {}
", no_subject.iter().map(|s| s.to_string()).collect::<Vec<_>>().join(", ")));
            }
        }
        // stratified by batch (ALTRA-32): van Elteren's test, a Mann-Whitney within each stratum, combined
        if let Some(strata) = input.get("strata").and_then(Json::as_arr).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect::<Vec<String>>()) {
            return self.a_compare_stratified(&groups, &raw, &strata, paired, family, &table, &metric.label(), &path, &chan);
        }
        let c = match text(input, "posthoc").filter(|t| *t != "auto") {
            None => sf_core::htest::compare_groups_with(&raw, paired, family)?,
            Some(_) if paired => return Err("posthoc: Tukey, Dunnett and Holm-Sidak here compare separate samples, not the same subjects; leave out 'paired'".into()),
            Some(t) => {
                let planned = sf_core::htest::Planned::parse(t).ok_or(format!("posthoc '{t}': use auto, tukey, dunnett or holm_sidak"))?;
                // the first group is the control unless one is named
                let control = text(input, "control").or((planned == sf_core::htest::Planned::Dunnett).then_some(raw[0].0.as_str()));
                sf_core::htest::compare_planned(&raw, planned, control)?
            }
        };
        // -0.0 prints as "-0.0000"
        let stat = if c.statistic == 0.0 { 0.0 } else { c.statistic };
        let mut out = format!("{} of {}{}, per sample:\n{table}{}: statistic {:.4}, p {} {}.\n", metric.label(), if path.is_empty() { "All Events".to_string() } else { path.join(" > ") }, if chan.is_empty() { String::new() } else { format!(" ({chan})") }, c.test, stat, sf_core::htest::p_text(c.p), c.stars);
        if let Some(s) = &c.secondary {
            let agree = (s.p < 0.05) == (c.p < 0.05);
            out.push_str(&format!("  Also {}: statistic {:.4}, p {}{}.\n", s.test, if s.statistic == 0.0 { 0.0 } else { s.statistic }, sf_core::htest::p_text(s.p), if agree { "" } else { " (the two tests DISAGREE at 0.05: report both and look at the values)" }));
        }
        for g in &c.groups {
            out.push_str(&format!("  {}: n = {}, median {:.4}\n", g.name, g.n, g.median));
        }
        for e in &c.effects {
            out.push_str(&format!("  {} = {:.4} (95% CI {:.4} to {:.4})\n", e.name, e.estimate, e.ci.0, e.ci.1));
        }
        for n in &c.notes {
            out.push_str(&format!("  Note: {n}\n"));
        }
        out.push_str(&pairing_note);
        // a paired test pairs by ORDER within each group: say which samples were paired, so a wrong order is seen
        if paired && groups.len() == 2 && subject_of.is_none() {
            let pairs: Vec<String> = groups[0].1.iter().zip(&groups[1].1).map(|(&a, &b)| format!("{} ↔ {}", self.session.sample(a).name.trim_end_matches(".fcs"), self.session.sample(b).name.trim_end_matches(".fcs"))).collect();
            out.push_str(&format!("  Paired by order within each group: {}\n", pairs.join("; ")));
        }
        // with few samples an exact test has a floor: say so when p sits on it (more samples are needed, not a bigger effect)
        if groups.len() == 2 {
            let (n1, n2) = (c.groups.first().map_or(0, |g| g.n), c.groups.get(1).map_or(0, |g| g.n));
            let floor = if paired { 2.0 / 2f64.powi(n1.min(n2) as i32) } else { 2.0 / binomial(n1 + n2, n1) };
            if n1 > 0 && n2 > 0 && c.p <= floor * 1.0001 + 1e-12 {
                out.push_str(&format!("  Note: p = {:.4} is the smallest p this test can give with {} (two-sided, exact): {}; more samples, not a larger difference, would lower it.\n", floor, if paired { format!("{} pairs", n1.min(n2)) } else { format!("{n1} and {n2} samples") }, if paired { "every pair changed in the same direction (the groups' values can still overlap)" } else { "every sample of one group lies beyond every sample of the other" }));
            }
        }
        for ph in &c.posthoc {
            let by = ph.difference.map_or(String::new(), |(d, ci)| format!(", difference of means {d:.4}{}", ci.map_or(String::new(), |c| format!(" (95% CI {:.4} to {:.4}, holding for all these comparisons together)", c.0, c.1))));
            out.push_str(&format!("  post hoc {}: p {} {}{by}\n", ph.pair, sf_core::htest::p_text(ph.p), ph.stars));
        }
        for (g, k) in &c.dropped {
            out.push_str(&format!("  {k} value(s) of {g} left out (population or channel missing)\n"));
        }
        // the Stats Comparison screen shows the same comparison and its dot plot, so the user sees what was tested
        if let Some(mi) = crate::stats_table::Metric::COMMON.iter().position(|m| *m == metric) {
            let ns = self.session.samples().len();
            self.cmp.groups = vec![String::new(); ns];
            for (g, members) in &groups {
                for &si in members {
                    self.cmp.groups[si] = g.clone();
                }
            }
            (self.cmp.restrict, self.cmp.metric, self.cmp.paired) = (path.clone(), mi, paired);
            if !chan.is_empty() {
                self.cmp.channel = chan.clone();
            }
            self.cmp_show_values();
            self.cmp.result = Some((format!("{} · {}", crate::stats_table::pop_label(&path), metric.label()), c.clone()));
        }
        self.status = format!("AI agent compared groups: {} p {}.", c.test, sf_core::htest::p_text(c.p));
        Ok(out.trim_end().to_string())
    }

    /// compare_groups with `strata` (sample groups such as batches): van Elteren's stratified Mann-Whitney, so a
    /// level that differs between batches does not hide or fake a group difference (ALTRA-32).
    #[allow(clippy::too_many_arguments)]
    fn a_compare_stratified(&mut self, groups: &[(String, Vec<usize>)], raw: &[(String, Vec<f64>)], strata: &[String], paired: bool, family: sf_core::htest::Family, table: &str, metric: &str, path: &[String], chan: &str) -> R<String> {
        if groups.len() != 2 || paired || family != sf_core::htest::Family::Rank {
            return Err("strata works with two unpaired groups and the rank test (van Elteren's stratified Mann-Whitney)".into());
        }
        if strata.len() < 2 {
            return Err("name at least two sample groups as strata (e.g. the batches)".into());
        }
        let members: Vec<Vec<usize>> = strata.iter().map(|g| if self.session.group(g).is_some() { Ok(self.session.member_indices(g)) } else { Err(format!("there is no sample group '{g}'")) }).collect::<R<_>>()?;
        let stratum_of = |si: usize| -> R<Option<usize>> {
            let hits: Vec<usize> = (0..strata.len()).filter(|&k| members[k].contains(&si)).collect();
            match hits.as_slice() {
                [] => Ok(None),
                [k] => Ok(Some(*k)),
                _ => Err(format!("sample {si} is in more than one stratum ({}): strata must not overlap", hits.iter().map(|&k| strata[k].clone()).collect::<Vec<_>>().join(", "))),
            }
        };
        let mut per: Vec<(Vec<f64>, Vec<f64>)> = vec![(vec![], vec![]); strata.len()];
        let mut outside = Vec::new();
        for (gi, (_, ms)) in groups.iter().enumerate() {
            for (vi, &si) in ms.iter().enumerate() {
                let v = raw[gi].1[vi];
                if !v.is_finite() {
                    continue;
                }
                match stratum_of(si)? {
                    Some(k) => if gi == 0 { per[k].0.push(v) } else { per[k].1.push(v) },
                    None => outside.push(si),
                }
            }
        }
        let pairs: Vec<(&[f64], &[f64])> = per.iter().map(|(a, b)| (a.as_slice(), b.as_slice())).collect();
        let r = sf_core::htest::van_elteren(&pairs)?;
        let (ga, gb) = (&groups[0].0, &groups[1].0);
        let mut out = format!(
            "{metric} of {}{}, per sample:\n{table}Van Elteren test ({ga} vs {gb}, Mann-Whitney within each of {} strata, combined): z = {:.4}, p {}{}.\n",
            if path.is_empty() { "All Events".to_string() } else { path.join(" > ") },
            if chan.is_empty() { String::new() } else { format!(" ({chan})") },
            strata.len(),
            r.statistic,
            sf_core::htest::p_text(r.p),
            if r.statistic > 0.0 { format!(" ({ga} higher)") } else if r.statistic < 0.0 { format!(" ({gb} higher)") } else { String::new() }
        );
        for (k, (a, b)) in per.iter().enumerate() {
            if a.is_empty() || b.is_empty() {
                out.push_str(&format!("  {}: {} {ga} and {} {gb} value(s): left out, a stratum needs both groups\n", strata[k], a.len(), b.len()));
                continue;
            }
            let mw = sf_core::htest::mann_whitney_u(a, b).map(|t| format!("Mann-Whitney alone p {}", sf_core::htest::p_text(t.p))).unwrap_or_default();
            out.push_str(&format!("  {}: {ga} n = {}, median {:.4}; {gb} n = {}, median {:.4}; {mw}\n", strata[k], a.len(), sf_core::stats::median(a), b.len(), sf_core::stats::median(b)));
        }
        if !outside.is_empty() {
            out.push_str(&format!("  Left out, in no stratum: sample(s) {}\n", outside.iter().map(|s| s.to_string()).collect::<Vec<_>>().join(", ")));
        }
        out.push_str("  Normal approximation; with few samples per stratum read the per-stratum values too.\n");
        self.status = format!("AI agent compared groups stratified by {}: van Elteren p {}.", strata.join(", "), sf_core::htest::p_text(r.p));
        Ok(out.trim_end().to_string())
    }

    /// The same group test on many populations, p adjusted across them.
    fn a_screen(&mut self, input: &Json) -> R<String> {
        use sf_core::htest::{compare_groups_with, Family};
        use sf_core::ptest::{p_adjust, Adjust};
        if self.session.samples().is_empty() {
            return Err("No samples are loaded.".into());
        }
        let groups = self.parse_groups(input, 2)?;
        let metric = super::assistant_tools::parse_metric(text(input, "metric").unwrap_or("pct_parent"))?;
        let chan = match text(input, "channel") {
            Some(c) => self.find_channel(groups[0].1[0], c)?,
            None if metric.needs_channel() => return Err("this metric needs a 'channel'".into()),
            None => String::new(),
        };
        let paired = input.get("paired").and_then(Json::as_bool).unwrap_or(false);
        let family = match text(input, "test") {
            Some(t) => Family::parse(t).ok_or(format!("test '{t}': use 'rank' or 'parametric'"))?,
            None => Family::Rank,
        };
        let adjust = match text(input, "adjust") {
            Some(a) => Adjust::parse(a).ok_or(format!("adjust '{a}': use bh, by, holm, bonferroni or none"))?,
            None => Adjust::BH,
        };
        let alpha = input.get("alpha").and_then(Json::as_f64).filter(|a| *a > 0.0 && *a < 1.0).unwrap_or(0.05);
        let paths: Vec<Vec<String>> = match input.get("populations").and_then(Json::as_arr) {
            Some(list) => list.iter().map(|p| p.as_arr().map(|a| a.iter().filter_map(Json::as_str).map(str::to_string).collect()).ok_or_else(|| "populations: a list of paths (lists of names)".to_string())).collect::<R<_>>()?,
            None => {
                let s0 = groups[0].1[0];
                let tree = self.session.tree(s0);
                let ids = tree.self_and_descendants(GateTree::ROOT).map_err(|e| e.to_string())?;
                ids.into_iter().filter(|&id| id != GateTree::ROOT).filter_map(|id| tree.path(id).ok()).collect()
            }
        };
        if paths.is_empty() {
            return Err("There are no populations to screen: gate some first (or list them in 'populations').".into());
        }
        struct Row {
            path: Vec<String>,
            means: Vec<f64>,
            lfc: f64,
            p: f64,
            test: String,
            err: Option<String>,
        }
        let mut rows = Vec::new();
        for path in &paths {
            let refs: Vec<&str> = path.iter().map(String::as_str).collect();
            let mut raw = Vec::new();
            for (g, members) in &groups {
                let vals: Vec<f64> = members.iter().map(|&si| self.session.tree(si).find(&refs).and_then(|nd| node_stat(&mut self.session, si, nd, metric, &chan)).unwrap_or(f64::NAN)).collect();
                raw.push((g.clone(), vals));
            }
            let means: Vec<f64> = raw.iter().map(|(_, v)| {
                let f: Vec<f64> = v.iter().copied().filter(|x| x.is_finite()).collect();
                if f.is_empty() { f64::NAN } else { f.iter().sum::<f64>() / f.len() as f64 }
            }).collect();
            let lfc = if means.len() == 2 && means[0] > 0.0 && means[1] > 0.0 { (means[1] / means[0]).log2() } else { f64::NAN };
            match compare_groups_with(&raw, paired, family) {
                Ok(c) => rows.push(Row { path: path.clone(), means, lfc, p: c.p, test: c.test, err: None }),
                Err(e) => rows.push(Row { path: path.clone(), means, lfc, p: f64::NAN, test: String::new(), err: Some(e) }),
            }
        }
        let ps: Vec<f64> = rows.iter().map(|r| r.p).collect();
        let qs = p_adjust(&ps, adjust);
        let tested = ps.iter().filter(|p| p.is_finite()).count();
        let mut order: Vec<usize> = (0..rows.len()).collect();
        order.sort_by(|&a, &b| qs[a].total_cmp(&qs[b]).then(ps[a].total_cmp(&ps[b])));
        let names: Vec<&str> = groups.iter().map(|(g, _)| g.as_str()).collect();
        let test_name = rows.iter().find(|r| r.err.is_none()).map(|r| r.test.clone()).unwrap_or_default();
        let mut out = format!(
            "{} {}by {} across {} population(s); {} tested, p adjusted by {} over those {}. Groups: {}.\npopulation | {} | log2 FC ({} / {}) | p | q\n",
            metric.label(),
            if chan.is_empty() { String::new() } else { format!("({chan}) ") },
            test_name,
            rows.len(),
            tested,
            adjust.label(),
            tested,
            names.join(", "),
            names.iter().map(|n| format!("mean {n}")).collect::<Vec<_>>().join(" | "),
            names.get(1).copied().unwrap_or("-"),
            names[0]
        );
        let mut hits = 0;
        for &i in &order {
            let r = &rows[i];
            let label = r.path.join(" > ");
            if let Some(e) = &r.err {
                out.push_str(&format!("{label} | not tested: {e}\n"));
                continue;
            }
            let sig = qs[i] < alpha;
            hits += sig as usize;
            out.push_str(&format!(
                "{label} | {} | {} | {:.4} | {:.4}{}\n",
                r.means.iter().map(|m| if m.is_finite() { format!("{m:.4}") } else { "missing".into() }).collect::<Vec<_>>().join(" | "),
                if r.lfc.is_finite() { format!("{:+.3}", r.lfc) } else { "-".into() },
                r.p,
                qs[i],
                if sig { " *" } else { "" }
            ));
        }
        out.push_str(&format!("{hits} population(s) with q < {alpha}. Populations are nested (a parent and its children are not independent), which the {} correction tolerates{}; each sample is one unit of analysis.", adjust.label(), if adjust == Adjust::BH { " under positive dependence (use 'by' for any dependence)" } else { "" }));
        self.status = format!("AI agent screened {} populations: {hits} with q < {alpha}.", rows.len());
        Ok(out)
    }

    /// One of a list of groups, whose order is kept (the names of an object come in alphabetical order): a sample
    /// group's name, or {"name": .., "samples": [..]}.
    pub(super) fn one_group(&self, g: &Json) -> R<(String, Vec<usize>)> {
        if let Some(name) = g.as_str() {
            return Ok((name.to_string(), self.session.member_indices(name)));
        }
        let n = self.session.samples().len();
        let name = text(g, "name").ok_or("a group in a list is a sample group's name or {\"name\": .., \"samples\": [..]}")?;
        let list = g.get("samples").and_then(Json::as_arr).ok_or(format!("group {name}: a list of sample numbers"))?;
        let samples = list.iter().map(|x| x.as_f64().filter(|&i| i >= 0.0 && (i as usize) < n).map(|i| i as usize).ok_or(format!("group {name}: samples are numbered 0 to {}", n.saturating_sub(1)))).collect::<R<_>>()?;
        Ok((name.to_string(), samples))
    }

    /// groups: {"Control": [0, 1], "Treated": [2, 3]} or the names of sample groups; at least `min` of them.
    pub(super) fn parse_groups(&self, input: &Json, min: usize) -> R<Vec<(String, Vec<usize>)>> {
        let n = self.session.samples().len();
        let groups: Vec<(String, Vec<usize>)> = match input.get("groups") {
            Some(Json::Obj(m)) => m.iter().map(|(k, v)| Ok((k.clone(), v.as_arr().ok_or(format!("group {k}: a list of sample numbers"))?.iter().map(|x| x.as_f64().filter(|&i| i >= 0.0 && (i as usize) < n).map(|i| i as usize).ok_or(format!("group {k}: samples are numbered 0 to {}", n - 1))).collect::<R<Vec<_>>>()?))).collect::<R<_>>()?,
            Some(Json::Arr(a)) => a.iter().map(|g| self.one_group(g)).collect::<R<_>>()?,
            _ => return Err("'groups' is required: {\"name\": [sample numbers], ...} or a list of sample group names".into()),
        };
        if groups.len() < min || groups.iter().any(|(_, m)| m.is_empty()) {
            return Err(format!("give at least {min} group(s), each with samples (an unknown group name has none)"));
        }
        Ok(groups)
    }

    /// A summary graph (bar, box, dot, paired or stacked) of one statistic per sample, by group, with the group test
    /// printed on it; saved when a path is given (.png, .svg, .pdf, or .csv for the numbers).
    fn a_summary(&mut self, input: &Json) -> R<ToolOutput> {
        use crate::summary_plot::{self as sp, ErrorBar, Kind};
        if self.session.samples().is_empty() {
            return Err("No samples are loaded.".into());
        }
        let kind = match text(input, "kind") {
            Some(k) => Kind::parse(k).ok_or(format!("kind must be bar, box, dot, paired, violin or stacked, not '{k}'"))?,
            None => Kind::Bar,
        };
        let groups = self.parse_groups(input, 1)?;
        // a violin shows a channel's values in the cells, and the samples' medians on them
        let metric = super::assistant_tools::parse_metric(if kind == Kind::Violin { "median" } else { text(input, "metric").unwrap_or("pct_parent") })?;
        let chan = match text(input, "channel") {
            Some(c) => self.find_channel(groups[0].1[0], c)?,
            None if metric.needs_channel() => return Err(if kind == Kind::Violin { "a violin needs a 'channel': it shows that channel's values in the cells" } else { "this metric needs a 'channel'" }.into()),
            None => String::new(),
        };
        let error = match text(input, "error").unwrap_or("sd") {
            "sd" => ErrorBar::Sd,
            "sem" | "se" => ErrorBar::Sem,
            e => return Err(format!("error must be sd or sem, not '{e}'")),
        };
        let paired = input.get("paired").and_then(Json::as_bool).unwrap_or(kind == Kind::Paired);
        let value = |app: &mut Self, si: usize, path: &[String]| -> f64 {
            let refs: Vec<&str> = path.iter().map(String::as_str).collect();
            let node = if path.is_empty() { Some(GateTree::ROOT) } else { app.session.tree(si).find(&refs) };
            node.and_then(|nd| node_stat(&mut app.session, si, nd, metric, &chan)).unwrap_or(f64::NAN)
        };
        let label = |app: &Self, si: usize| app.session.sample(si).name.trim_end_matches(".fcs").to_string();
        let mut spec_groups = Vec::new();
        let mut parts: Vec<(String, Vec<f64>)> = Vec::new();
        let what;
        if kind == Kind::Stacked {
            // several populations: each group's mean of each, stacked
            let pops: Vec<Vec<String>> = input.get("populations").and_then(Json::as_arr).ok_or("a stacked graph needs 'populations' (a list of population paths, the parts of the stack)")?.iter().map(|p| path_of(&Json::obj().with("p", p.clone()), "p")).collect();
            if pops.is_empty() {
                return Err("'populations' is empty".into());
            }
            for p in &pops {
                let mut means = Vec::new();
                for (_, members) in &groups {
                    let v: Vec<f64> = members.iter().map(|&si| value(self, si, p)).filter(|v| v.is_finite()).collect();
                    means.push(if v.is_empty() { f64::NAN } else { v.iter().sum::<f64>() / v.len() as f64 });
                }
                parts.push((p.last().cloned().unwrap_or_else(|| "All Events".into()), means));
            }
            // each sample's total of the parts: n is the number of samples (it read 0), and the table shows them
            for (g, members) in &groups {
                let values = members.iter().map(|&si| (label(self, si), pops.iter().map(|p| value(self, si, p)).filter(|v| v.is_finite()).sum::<f64>())).collect();
                spec_groups.push(sp::Group { name: g.clone(), values });
            }
            what = format!("{} of {}", metric.label(), parts.iter().map(|p| p.0.clone()).collect::<Vec<_>>().join(", "));
        } else {
            let path = path_of(input, "population");
            for (g, members) in &groups {
                let values = members.iter().map(|&si| (label(self, si), value(self, si, &path))).collect();
                spec_groups.push(sp::Group { name: g.clone(), values });
            }
            what = format!("{} of {}{}", metric.label(), if path.is_empty() { "All Events".to_string() } else { path.join(" ▸ ") }, if chan.is_empty() { String::new() } else { format!(" ({})", self.session.channel_label(&chan)) });
        }
        // the group test, on the graph (not for a composition)
        let mut note = None;
        if kind != Kind::Stacked && spec_groups.len() >= 2 {
            let raw: Vec<(String, Vec<f64>)> = spec_groups.iter().map(|g| (g.name.clone(), g.values.iter().map(|v| v.1).collect())).collect();
            if let Ok(c) = sf_core::htest::compare_groups(&raw, paired) {
                note = Some(format!("{}: p {} {}", c.test, sf_core::htest::p_text(c.p), c.stars));
            }
        }
        let title = text(input, "title").map(str::to_string).unwrap_or_else(|| what.clone());
        let y_label = if kind == Kind::Stacked { metric.label() } else { format!("{}{}", metric.label(), if chan.is_empty() { String::new() } else { format!(" {}", self.session.channel_label(&chan)) }) };
        let spec = sp::Spec { title, y_label, kind, error, groups: spec_groups, parts, note: note.clone() };
        let fig = if kind == Kind::Violin { self.a_violin(&spec, &groups, &path_of(input, "population"), &chan)? } else { sp::figure(&spec) };
        let png = crate::raster::to_png(&crate::raster::rasterize(&fig, 150.0, false)?, 150.0)?;
        let numbers = sp::table(&spec);
        let mut out = format!("{} graph of {what}{}.\n{numbers}", kind.label(), note.as_ref().map_or(String::new(), |n| format!("; {n}")));
        if kind == Kind::Bar {
            out.push_str(&format!("Bars: mean ± {} (sample SD, n − 1).\n", if error == ErrorBar::Sd { "SD" } else { "SEM" }));
        }
        if let Some(p) = text(input, "path") {
            let path = std::path::PathBuf::from(p);
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
            let bytes = match ext.as_str() {
                "pzfx" => sp::to_pzfx(&spec).into_bytes(),
                "csv" => numbers.replace('\t', ",").into_bytes(),
                _ => {
                    let set = super::plot_export::Settings { format: super::plot_export::Format::of_path(&path).unwrap_or(super::plot_export::Format::Png), dpi: 300.0, transparent: false, ..Default::default() };
                    super::plot_export::picture_bytes(&fig, None, &set, "StreamFLOW summary graph")?
                }
            };
            std::fs::write(&path, bytes).map_err(|e| format!("{}: {e}", path.display()))?;
            out.push_str(&format!("Saved {}.\n", path.display()));
        }
        Ok(ToolOutput { text: out.trim_end().to_string(), png: Some(png), is_error: false, data: None })
    }

    /// The violin of a channel: equal numbers of cells from every sample of a group (at most 5,000 each), so a large
    /// sample does not decide its shape; the axis is the channel's plotted axis.
    fn a_violin(&mut self, spec: &crate::summary_plot::Spec, groups: &[(String, Vec<usize>)], path: &[String], chan: &str) -> R<crate::figure::Figure> {
        use crate::summary_plot as sp;
        let t = self.session.default_scale_of(groups[0].1[0], chan).build()?;
        let mut values = Vec::new();
        for (name, members) in groups {
            let mut each = Vec::new();
            for &si in members {
                if let Ok(node) = self.node_at(si, path) {
                    each.push(self.session.population_values(si, node, chan)?);
                }
            }
            let n = each.iter().map(Vec::len).filter(|n| *n > 0).min().unwrap_or(0).min(5000);
            if n < 10 {
                return Err(format!("group {name} has too few cells for a violin"));
            }
            let mut rng = sf_core::rng::Rng::new(1);
            values.push(each.iter().filter(|v| !v.is_empty()).flat_map(|v| rng.choose_sorted(v.len(), n).into_iter().map(|i| t.forward(v[i])).collect::<Vec<_>>()).filter(|v| v.is_finite()).collect());
        }
        let mut shown = spec.clone();
        shown.groups.iter_mut().flat_map(|g| &mut g.values).for_each(|v| v.1 = t.forward(v.1));
        let linear = matches!(self.session.default_scale_of(groups[0].1[0], chan), sf_core::scale::ScaleSpec::Identity);
        let ticks = if linear {
            sp::nice_ticks(0.0, self.session.sample(groups[0].1[0]).range_of(chan)).into_iter().map(|v| (v, super::assistant_tools::fmt_val(v))).collect()
        } else {
            [(-1e3, "-10^3"), (0.0, "0"), (1e3, "10^3"), (1e4, "10^4"), (1e5, "10^5"), (1e6, "10^6")].into_iter().map(|(v, w)| (t.forward(v), w.to_string())).filter(|t| t.0.is_finite()).collect()
        };
        Ok(sp::violin(&shown, &sp::Cells { values, ticks }))
    }

    fn a_group(&mut self, input: &Json) -> R<String> {
        if let Some(p) = text(input, "path") {
            return self.a_group_from_table(p, input);
        }
        if let Some(k) = text(input, "keyword") {
            let made = self.session.groups_from_keyword(k)?;
            return Ok(format!("Made {} group(s) from keyword {k}: {}.", made.len(), made.iter().map(|g| format!("{g} ({} samples)", self.session.member_indices(g).len())).collect::<Vec<_>>().join(", ")));
        }
        let name = text(input, "name").ok_or("give 'name' and 'samples', or a 'keyword' to group by")?;
        let n = self.session.samples().len();
        let members: Vec<usize> = input.get("samples").and_then(Json::as_arr).ok_or("'samples' is required")?.iter().map(|v| v.as_f64().filter(|&i| i >= 0.0 && (i as usize) < n).map(|i| i as usize).ok_or(format!("samples are numbered 0 to {}", n.saturating_sub(1)))).collect::<R<_>>()?;
        self.session.create_group(name, &members)?;
        Ok(format!("Made group {name} with {} sample(s).", members.len()))
    }

    /// Groups from a sample metadata table (ALTRA-11): a CSV / TSV with a header row, one row per file; the column
    /// holding file names is found by its header (file, filename, fcs, sample, name) or is the first. One group per
    /// value of each chosen column; a group that already has that name gets the new membership.
    fn a_group_from_table(&mut self, path: &str, input: &Json) -> R<String> {
        let text_all = std::fs::read_to_string(path).map_err(|e| format!("cannot read {path}: {e}"))?;
        let table = parse_table(&text_all)?;
        let (header, rows) = (&table[0], &table[1..]);
        let file_col = file_column(header);
        let wanted: Vec<usize> = match input.get("columns").and_then(Json::as_arr) {
            Some(list) => list
                .iter()
                .map(|c| {
                    let c = c.as_str().ok_or("columns are column names")?;
                    header.iter().position(|h| h.trim().eq_ignore_ascii_case(c.trim())).ok_or_else(|| format!("no column '{c}'; columns: {}", header.join(", ")))
                })
                .collect::<R<_>>()?,
            None => (0..header.len()).filter(|&c| c != file_col).collect(),
        };
        if wanted.is_empty() {
            return Err(format!("the table has no column besides the file names ({})", header[file_col]));
        }
        // a row matches a sample by its file name, with or without folder and .fcs, case ignored
        let norm = |n: &str| {
            let n = n.trim().replace('\\', "/");
            let n = n.rsplit('/').next().unwrap_or("").to_ascii_lowercase();
            n.strip_suffix(".fcs").map(str::to_string).unwrap_or(n)
        };
        let names: Vec<String> = self.session.samples().iter().map(|s| norm(&s.name)).collect();
        let mut matched: Vec<Option<usize>> = Vec::new();
        let mut unmatched = Vec::new();
        for r in rows {
            let f = r.get(file_col).map(String::as_str).unwrap_or("");
            match names.iter().position(|n| *n == norm(f)) {
                Some(i) => matched.push(Some(i)),
                None => {
                    matched.push(None);
                    if !f.trim().is_empty() {
                        unmatched.push(f.trim().to_string());
                    }
                }
            }
        }
        let rowless: Vec<String> = (0..names.len()).filter(|i| !matched.contains(&Some(*i))).map(|i| self.session.sample(i).name.clone()).collect();
        let mut made = Vec::new();
        for &c in &wanted {
            let mut by_value: std::collections::BTreeMap<String, Vec<usize>> = Default::default();
            for (r, m) in rows.iter().zip(&matched) {
                if let (Some(i), Some(v)) = (m, r.get(c).map(|v| v.trim()).filter(|v| !v.is_empty())) {
                    by_value.entry(v.to_string()).or_default().push(*i);
                }
            }
            for (v, members) in by_value {
                let name = if wanted.len() == 1 { v.clone() } else { format!("{}: {v}", header[c].trim()) };
                if name == crate::session::ALL_SAMPLES {
                    continue;
                }
                if self.session.group(&name).is_some() {
                    let g = self.session.group(&name).cloned().unwrap();
                    self.session.modify_group(&name, &name, &members, g.color, g.synced)?;
                } else {
                    self.session.create_group(&name, &members)?;
                }
                made.push(format!("{name} ({})", members.len()));
            }
        }
        let mut out = format!("Read {} row(s) of {path} (file names in column '{}'). Made or updated {} group(s): {}.", rows.len(), header[file_col].trim(), made.len(), made.join(", "));
        if !unmatched.is_empty() {
            out.push_str(&format!(" {} row(s) name no loaded sample: {}{}.", unmatched.len(), unmatched.iter().take(8).cloned().collect::<Vec<_>>().join(", "), if unmatched.len() > 8 { ", ..." } else { "" }));
        }
        if !rowless.is_empty() {
            out.push_str(&format!(" {} loaded sample(s) have no row: {}{}.", rowless.len(), rowless.iter().take(8).cloned().collect::<Vec<_>>().join(", "), if rowless.len() > 8 { ", ..." } else { "" }));
        }
        Ok(out)
    }

    /// edit_sample_group: rename, change members, synchronize, or delete a group (ALTRA-31).
    fn a_edit_group(&mut self, input: &Json) -> R<String> {
        let name = text(input, "name").ok_or("'name' is required")?.to_string();
        let g = self.session.group(&name).cloned().ok_or_else(|| format!("no sample group '{name}'; groups: {}", self.session.groups.iter().map(|g| g.name.clone()).collect::<Vec<_>>().join(", ")))?;
        let n = self.session.samples().len();
        let list = |key: &str| -> R<Option<Vec<usize>>> {
            input.get(key).and_then(Json::as_arr).map(|a| a.iter().map(|v| v.as_f64().filter(|&i| i >= 0.0 && (i as usize) < n).map(|i| i as usize).ok_or(format!("samples are numbered 0 to {}", n.saturating_sub(1)))).collect::<R<Vec<usize>>>()).transpose()
        };
        if input.get("delete").and_then(Json::as_bool).unwrap_or(false) {
            use crate::session::GroupDelete;
            let owned = self.session.applied.iter().filter(|a| a.group == name).count();
            // the group's gates are released (every sample keeps its copy); removing gates is delete_population's
            // job (group "delete"), a command marked as destructive
            match text(input, "gates") {
                Some("release") => {}
                None if owned == 0 => {}
                Some(o) => return Err(format!("'gates' can only be \"release\" here, not \"{o}\": to remove the group's gates, delete_population each with group \"delete\" first")),
                None => return Err(format!("the group '{name}' owns {owned} gate(s): pass gates \"release\" to delete the group and leave every sample its own copy (or remove the gates first with delete_population, group \"delete\")")),
            }
            self.session.delete_group(&name, GroupDelete::ToSamples)?;
            return Ok(format!("Deleted the sample group '{name}'{}.", if owned == 0 { String::new() } else { format!("; its {owned} gate(s) stay in each sample as that sample's own") }));
        }
        let mut members = self.session.member_indices(&name);
        if let Some(v) = list("samples")? {
            members = v;
        }
        for s in list("add")?.unwrap_or_default() {
            if !members.contains(&s) {
                members.push(s);
            }
        }
        let drop = list("remove")?.unwrap_or_default();
        members.retain(|s| !drop.contains(s));
        members.sort_unstable();
        let new_name = text(input, "new_name").unwrap_or(&name).to_string();
        let synced = input.get("synced").and_then(Json::as_bool).unwrap_or(g.synced);
        self.session.modify_group(&name, &new_name, &members, g.color, synced)?;
        Ok(format!(
            "Group '{new_name}'{}: {} sample(s) ({}){}.",
            if new_name != name { format!(" (was '{name}')") } else { String::new() },
            members.len(),
            members.iter().map(|s| s.to_string()).collect::<Vec<_>>().join(", "),
            if synced { "; synchronized: an edit of a gate it owns, in any member, reaches every member" } else { "" }
        ))
    }

    fn a_show(&mut self, input: &Json) -> R<String> {
        let want = text(input, "module").ok_or("'module' is required")?.to_ascii_lowercase();
        let all: Vec<Module> = Module::GROUPS.iter().flat_map(|(_, i)| i.iter().copied()).collect();
        let m = all.iter().copied().find(|m| m.label().to_ascii_lowercase() == want).or_else(|| all.iter().copied().find(|m| m.label().to_ascii_lowercase().starts_with(&want))).ok_or_else(|| format!("no module \"{want}\"; modules: {}", all.iter().map(|m| m.label()).collect::<Vec<_>>().join(", ")))?;
        // in the main window, where the agent's screenshot is taken
        self.own.screens.retain(|x| *x != m);
        self.own.asked = Some(m);
        self.set_module(m);
        Ok(format!("The app now shows {}.", m.label()))
    }
}

/// n choose k as a float (exact for the small group sizes of a comparison).
fn binomial(n: usize, k: usize) -> f64 {
    let k = k.min(n - k.min(n));
    (0..k).fold(1.0, |acc, i| acc * (n - i) as f64 / (i + 1) as f64)
}

/// A CSV / TSV / semicolon table: rows of cells (quotes allowed around a cell), the first row the header.
pub(crate) fn file_column(header: &[String]) -> usize {
    let key = |h: &str| h.trim().to_ascii_lowercase().replace(['_', ' '], "");
    header.iter().position(|h| ["file", "filename", "fcs", "fcsfile", "sample", "samplename", "name"].contains(&key(h).as_str())).unwrap_or(0)
}

pub(crate) fn parse_table(text: &str) -> Result<Vec<Vec<String>>, String> {
    let lines: Vec<&str> = text.lines().map(|l| l.trim_start_matches('\u{feff}')).filter(|l| !l.trim().is_empty()).collect();
    let first = *lines.first().ok_or("the table is empty")?;
    let sep = [('\t', first.matches('\t').count()), (';', first.matches(';').count()), (',', first.matches(',').count())].into_iter().max_by_key(|x| x.1).filter(|x| x.1 > 0).map(|x| x.0).ok_or("the table has one column only: it needs the file names and at least one more")?;
    let split = |l: &str| -> Vec<String> {
        let (mut out, mut cur, mut quoted) = (Vec::new(), String::new(), false);
        let mut it = l.chars().peekable();
        while let Some(c) = it.next() {
            match c {
                '"' if quoted && it.peek() == Some(&'"') => {
                    cur.push('"');
                    it.next();
                }
                '"' => quoted = !quoted,
                c if c == sep && !quoted => out.push(std::mem::take(&mut cur)),
                c => cur.push(c),
            }
        }
        out.push(cur);
        out
    };
    let rows: Vec<Vec<String>> = lines.iter().map(|l| split(l)).collect();
    if rows.len() < 2 {
        return Err("the table has a header but no rows".into());
    }
    Ok(rows)
}
