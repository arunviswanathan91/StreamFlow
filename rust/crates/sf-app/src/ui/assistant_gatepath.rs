//! `gate_from_cluster` for AI agents (plan G1): a cluster of the current clustering as a short sequence of 2-D convex
//! gates on marker pairs, with how well each step reproduces the cluster (precision, recall, F1 on the pooled
//! events), and on request the gates themselves in every sample of the map, so the population can be sorted or
//! gated by hand elsewhere. Method: `sf_core::gatepath`.

use super::assistant_tools::path_text;
use super::App;
use crate::assist::ToolOutput;
use sf_core::json::Json;
use sf_gating::Gate;

type R<T> = Result<T, String>;

impl App {
    pub(super) fn run_gatepath_tool(&mut self, name: &str, input: &Json) -> Option<ToolOutput> {
        let r = match name {
            "gate_from_cluster" => self.gp_run(input),
            _ => return None,
        };
        Some(r.map(ToolOutput::ok).unwrap_or_else(ToolOutput::err))
    }

    pub(super) fn gp_run(&mut self, input: &Json) -> R<String> {
        if self.disc.is_busy() {
            return Err("a map or a clustering is still running: wait_for_job first".into());
        }
        let (Some(inp), Some(clus)) = (self.disc.input.clone(), self.disc.clus.clone()) else {
            return Err("there are no clusters yet: run_clustering (and wait_for_job) first".into());
        };
        // which cluster: its number as describe_clusters prints it, or its name
        let k = match input.get("cluster") {
            Some(Json::Num(v)) if *v >= 1.0 && v.fract() == 0.0 && (*v as usize) <= clus.n_clusters => *v as usize - 1,
            Some(Json::Str(s)) => match s.trim().parse::<usize>() {
                Ok(v) if v >= 1 && v <= clus.n_clusters => v - 1,
                _ => self.disc.names.iter().position(|n| n.eq_ignore_ascii_case(s.trim())).ok_or_else(|| format!("no cluster named '{}'; the clusters are: {}", s.trim(), self.disc.names.join(", ")))?,
            },
            _ => return Err(format!("'cluster' is required: its number (1 to {}) or its name", clus.n_clusters)),
        };
        let cname = self.disc.names.get(k).cloned().unwrap_or_else(|| format!("Cluster {}", k + 1));
        let features = inp.request.features.clone();
        let markers: Vec<usize> = match input.get("markers").and_then(Json::as_arr) {
            Some(a) if !a.is_empty() => a
                .iter()
                .filter_map(Json::as_str)
                .map(|m| {
                    let si = inp.request.samples[0];
                    let ch = self.channel_arg(si, m)?;
                    features.iter().position(|f| *f == ch).ok_or_else(|| format!("'{m}' is not one of the map's markers ({})", features.join(", ")))
                })
                .collect::<R<_>>()?,
            _ => vec![],
        };
        let max_steps = input.get("max_steps").and_then(Json::as_f64).map_or(3, |v| v.clamp(1.0, 6.0) as usize);
        // every pooled event on the plot axes of the first sample's scales (the gates keep those scales)
        let first = inp.request.samples[0];
        let scales: Vec<_> = features.iter().map(|f| self.scale_of(first, f)).collect();
        let tr: Vec<_> = scales.iter().map(|s| s.build()).collect::<R<_>>()?;
        let d = features.len();
        let n = inp.n();
        let mut x = vec![0.0; n * d];
        for (e, &(si, row)) in inp.rows.iter().enumerate() {
            let s = self.session.sample(si);
            let dd = s.channels.len();
            for (c, f) in features.iter().enumerate() {
                let ci = s.channel_index(f).ok_or_else(|| format!("{} has no channel {f}", s.name))?;
                x[e * d + c] = tr[c].forward(s.events[row as usize * dd + ci] as f64);
            }
        }
        let target: Vec<bool> = clus.labels.iter().map(|l| *l == Some(k)).collect();
        let path = sf_core::gatepath::gate_path(&x, n, d, &target, &markers, max_steps, 0.02, 0.95)?;
        let label = |c: usize| self.session.channel_label(&features[c]);
        let mut out = format!("{cname} ({} pooled events) as {} gate(s), each inside the one before:\n", target.iter().filter(|&&t| t).count(), path.len());
        for (i, s) in path.iter().enumerate() {
            out.push_str(&format!("  {}. {} vs {}: {}-vertex convex gate; with the gates before it keeps {} events: precision {:.1}%, recall {:.1}%, F1 {:.3}\n", i + 1, label(s.x), label(s.y), s.polygon.len(), s.kept, 100.0 * s.precision, 100.0 * s.recall, s.f1));
        }
        let f1 = path.last().map_or(0.0, |s| s.f1);
        out.push_str(&if f1 >= 0.9 {
            "The gates reproduce the cluster well.".to_string()
        } else if f1 >= 0.75 {
            "The gates catch most of the cluster; its edge is not a straight cut on any pair of markers.".to_string()
        } else {
            "The cluster is not well described by 2-D gates (F1 below 0.75): it may be a cut through a continuous population, or defined by many markers at once.".to_string()
        });
        out.push_str(" Method: greedy marker pairs; each gate is the convex hull of the cluster's events still in play, its outermost 2% (robust distance) left out.");
        if input.get("apply").and_then(Json::as_bool).unwrap_or(false) {
            let name = input.get("name").and_then(Json::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).unwrap_or_else(|| cname.clone());
            let chain: Vec<(String, Gate)> = path
                .iter()
                .enumerate()
                .map(|(i, s)| {
                    let g = Gate::polygon(&features[s.x], &features[s.y], &s.polygon).map_err(|e| e.to_string())?.with_scales(scales[s.x].clone(), scales[s.y].clone());
                    Ok((if i + 1 == path.len() { name.clone() } else { format!("{name} gate {}", i + 1) }, g))
                })
                .collect::<R<_>>()?;
            let mut done = Vec::new();
            for &si in &inp.request.samples {
                let Some(parent) = crate::embed::restrict_node(&self.session, si, &inp.request.restrict) else { continue };
                let made = self.session.paste_gate_chain(si, parent, &chain)?;
                if let Some(&last) = made.last() {
                    done.push(format!("{si}: {}", self.session.count(si, last)));
                }
            }
            let above = if chain.len() > 1 { format!(" (inside {} gate(s) named \"{name} gate N\")", chain.len() - 1) } else { String::new() };
            out.push_str(&format!("\nAdded \"{name}\"{above} under {} in {} sample(s), events per sample: {}. One undo step per sample.", path_text(&inp.request.restrict), done.len(), done.join(", ")));
            self.status = format!("AI agent turned {cname} into gates. Ctrl+Z to undo per sample.");
        } else {
            out.push_str("\nNothing was changed: pass apply true to add these gates to every sample of the map.");
        }
        Ok(out)
    }
}
