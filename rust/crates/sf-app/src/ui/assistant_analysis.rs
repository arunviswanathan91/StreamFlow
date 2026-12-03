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
            "compare_groups" => self.a_compare(input),
            "create_sample_group" => self.a_group(input),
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

    fn find_channel(&self, si: usize, name: &str) -> R<String> {
        let s = self.session.sample(si);
        let low = name.to_ascii_lowercase();
        if let Some(c) = s.channels.iter().find(|c| c.to_ascii_lowercase() == low) {
            return Ok(c.clone());
        }
        let by_marker: Vec<&String> = s.channels.iter().filter(|c| self.session.marker(c).map_or(false, |m| m.to_ascii_lowercase() == low)).collect();
        match by_marker.as_slice() {
            [one] => Ok((*one).clone()),
            _ => Err(format!("no channel or marker \"{name}\"; channels: {}", s.channels.join(", "))),
        }
    }

    fn where_label(&self) -> String {
        format!("sample {} ({}), {}", self.ana.sample, self.session.sample(self.ana.sample).name, if self.ana.restrict.is_empty() { "All Events".to_string() } else { self.ana.restrict.join(" > ") })
    }

    fn a_cycle(&mut self, input: &Json) -> R<String> {
        let ch = self.ana_target(input, &["channel"])?;
        self.ana.cycle_channel = ch[0].clone();
        self.ana.dj_fox = !matches!(text(input, "model"), Some("watson"));
        self.set_module(Module::CellCycle);
        self.run_cell_cycle();
        let (_, r) = self.ana.cycle.as_ref().ok_or_else(|| self.status.clone())?;
        Ok(format!(
            "Cell cycle of {} on {} ({} model, {} events): G0/G1 {:.1} %, S {:.1} %, G2/M {:.1} %. G1 peak at {:.0} (CV {:.1} %), G2 at {:.0} (CV {:.1} %, ratio {:.2}). Fit R² {:.3}. The Cell Cycle screen shows the fit; a screenshot shows it to you.{}",
            self.where_label(),
            ch[0],
            if self.ana.dj_fox { "Dean-Jett-Fox" } else { "Watson" },
            r.n,
            r.g1_pct,
            r.s_pct,
            r.g2_pct,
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
        let gens: Vec<String> = r.generations.iter().map(|g| format!("gen {}: {:.1} %", g.gen, g.pct)).collect();
        Ok(format!("Proliferation of {} on {} ({} events): proliferation index {:.2}, division index {:.2}, {:.1} % of the starting cells divided. {}.", self.where_label(), ch[0], r.n, r.pi, r.di, r.pct_divided, gens.join(", ")))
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
        Ok(format!(
            "Apoptosis of {} ({} events): live {:.1} %, early apoptotic {:.1} %, late apoptotic {:.1} %, necrotic {:.1} %. Thresholds: {} at {:.0} ({:?}), {} at {:.0} ({:?}).{}",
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
        // groups: {"Control": [0, 1], "Treated": [2, 3]} or the names of sample groups
        let groups: Vec<(String, Vec<usize>)> = match input.get("groups") {
            Some(Json::Obj(m)) => m.iter().map(|(k, v)| Ok((k.clone(), v.as_arr().ok_or(format!("group {k}: a list of sample numbers"))?.iter().map(|x| x.as_f64().filter(|&i| i >= 0.0 && (i as usize) < n).map(|i| i as usize).ok_or(format!("group {k}: samples are numbered 0 to {}", n - 1))).collect::<R<Vec<_>>>()?))).collect::<R<_>>()?,
            Some(Json::Arr(a)) => a.iter().filter_map(Json::as_str).map(|g| (g.to_string(), self.session.member_indices(g))).collect(),
            _ => return Err("'groups' is required: {\"name\": [sample numbers], ...} or a list of sample group names".into()),
        };
        if groups.len() < 2 || groups.iter().any(|(_, m)| m.is_empty()) {
            return Err("give at least two groups, each with samples".into());
        }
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
        let c = sf_core::htest::compare_groups(&raw, paired)?;
        let mut out = format!("{} of {}{}, per sample:\n{table}{}: statistic {:.4}, p = {:.4} {}.\n", metric.label(), if path.is_empty() { "All Events".to_string() } else { path.join(" > ") }, if chan.is_empty() { String::new() } else { format!(" ({chan})") }, c.test, c.statistic, c.p, c.stars);
        for g in &c.groups {
            out.push_str(&format!("  {}: n = {}, median {:.4}\n", g.name, g.n, g.median));
        }
        for ph in &c.posthoc {
            out.push_str(&format!("  post hoc {}: p = {:.4} {}\n", ph.pair, ph.p, ph.stars));
        }
        for (g, k) in &c.dropped {
            out.push_str(&format!("  {k} value(s) of {g} left out (population or channel missing)\n"));
        }
        self.status = format!("AI agent compared groups: {} p = {:.4}.", c.test, c.p);
        Ok(out.trim_end().to_string())
    }

    fn a_group(&mut self, input: &Json) -> R<String> {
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

    fn a_show(&mut self, input: &Json) -> R<String> {
        let want = text(input, "module").ok_or("'module' is required")?.to_ascii_lowercase();
        let all: Vec<Module> = Module::GROUPS.iter().flat_map(|(_, i)| i.iter().copied()).collect();
        let m = all.iter().copied().find(|m| m.label().to_ascii_lowercase() == want).or_else(|| all.iter().copied().find(|m| m.label().to_ascii_lowercase().starts_with(&want))).ok_or_else(|| format!("no module \"{want}\"; modules: {}", all.iter().map(|m| m.label()).collect::<Vec<_>>().join(", ")))?;
        self.set_module(m);
        Ok(format!("The app now shows {}.", m.label()))
    }
}
