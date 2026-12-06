//! `adapt_gate` for AI agents: carry a gate from one sample to others so it follows the populations (landmark
//! registration of each axis's density peaks, `sf_gating::adapt`) instead of keeping fixed coordinates, and say for
//! each sample how the count differs from a plain copy. Nothing changes unless `apply` is given.

use super::App;
use crate::assist::ToolOutput;
use sf_core::json::Json;
use sf_core::scale::ScaleSpec;
use sf_gating::adapt::{adapt_gate, axis_warp, AxisWarp, LandmarkOptions};
use sf_gating::{GateTree, NodeKind};

type R<T> = Result<T, String>;

impl App {
    pub(super) fn run_adapt_tool(&mut self, name: &str, input: &Json) -> Option<ToolOutput> {
        let r = match name {
            "adapt_gate" => self.g_adapt(input),
            _ => return None,
        };
        Some(r.map(ToolOutput::ok).unwrap_or_else(ToolOutput::err))
    }

    fn g_adapt(&mut self, input: &Json) -> R<String> {
        let n = self.session.samples().len();
        let src = self.sample_arg(input)?;
        let path: Vec<String> = input.get("population").and_then(Json::as_arr).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).filter(|s| s != "All Events").collect()).unwrap_or_default();
        if path.is_empty() {
            return Err("name the gated population to carry over ('population')".into());
        }
        let refs: Vec<&str> = path.iter().map(String::as_str).collect();
        let node = self.session.tree(src).find(&refs).ok_or(format!("sample {src} has no population {}", path.join(" > ")))?;
        let gate = match self.session.tree(src).kind(node).map_err(|e| e.to_string())? {
            NodeKind::Gate(g) => g.clone(),
            _ => return Err(format!("{} is not a drawn gate (a Boolean combination follows its gates)", path.join(" > "))),
        };
        let parent_path = &path[..path.len() - 1];
        let targets: Vec<usize> = match input.get("samples").and_then(Json::as_arr) {
            Some(a) => a.iter().map(|v| v.as_f64().filter(|&i| i >= 0.0 && (i as usize) < n).map(|i| i as usize).ok_or(format!("samples are numbered 0 to {}", n - 1))).collect::<R<Vec<_>>>()?.into_iter().filter(|&t| t != src).collect(),
            None => (0..n).filter(|&t| t != src).collect(),
        };
        if targets.is_empty() {
            return Err("no other sample to carry the gate to".into());
        }
        let apply = input.get("apply").and_then(Json::as_bool).unwrap_or(false);
        let opts = LandmarkOptions { min_share: input.get("min_peak_share").and_then(Json::as_f64).map(|v| (v / 100.0).clamp(0.005, 0.5)).unwrap_or(0.05), ..Default::default() };
        // the parent population's values on the gate's own scale in one sample
        let values = |app: &mut Self, si: usize, chan: &str, spec: &ScaleSpec| -> R<Vec<f64>> {
            let pr: Vec<&str> = parent_path.iter().map(String::as_str).collect();
            let p = if pr.is_empty() { GateTree::ROOT } else { app.session.tree(si).find(&pr).ok_or(format!("sample {si} has no population {}", parent_path.join(" > ")))? };
            let t = spec.build()?;
            Ok(app.session.population_values(si, p, chan)?.into_iter().map(|v| t.forward(v)).collect())
        };
        let xs_src = values(self, src, &gate.x_chan, &gate.x_scale)?;
        let ys_src = match &gate.y_chan {
            Some(y) => Some(values(self, src, y, &gate.y_scale)?),
            None => None,
        };
        let inside = |g: &sf_gating::Gate, xs: &[f64], ys: Option<&[f64]>| -> usize { (0..xs.len()).filter(|&i| g.contains(xs[i], ys.map_or(0.0, |y| y[i])) != g.invert).count() };
        let (xt, yt) = (gate.x_scale.build()?, gate.y_scale.build()?);
        let src_pct = 100.0 * inside(&gate, &xs_src, ys_src.as_deref()) as f64 / xs_src.len().max(1) as f64;
        let mut out = format!(
            "{} drawn on sample {src} ({}): {src_pct:.2}% of its parent there. Carried by matching the parent's density peaks on each axis (landmark registration, Hahne et al. 2010):\n",
            path.join(" > "),
            self.session.sample(src).name
        );
        let describe = |w: &AxisWarp, chan: &str, t: &dyn sf_core::transforms::Transform| -> String {
            match &w.note {
                Some(why) => format!("{chan} as drawn ({why})"),
                None => format!("{chan} peaks {}", w.src.iter().zip(&w.dst).map(|(a, b)| format!("{} -> {}", super::assistant_tools::fmt_val(t.inverse(*a)), super::assistant_tools::fmt_val(t.inverse(*b)))).collect::<Vec<_>>().join(", ")),
            }
        };
        let mut applied = 0;
        for &t in &targets {
            let xs = match values(self, t, &gate.x_chan, &gate.x_scale) {
                Ok(v) => v,
                Err(e) => {
                    out.push_str(&format!("  sample {t}: skipped ({e})\n"));
                    continue;
                }
            };
            let ys = match &gate.y_chan {
                Some(y) => match values(self, t, y, &gate.y_scale) {
                    Ok(v) => Some(v),
                    Err(e) => {
                        out.push_str(&format!("  sample {t}: skipped ({e})\n"));
                        continue;
                    }
                },
                None => None,
            };
            let xw = axis_warp(&xs_src, &xs, &opts);
            let yw = match (&ys_src, &ys) {
                (Some(a), Some(b)) => axis_warp(a, b, &opts),
                _ => AxisWarp::identity(None),
            };
            let moved = adapt_gate(&gate, &xw, &yw)?;
            let total = xs.len().max(1) as f64;
            let (st, ad) = (100.0 * inside(&gate, &xs, ys.as_deref()) as f64 / total, 100.0 * inside(&moved, &xs, ys.as_deref()) as f64 / total);
            let mut line = format!("  sample {t} ({}): plain copy {st:.2}%, adapted {ad:.2}% of parent; {}", self.session.sample(t).name, describe(&xw, &gate.x_chan, xt.as_ref()));
            if let Some(y) = &gate.y_chan {
                line.push_str(&format!("; {}", describe(&yw, y, yt.as_ref())));
            }
            if apply && (!xw.is_identity() || !yw.is_identity()) {
                let tnode = self.session.tree(t).find(&refs);
                let res = match tnode {
                    Some(tn) => match self.session.synced_group(t, tn) {
                        Some(g) => Err(format!("not applied: this gate moves together in every sample of '{g}' (synced), so an adapted shape would be copied to all of them")),
                        None => self.session.edit_gate(t, tn, moved.clone()).map(|_| ()),
                    },
                    None => {
                        let pr: Vec<&str> = parent_path.iter().map(String::as_str).collect();
                        let p = if pr.is_empty() { Some(GateTree::ROOT) } else { self.session.tree(t).find(&pr) };
                        match p {
                            Some(p) => self.session.paste_gate(t, p, moved.clone(), path.last().unwrap()).map(|_| ()),
                            None => Err("not applied: the parent population is missing".into()),
                        }
                    }
                };
                match res {
                    Ok(()) => {
                        applied += 1;
                        line.push_str(" [applied]");
                    }
                    Err(e) => line.push_str(&format!(" [{e}]")),
                }
            }
            out.push_str(&line);
            out.push('\n');
        }
        if apply {
            out.push_str(&format!("Applied to {applied} sample(s), one undo step each; samples whose axes were left as drawn keep their gate unchanged.\n"));
        } else {
            out.push_str("Nothing was changed: call again with apply true to put the adapted gates on these samples (one undo step each), after checking a few with view_plot.\n");
        }
        out.push_str("A large gap between the plain copy and the adapted gate means the population moved between samples; when an axis is left as drawn, the reason is given, and that axis is not adapted.");
        Ok(out)
    }
}
