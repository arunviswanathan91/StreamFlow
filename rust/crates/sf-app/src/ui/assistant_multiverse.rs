//! `check_robustness` for AI agents (plan A10): does a group difference survive the analysis choices a reasonable
//! analyst could have made differently? A small multiverse (Steegen et al. 2016, "Increasing transparency through
//! a multiverse analysis", Perspect Psychol Sci 11:702) over the choices flow cytometry results hang on:
//! - each of the three nearest gates above the population (its own included) drawn 1% or 2% wider or narrower
//!   (of the parent's 0.5-99.5 percentile spread, in the space the gate was drawn in), one gate at a time;
//! - every gate above it 2% wider or narrower at once;
//! - the test: the rank family (Mann-Whitney, or Wilcoxon when paired) or the parametric one (Welch, or paired t);
//! - for an intensity, the summary: median or geometric mean.
//!
//! At most 64 specifications. Each one either agrees with the original conclusion (significant in the same direction,
//! or not significant when the original was not) or not; the share that agrees is the verdict: 90% or more robust,
//! 70-90% mostly robust, under 70% fragile. The disagreeing specifications are listed.

use super::App;
use crate::assist::ToolOutput;
use crate::stats_table::{apply_metric, Metric};
use sf_core::htest::{compare_groups_with, Family};
use sf_core::json::Json;
use sf_gating::tree::NodeKind;
use sf_gating::{EventView, Gate, GateKind, GateTree};
use std::collections::BTreeMap;

type R<T> = Result<T, String>;

/// `g` with every coordinate moved away from (or, for negative `dx`/`dy`, towards) the middle of its extent on that
/// axis by `dx` / `dy`, in the gate's own coordinate space. Infinite edges stay infinite. `None` for gates that have
/// no extent to change (quadrants, event lists).
pub fn dilate(g: &Gate, dx: f64, dy: f64) -> Option<Gate> {
    if matches!(g.kind, GateKind::Quadrant(_) | GateKind::Indexed(_)) {
        return None;
    }
    let mv = |v: &[f64], d: f64| -> Vec<f64> {
        let fin: Vec<f64> = v.iter().copied().filter(|x| x.is_finite()).collect();
        if fin.is_empty() {
            return v.to_vec();
        }
        let mid = (fin.iter().cloned().fold(f64::INFINITY, f64::min) + fin.iter().cloned().fold(f64::NEG_INFINITY, f64::max)) / 2.0;
        v.iter().map(|&x| if !x.is_finite() { x } else if x > mid { x + d } else if x < mid { x - d } else { x }).collect()
    };
    let mut out = g.clone();
    out.xs = mv(&g.xs, dx);
    if !matches!(g.kind, GateKind::Interval) && g.y_chan.is_some() {
        out.ys = mv(&g.ys, dy);
    }
    Some(out)
}

#[derive(Clone)]
struct GateSpec {
    label: String,
    /// (depth above the population: 0 = its own gate, fraction of the spread; positive = wider)
    changes: Vec<(usize, f64)>,
}

impl App {
    pub(super) fn run_multiverse_tool(&mut self, name: &str, input: &Json) -> Option<ToolOutput> {
        let r = match name {
            "check_robustness" => self.mv_run(input),
            _ => return None,
        };
        Some(r.map(ToolOutput::ok).unwrap_or_else(ToolOutput::err))
    }

    /// The geometric gates on the way from the population up to All Events (nearest first) in sample `si`.
    fn mv_ancestors(&self, si: usize, node: sf_gating::tree::NodeId) -> Vec<sf_gating::tree::NodeId> {
        let t = self.session.tree(si);
        let mut out = Vec::new();
        let mut cur = Some(node);
        while let Some(n) = cur {
            if n == GateTree::ROOT {
                break;
            }
            if matches!(t.kind(n), Ok(NodeKind::Gate(g)) if !matches!(g.kind, GateKind::Quadrant(_) | GateKind::Indexed(_))) {
                out.push(n);
            }
            cur = t.parent(n).ok().flatten();
        }
        out
    }

    /// The parent population's 0.5-99.5 percentile spread of a gate's channel(s), in the gate's coordinate space.
    fn mv_spread(&mut self, si: usize, gate_node: sf_gating::tree::NodeId) -> R<(f64, f64)> {
        let t = self.session.tree(si);
        let parent = t.parent(gate_node).map_err(|e| e.to_string())?.unwrap_or(GateTree::ROOT);
        let Ok(NodeKind::Gate(g)) = t.kind(gate_node).cloned() else { return Ok((0.0, 0.0)) };
        let spread = |vals: Vec<f64>, sc: &sf_core::scale::ScaleSpec| -> R<f64> {
            let tr = sc.build()?;
            let v: Vec<f64> = vals.into_iter().map(|x| tr.forward(x)).filter(|x| x.is_finite()).collect();
            Ok(if v.len() < 2 { 0.0 } else { sf_core::stats::percentile(&v, 99.5) - sf_core::stats::percentile(&v, 0.5) })
        };
        let sx = spread(self.session.population_values(si, parent, &g.x_chan)?, &g.x_scale)?;
        let sy = match &g.y_chan {
            Some(y) => spread(self.session.population_values(si, parent, y)?, &g.y_scale)?,
            None => 0.0,
        };
        Ok((sx, sy))
    }

    /// One value per sample of `metric` on `path`, with the given gates changed (in a copy of each sample's tree).
    fn mv_values(&mut self, samples: &[usize], path: &[String], metric: Metric, chan: &Option<String>, spec: &GateSpec, spreads: &BTreeMap<(usize, usize), (f64, f64)>) -> R<Vec<f64>> {
        let mut out = Vec::with_capacity(samples.len());
        for &si in samples {
            let node = self.node_at(si, path)?;
            let anc = self.mv_ancestors(si, node);
            let mut tree = self.session.tree(si).clone();
            for &(depth, frac) in &spec.changes {
                let Some(&gn) = anc.get(depth) else { continue };
                let Ok(NodeKind::Gate(g)) = tree.kind(gn).cloned() else { continue };
                let (sx, sy) = spreads.get(&(si, depth)).copied().unwrap_or((0.0, 0.0));
                if let Some(g2) = dilate(&g, frac * sx, frac * sy) {
                    tree.set_gate(gn, g2).map_err(|e| e.to_string())?;
                }
            }
            let s = self.session.sample(si);
            let view = EventView::new(&s.events, s.channels.len(), &s.channels).map_err(|e| e.to_string())?;
            let ev = tree.evaluate(&view).map_err(|e| e.to_string())?;
            let count = ev.counts.get(node).copied().unwrap_or(0);
            let parent = tree.parent(node).ok().flatten();
            let parent_count = parent.map(|p| ev.counts.get(p).copied().unwrap_or(0));
            let values: Vec<f64> = match chan {
                Some(c) => {
                    let ci = s.channel_index(c).ok_or(format!("{} has no channel {c}", s.name))?;
                    let d = s.channels.len();
                    ev.masks.get(node).and_then(|m| m.as_ref()).map(|m| m.indices().into_iter().map(|r| s.events[r * d + ci] as f64).collect()).unwrap_or_default()
                }
                None => vec![],
            };
            out.push(apply_metric(metric, &values, count, parent_count, s.n_events).unwrap_or(f64::NAN));
        }
        Ok(out)
    }

    fn mv_run(&mut self, input: &Json) -> R<String> {
        self.robustness(input).map(|r| r.0)
    }

    /// `check_robustness`: its answer, and the verdict with how many specifications agree.
    pub(crate) fn robustness(&mut self, input: &Json) -> R<(String, Robustness)> {
        self.need_samples()?;
        let n = self.session.samples().len();
        let path: Vec<String> = input.get("population").and_then(Json::as_arr).ok_or("'population' is required (the population whose statistic is compared)")?.iter().filter_map(|v| v.as_str().map(str::to_string)).filter(|s| s != "All Events").collect();
        let metric = super::assistant_tools::parse_metric(input.get("metric").and_then(Json::as_str).ok_or("'metric' is required, e.g. pct_parent or median")?)?;
        if matches!(metric, Metric::PctOf | Metric::PctGrandparent | Metric::Correlation) {
            return Err(format!("{} is not supported here; use count, pct_parent, pct_total or a statistic of one channel", metric.label()));
        }
        let groups = input.get("groups").and_then(Json::as_obj).ok_or("'groups' is required: {\"A\": [samples], \"B\": [samples]}")?;
        if groups.len() != 2 {
            return Err(format!("give exactly two groups (got {})", groups.len()));
        }
        let mut gl: Vec<(String, Vec<usize>)> = Vec::new();
        for (g, m) in groups {
            let v: Vec<usize> = m.as_arr().ok_or(format!("group {g}: a list of sample numbers"))?.iter().map(|x| x.as_f64().filter(|&i| i >= 0.0 && (i as usize) < n).map(|i| i as usize).ok_or(format!("group {g}: samples are numbered 0 to {}", n - 1))).collect::<R<_>>()?;
            if v.len() < 2 {
                return Err(format!("group {g} needs at least 2 samples"));
            }
            gl.push((g.clone(), v));
        }
        // pairing by subject: B reordered to follow A's subjects
        let subjects: Option<BTreeMap<usize, String>> = input.get("subjects").and_then(Json::as_obj).map(|m| m.iter().filter_map(|(k, v)| Some((k.parse().ok()?, v.as_str()?.to_string()))).collect());
        let paired = subjects.is_some();
        if let Some(sub) = &subjects {
            let subj = |si: usize| sub.get(&si).cloned().ok_or(format!("sample {si} has no subject"));
            let a: Vec<String> = gl[0].1.iter().map(|&s| subj(s)).collect::<R<_>>()?;
            let mut b = Vec::new();
            for s in &a {
                let hit = gl[1].1.iter().copied().find(|&x| sub.get(&x) == Some(s)).ok_or(format!("subject {s} has no sample in group {}", gl[1].0))?;
                b.push(hit);
            }
            gl[1].1 = b;
        }
        let chan = if metric.needs_channel() {
            let c = input.get("channel").and_then(Json::as_str).ok_or("this metric needs a 'channel'")?;
            Some(self.find_channel(gl[0].1[0], c)?)
        } else {
            None
        };
        let alpha = input.get("alpha").and_then(Json::as_f64).unwrap_or(0.05);
        let all: Vec<usize> = gl.iter().flat_map(|g| g.1.clone()).collect();
        // gates and their spreads per sample
        let mut spreads: BTreeMap<(usize, usize), (f64, f64)> = BTreeMap::new();
        let mut depth_max = usize::MAX;
        let mut names: Vec<String> = Vec::new();
        for &si in &all {
            let node = self.node_at(si, &path)?;
            let anc = self.mv_ancestors(si, node);
            depth_max = depth_max.min(anc.len());
            if names.is_empty() {
                names = anc.iter().map(|&a| self.session.tree(si).name(a).unwrap_or("?").to_string()).collect();
            }
            for (k, &a) in anc.iter().enumerate() {
                spreads.insert((si, k), self.mv_spread(si, a)?);
            }
        }
        if depth_max == usize::MAX {
            depth_max = 0;
        }
        let mut specs = vec![GateSpec { label: "gates as drawn".into(), changes: vec![] }];
        for k in 0..depth_max.min(3) {
            for f in [0.01, -0.01, 0.02, -0.02] {
                specs.push(GateSpec { label: format!("{} {} {:.0}%", names.get(k).cloned().unwrap_or_default(), if f > 0.0 { "wider" } else { "narrower" }, 100.0 * f64::abs(f)), changes: vec![(k, f)] });
            }
        }
        if depth_max > 1 {
            for f in [0.02, -0.02] {
                specs.push(GateSpec { label: format!("every gate {} 2%", if f > 0.0 { "wider" } else { "narrower" }), changes: (0..depth_max).map(|k| (k, f)).collect() });
            }
        }
        let metrics: Vec<Metric> = match metric {
            Metric::Median | Metric::GeoMean | Metric::Mean => {
                let mut v = vec![metric];
                for alt in [Metric::Median, Metric::GeoMean] {
                    if alt != metric && v.len() < 2 {
                        v.push(alt);
                    }
                }
                v
            }
            m => vec![m],
        };
        let families = [Family::Rank, Family::Parametric];
        // the specifications, at most 64
        let mut results: Vec<(String, f64, f64)> = Vec::new(); // label, p, direction (B - A of medians)
        let cap = 64 / (metrics.len() * families.len());
        let ns = specs.len().min(cap.max(1));
        for spec in specs.iter().take(ns) {
            for &m in &metrics {
                let per = self.mv_values(&all, &path, m, &chan, spec, &spreads)?;
                let na = gl[0].1.len();
                let (va, vb) = (per[..na].to_vec(), per[na..].to_vec());
                let raw = vec![(gl[0].0.clone(), va.clone()), (gl[1].0.clone(), vb.clone())];
                let fin = |v: &[f64]| v.iter().copied().filter(|x| x.is_finite()).collect::<Vec<_>>();
                let dir = sf_core::stats::median(&fin(&vb)) - sf_core::stats::median(&fin(&va));
                for fam in families {
                    let p = compare_groups_with(&raw, paired, fam).map(|c| c.p).unwrap_or(f64::NAN);
                    let test = match (fam, paired) {
                        (Family::Rank, false) => "Mann-Whitney",
                        (Family::Rank, true) => "Wilcoxon",
                        (Family::Parametric, false) => "Welch t",
                        (Family::Parametric, true) => "paired t",
                    };
                    results.push((format!("{}; {}; {test}", spec.label, m.label()), p, dir));
                }
            }
        }
        let (_, p0, d0) = results[0].clone();
        let sig0 = p0 < alpha;
        let agrees = |p: f64, d: f64| if sig0 { p < alpha && d.signum() == d0.signum() } else { !(p < alpha) };
        let n_ok = results.iter().filter(|r| agrees(r.1, r.2)).count();
        let share = 100.0 * n_ok as f64 / results.len() as f64;
        let verdict = if share >= 90.0 { "ROBUST" } else if share >= 70.0 { "MOSTLY ROBUST" } else { "FRAGILE" };
        let what = format!("{}{} of {}", metric.label(), chan.as_ref().map_or(String::new(), |c| format!(" {}", self.session.channel_label(c))), if path.is_empty() { "All Events".to_string() } else { path.join(" > ") });
        let dir_text = if d0 > 0.0 { format!("the median is higher in {}", gl[1].0) } else if d0 < 0.0 { format!("the median is lower in {}", gl[1].0) } else { "the medians are equal".to_string() };
        let mut out = format!(
            "{what}, {} vs {}{}: as analysed, p = {p0:.4} ({}); {dir_text}.\n",
            gl[1].0,
            gl[0].0,
            if paired { " (paired by subject)" } else { "" },
            if sig0 { format!("significant at {alpha}") } else { format!("not significant at {alpha}") },
        );
        out.push_str(&format!(
            "{verdict}: {n_ok} of {} specifications ({share:.0}%) reach the same conclusion. Varied: {} gate(s) above the population ({}), 1-2% wider/narrower of the parent's spread; the rank and parametric tests{}.\n",
            results.len(),
            depth_max.min(3),
            names.iter().take(3).cloned().collect::<Vec<_>>().join(", "),
            if metrics.len() > 1 { "; median and geometric mean" } else { "" }
        ));
        if ns < specs.len() {
            out.push_str(&format!("({} gate variants left out to stay within 64 specifications.)\n", specs.len() - ns));
        }
        let bad: Vec<&(String, f64, f64)> = results.iter().filter(|r| !agrees(r.1, r.2)).collect();
        if !bad.is_empty() {
            out.push_str("Specifications that disagree:\n");
            for r in bad.iter().take(20) {
                out.push_str(&format!("  {}: p = {:.4}{}\n", r.0, r.1, if sig0 && r.1 < alpha && r.2.signum() != d0.signum() { ", opposite direction" } else { "" }));
            }
            if bad.len() > 20 {
                out.push_str(&format!("  ... and {} more\n", bad.len() - 20));
            }
        }
        out.push_str("Method: a multiverse analysis (Steegen et al. 2016). It shows how far the result depends on analysis choices; it is not a correction for multiple testing.");
        let total = results.len();
        Ok((out, Robustness { verdict, agree: n_ok, total }))
    }
}

/// `check_robustness`'s verdict: ROBUST, MOSTLY ROBUST or FRAGILE, and how many of the specifications agree.
#[derive(Clone, Debug)]
pub(crate) struct Robustness {
    pub verdict: &'static str,
    pub agree: usize,
    pub total: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dilating_moves_every_edge_outward_or_inward() {
        let g = Gate::rectangle("FSC-A", "SSC-A", 10.0, 20.0, 100.0, 300.0).unwrap();
        let d = dilate(&g, 1.0, 5.0).unwrap();
        assert_eq!((d.xs.iter().cloned().fold(f64::INFINITY, f64::min), d.xs.iter().cloned().fold(f64::NEG_INFINITY, f64::max)), (9.0, 21.0));
        assert!(d.ys.iter().any(|y| *y == 95.0) && d.ys.iter().any(|y| *y == 305.0));
        let i = Gate::interval("CD4", 5.0, 9.0).unwrap();
        let n = dilate(&i, -1.0, 0.0).unwrap();
        assert_eq!(n.xs, vec![6.0, 8.0]);
    }
}
