//! `adapt_gate` for AI agents: carry a gate from one sample to others so it follows the populations (landmark
//! registration of each axis's density peaks, `sf_gating::adapt`) instead of keeping fixed coordinates, and say for
//! each sample how the count differs from a plain copy. Nothing changes unless `apply` is given.

use super::App;
use crate::assist::ToolOutput;
use sf_core::json::Json;
use sf_core::scale::ScaleSpec;
use sf_gating::adapt::{adapt_gate, confidence, jaccard, register_axis, AxisWarp, LandmarkOptions, Registration};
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
        let targets: Option<Vec<usize>> = match input.get("samples").and_then(Json::as_arr) {
            Some(a) => Some(a.iter().map(|v| v.as_f64().filter(|&i| i >= 0.0 && (i as usize) < n).map(|i| i as usize).ok_or(format!("samples are numbered 0 to {}", n - 1))).collect::<R<Vec<_>>>()?),
            None => None,
        };
        let apply = input.get("apply").and_then(Json::as_bool).unwrap_or(false);
        let min_conf = input.get("min_confidence").and_then(Json::as_f64).unwrap_or(0.5).clamp(0.0, 1.0);
        let min_share = input.get("min_peak_share").and_then(Json::as_f64).map(|v| (v / 100.0).clamp(0.005, 0.5));
        let rep = self.adapt_report(src, &path, targets, min_share)?;
        let mut out = rep.head.clone();
        let mut applied = 0;
        for row in &rep.rows {
            let mut line = row.line.clone();
            if row.skipped {
                out.push_str(&line);
                out.push('\n');
                continue;
            }
            if apply && row.is_adapted && row.conf.is_some_and(|c| c < min_conf) {
                line.push_str(&format!(" [not applied: confidence below {min_conf:.2}]"));
            } else if apply && row.conf.is_some() {
                match self.adapt_apply_row(&rep, row) {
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
            out.push_str(&format!("Applied to {applied} sample(s), one undo step each; samples whose axes were left as drawn, whose adapted gate matched the plain copy, or whose confidence was below {min_conf:.2} keep their gate unchanged.\n"));
        } else {
            out.push_str("Nothing was changed: call again with apply true to put the adapted gates on these samples (one undo step each), after checking a few with view_plot.\n");
        }
        out.push_str("A large gap between the plain copy and the adapted gate means the population moved between samples; when an axis is left as drawn, the reason is given, and that axis is not adapted. Confidence = kernel agreement x sqrt(peak correspondence) x edge; below 0.8 look at the sample with view_plot before trusting the gate.");
        Ok(out)
    }

    /// Put one sample's adapted gate in place (edit its copy, or paste it under the parent when it has none): the
    /// same step as `adapt_gate` with apply, one undo step.
    pub(crate) fn adapt_apply_row(&mut self, rep: &AdaptReport, row: &AdaptRow) -> R<()> {
        let moved = row.moved.clone().ok_or("this sample was skipped")?;
        let t = row.sample;
        let refs: Vec<&str> = rep.path.iter().map(String::as_str).collect();
        let parent_path = &rep.path[..rep.path.len() - 1];
        match self.session.tree(t).find(&refs) {
            Some(tn) => match self.session.synced_group(t, tn) {
                Some(g) => Err(format!("not applied: this gate moves together in every sample of '{g}' (synced), so an adapted shape would be copied to all of them")),
                None => self.session.edit_gate(t, tn, moved).map(|_| ()),
            },
            None => {
                let pr: Vec<&str> = parent_path.iter().map(String::as_str).collect();
                let p = if pr.is_empty() { Some(GateTree::ROOT) } else { self.session.tree(t).find(&pr) };
                match p {
                    Some(p) => self.session.paste_gate(t, p, moved, rep.path.last().unwrap()).map(|_| ()),
                    None => Err("not applied: the parent population is missing".into()),
                }
            }
        }
    }

    /// The numbers behind `adapt_gate`: the gate of `path` in sample `src` carried to each target sample (every
    /// other sample when `targets` is None) by landmark registration, with the plain-copy and adapted shares and the
    /// confidence. Changes nothing.
    pub(crate) fn adapt_report(&mut self, src: usize, path: &[String], targets: Option<Vec<usize>>, min_share: Option<f64>) -> R<AdaptReport> {
        let n = self.session.samples().len();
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
        let targets: Vec<usize> = match targets {
            Some(v) => v.into_iter().filter(|&t| t != src).collect(),
            None => (0..n).filter(|&t| t != src).collect(),
        };
        if targets.is_empty() {
            return Err("no other sample to carry the gate to".into());
        }
        let opts = LandmarkOptions { min_share: min_share.unwrap_or(0.05), ..Default::default() };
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
        let head = format!(
            "{} drawn on sample {src} ({}): {src_pct:.2}% of its parent there. Carried by matching the parent's density peaks on each axis (landmark registration, Hahne et al. 2010):\n",
            path.join(" > "),
            self.session.sample(src).name
        );
        let describe = |w: &AxisWarp, chan: &str, t: &dyn sf_core::transforms::Transform| -> String {
            if w.is_identity() {
                return format!("{chan} as drawn ({})", w.note.as_deref().unwrap_or("no peaks"));
            }
            let peaks = w.src.iter().zip(&w.dst).map(|(a, b)| format!("{} -> {}", super::assistant_tools::fmt_val(t.inverse(*a)), super::assistant_tools::fmt_val(t.inverse(*b)))).collect::<Vec<_>>().join(", ");
            match &w.note {
                Some(n) => format!("{chan} peaks {peaks} ({n})"),
                None => format!("{chan} peaks {peaks}"),
            }
        };
        let mut rows = Vec::new();
        let skip = |t: usize, e: String| AdaptRow { sample: t, line: format!("  sample {t}: skipped ({e})"), skipped: true, plain: f64::NAN, adapted: f64::NAN, is_adapted: false, conf: None, moved: None, axes: String::new() };
        for &t in &targets {
            let xs = match values(self, t, &gate.x_chan, &gate.x_scale) {
                Ok(v) => v,
                Err(e) => {
                    rows.push(skip(t, e));
                    continue;
                }
            };
            let ys = match &gate.y_chan {
                Some(y) => match values(self, t, y, &gate.y_scale) {
                    Ok(v) => Some(v),
                    Err(e) => {
                        rows.push(skip(t, e));
                        continue;
                    }
                },
                None => None,
            };
            let rx = register_axis(&xs_src, &xs, &opts);
            let ry = match (&ys_src, &ys) {
                (Some(a), Some(b)) => register_axis(a, b, &opts),
                _ => Registration { warp: AxisWarp::identity(None), alignment: 1.0, variants: vec![] },
            };
            let (xw, yw) = (&rx.warp, &ry.warp);
            let moved = adapt_gate(&gate, xw, yw)?;
            let total = xs.len().max(1) as f64;
            let members = |g: &sf_gating::Gate| -> Vec<bool> { (0..xs.len()).map(|i| g.contains(xs[i], ys.as_deref().map_or(0.0, |y| y[i])) != g.invert).collect() };
            let (m_st, m_ad) = (members(&gate), members(&moved));
            let pct = |m: &[bool]| 100.0 * m.iter().filter(|&&b| b).count() as f64 / total;
            let (st, ad) = (pct(&m_st), pct(&m_ad));
            let mut axes = describe(xw, &gate.x_chan, xt.as_ref());
            if let Some(y) = &gate.y_chan {
                axes.push_str(&format!("; {}", describe(yw, y, yt.as_ref())));
            }
            let mut line = format!("  sample {t} ({}): plain copy {st:.2}%, adapted {ad:.2}% of parent; {axes}", self.session.sample(t).name);
            let adapted = !xw.is_identity() || !yw.is_identity();
            let mut conf = None;
            if adapted {
                // agreement: the gate moved with a narrower and a wider density kernel selects the same events?
                let mut agreement: f64 = 1.0;
                for k in 0..2 {
                    let vx = rx.variants.get(k).unwrap_or(xw);
                    let vy = ry.variants.get(k).unwrap_or(yw);
                    agreement = agreement.min(jaccard(&m_ad, &members(&adapt_gate(&gate, vx, vy)?)));
                }
                let alignment = [(&rx, true), (&ry, gate.y_chan.is_some())].iter().filter(|(r, used)| *used && !r.warp.is_identity()).map(|(r, _)| r.alignment).fold(1.0, f64::min);
                // boundary: share of events whose membership flips when the gate is nudged by 1% of each axis's span
                let span = |v: &[f64]| sf_core::stats::percentile(v, 99.0) - sf_core::stats::percentile(v, 1.0);
                let (sx, sy) = (span(&xs), ys.as_deref().map_or(0.0, span));
                let nudged = |g: &sf_gating::Gate| -> f64 {
                    let base = members(g);
                    let mut shifts = vec![(0.01 * sx, 0.0), (-0.01 * sx, 0.0)];
                    if g.y_chan.is_some() {
                        shifts.extend([(0.0, 0.01 * sy), (0.0, -0.01 * sy)]);
                    }
                    let n = shifts.len() as f64;
                    shifts.into_iter().map(|(dx, dy)| {
                        let mut h = g.clone();
                        let (nx, ny) = sf_gating::adapt::positions(g);
                        h.xs.iter_mut().take(nx).for_each(|x| *x += dx);
                        h.ys.iter_mut().take(ny).for_each(|y| *y += dy);
                        members(&h).iter().zip(&base).filter(|(a, b)| a != b).count() as f64 / total
                    }).sum::<f64>() / n
                };
                let (e_st, e_ad) = (nudged(&gate), nudged(&moved));
                let boundary = if e_ad <= 1.25 * e_st || e_ad <= 1e-4 { 1.0 } else { e_st / e_ad };
                let c = confidence(agreement, alignment, boundary);
                line.push_str(&format!("; confidence {c:.2} (kernel agreement {agreement:.2}, peak correspondence {alignment:.2}, edge {boundary:.2}{})", if boundary < 1.0 { ": the adapted edge sits in a denser place than the plain copy's" } else { "" }));
                if c < 0.8 {
                    line.push_str(" REVIEW");
                }
                conf = Some(c);
                if jaccard(&m_st, &m_ad) >= 0.985 {
                    line.push_str("; the adapted gate selects the same events as the plain copy (Jaccard >= 0.985), so there is nothing to move");
                    conf = None;
                }
            }
            rows.push(AdaptRow { sample: t, line, skipped: false, plain: st, adapted: ad, is_adapted: adapted, conf, moved: Some(moved), axes });
        }
        Ok(AdaptReport { path: path.to_vec(), src, src_pct, head, gate, rows })
    }
}

/// `adapt_gate`'s answer before anything is applied.
#[derive(Clone)]
pub(crate) struct AdaptReport {
    pub path: Vec<String>,
    pub src: usize,
    /// % of parent inside the gate in the sample it was drawn on.
    pub src_pct: f64,
    pub head: String,
    /// The gate as drawn on `src` (the plain copy).
    pub gate: sf_gating::Gate,
    pub rows: Vec<AdaptRow>,
}

/// One target sample of `adapt_gate`.
#[derive(Clone)]
pub(crate) struct AdaptRow {
    pub sample: usize,
    /// The line `adapt_gate` prints for it (before any apply note).
    pub line: String,
    pub skipped: bool,
    /// % of parent inside the plain copy and inside the adapted gate.
    pub plain: f64,
    pub adapted: f64,
    /// An axis was registered (the gate moved).
    pub is_adapted: bool,
    /// None when nothing moved or the adapted gate selects the same events as the plain copy.
    pub conf: Option<f64>,
    pub moved: Option<sf_gating::Gate>,
    /// How each axis was carried ("FSC-A peaks a -> b; ...").
    pub axes: String,
}
