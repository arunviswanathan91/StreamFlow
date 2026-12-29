//! `auto_gate` for AI agents (plan F3): a gate drawn from the shape of the data instead of from coordinates.
//! On two channels, a magic wand: from a starting point (or the highest peak) it climbs to the density peak and grows
//! the region until the density falls to 8% of the peak or starts rising towards another population, and outlines it
//! as a polygon. On one channel, the threshold at the valley between the two tallest peaks (Otsu's with one peak),
//! as an interval gate above or below it. See `sf_core::wand` for the method.

use super::assistant_tools::{fmt_count, path_arg, path_text};
use super::App;
use crate::assist::ToolOutput;
use sf_core::json::Json;
use sf_core::scale::ScaleSpec;
use sf_gating::Gate;

type R<T> = Result<T, String>;

fn text<'a>(input: &'a Json, key: &str) -> Option<&'a str> {
    input.get(key).and_then(Json::as_str).map(str::trim).filter(|s| !s.is_empty())
}

/// The 0.1-99.9 percentile span of display values, widened by 5% on each side.
fn span(v: &[f64]) -> R<(f64, f64)> {
    let fin: Vec<f64> = v.iter().copied().filter(|x| x.is_finite()).collect();
    if fin.len() < 20 {
        return Err(format!("only {} events in the parent: too few to gate automatically", fin.len()));
    }
    let (lo, hi) = (sf_core::stats::percentile(&fin, 0.1), sf_core::stats::percentile(&fin, 99.9));
    let pad = 0.05 * (hi - lo).max(1e-9);
    Ok((lo - pad, hi + pad))
}

/// The wand on two channels of a population, in the display space of the given scales: the region outlined from the
/// density around `start` (display units), or around the highest peak. The agents' auto_gate and the W tool both call
/// this, so the outline they make from the same click is the same. Returns the region and the grid bounds it used.
pub(crate) fn wand_2d_on(session: &mut crate::session::Session, si: usize, parent: sf_gating::NodeId, x: &str, y: &str, xs: &ScaleSpec, ys: &ScaleSpec, start: Option<(f64, f64)>) -> R<(sf_core::wand::Wand, [f64; 4])> {
    let pts = session.population_points(si, parent, x, y, xs, ys)?;
    let (vx, vy): (Vec<f64>, Vec<f64>) = pts.into_iter().filter(|p| p.0.is_finite() && p.1.is_finite()).unzip();
    let ((x0, x1), (y0, y1)) = (span(&vx)?, span(&vy)?);
    Ok((sf_core::wand::wand_2d(&vx, &vy, [x0, x1, y0, y1], start)?, [x0, x1, y0, y1]))
}

/// The wand on one channel: the valley threshold (display units) and the span it searched.
pub(crate) fn wand_1d_on(session: &mut crate::session::Session, si: usize, parent: sf_gating::NodeId, x: &str, xs: &ScaleSpec) -> R<(sf_core::wand::Valley, f64, f64)> {
    let tx = xs.build()?;
    let v: Vec<f64> = session.population_values(si, parent, x)?.into_iter().map(|a| tx.forward(a)).filter(|a| a.is_finite()).collect();
    let (lo, hi) = span(&v)?;
    Ok((sf_core::wand::valley_1d(&v, lo, hi)?, lo, hi))
}

impl App {
    pub(super) fn run_wand_tool(&mut self, name: &str, input: &Json) -> Option<ToolOutput> {
        let r = match name {
            "auto_gate" => self.wand_run(input),
            "gate_densest" => self.densest_run(input),
            _ => return None,
        };
        Some(r.map(ToolOutput::ok).unwrap_or_else(ToolOutput::err))
    }

    fn wand_run(&mut self, input: &Json) -> R<String> {
        let si = self.sample_arg(input)?;
        let parent_path = path_arg(input, "parent")?;
        let parent = self.node_at(si, &parent_path)?;
        let name = text(input, "name").ok_or("'name' is required")?.to_string();
        let tree = self.session.tree(si);
        if tree.children(parent).map(|c| c.iter().any(|&k| tree.name(k).ok() == Some(name.as_str()))).unwrap_or(false) {
            return Err(format!("\"{name}\" already exists under {}; choose another name", path_text(&parent_path)));
        }
        let x = self.channel_arg(si, text(input, "x_channel").ok_or("'x_channel' is required")?)?;
        let y = match text(input, "y_channel") {
            Some(y) => Some(self.channel_arg(si, y)?),
            None => None,
        };
        let xs = self.scale_of(si, &x);
        let tx = xs.build()?;
        let at: Option<(f64, f64)> = match input.get("at").and_then(Json::as_arr) {
            Some([a, b]) => Some((a.as_f64().ok_or("'at' is [x, y] numbers")?, b.as_f64().ok_or("'at' is [x, y] numbers")?)),
            Some([a]) => Some((a.as_f64().ok_or("'at' is [x] or [x, y] numbers")?, 0.0)),
            Some(_) => return Err("'at' is [x, y] in the channels' own values".into()),
            None => None,
        };
        let (gate, how) = match &y {
            Some(yc) => {
                let ys = self.scale_of(si, yc);
                let ty = ys.build()?;
                let start = at.map(|(a, b)| (tx.forward(a), ty.forward(b)));
                let (w, [x0, x1, y0, y1]) = wand_2d_on(&mut self.session, si, parent, &x, yc, &xs, &ys, start)?;
                let peak = (tx.inverse(w.peak.0), ty.inverse(w.peak.1));
                let stop = if w.saddle_cells > 0 { "where the density fell to 8% of the peak or began to rise towards a neighbouring population (a saddle)" } else { "where the density fell to 8% of the peak (no neighbouring population met it)" };
                let mut how = format!("Magic wand from {} to the density peak at ({}, {}) [{x}, {yc}], grown {stop}; outlined as a {}-vertex polygon.", if at.is_some() { "the starting point" } else { "the highest peak" }, sig(peak.0), sig(peak.1), w.polygon.len());
                // on scatter, the highest peak is often the debris pile in the low corner, not the cells
                let scatter = |c: &str| sf_core::paramclass::is_scatter(c);
                let low_corner = (w.peak.0 - x0) < 0.12 * (x1 - x0) && (w.peak.1 - y0) < 0.12 * (y1 - y0);
                if at.is_none() && scatter(&x) && scatter(yc) && low_corner {
                    how.push_str(" Caution: that peak sits in the low corner of the scatter plot, where debris and dead cells collect. Look at the plot; if the gate holds debris, undo it and give 'at' on the cells.");
                }
                (Gate::polygon(&x, yc, &w.polygon).map_err(|e| e.to_string())?.with_scales(xs.clone(), ys), how)
            }
            None => {
                let (valley, lo, hi) = wand_1d_on(&mut self.session, si, parent, &x, &xs)?;
                let side = text(input, "side").unwrap_or("above").to_ascii_lowercase();
                let far = 10.0 * (hi - lo);
                let (a, b) = match side.as_str() {
                    "above" | "positive" | "+" => (valley.threshold, hi + far),
                    "below" | "negative" | "-" => (lo - far, valley.threshold),
                    other => return Err(format!("'side' is above or below, not '{other}'")),
                };
                let t = tx.inverse(valley.threshold);
                let how = match valley.peaks {
                    Some((p, q)) => format!("Threshold {} on {x}: the lowest point between the two tallest peaks ({} and {}); the gate takes the events {side} it.", sig(t), sig(tx.inverse(p)), sig(tx.inverse(q))),
                    None => format!("Threshold {} on {x}: only one peak, so Otsu's threshold (the cut that best separates two classes); check it on the plot. The gate takes the events {side} it.", sig(t)),
                };
                (Gate::interval(&x, a, b).map_err(|e| e.to_string())?.with_scales(xs.clone(), sf_core::scale::ScaleSpec::Identity), how)
            }
        };
        // on this sample only, whatever the app's draw target says (as create_gate)
        let saved = std::mem::replace(&mut self.session.draw_target, crate::session::DrawTarget::ThisSample);
        let made = self.session.paste_gate(si, parent, gate, &name);
        self.session.draw_target = saved;
        let node = made?;
        let (c, pct) = self.pct_of_parent(si, node);
        self.status = format!("AI agent drew '{name}' automatically under {} on sample {si}. Ctrl+Z to undo.", path_text(&parent_path));
        Ok(format!("Created \"{name}\" on sample {si} under {}: {} events, {pct:.2}% of parent.{}\n{how}\nLook at it with view_plot; adjust with edit_gate, or undo.", path_text(&parent_path), fmt_count(c), self.outline_note(si, node)))
    }
}

impl App {
    /// `gate_densest`: the smallest region that holds a share of the events (`sf_core::wand::densest`, after FlowCal).
    fn densest_run(&mut self, input: &Json) -> R<String> {
        let si = self.sample_arg(input)?;
        let parent_path = path_arg(input, "parent")?;
        let parent = self.node_at(si, &parent_path)?;
        let name = text(input, "name").ok_or("'name' is required")?.to_string();
        let tree = self.session.tree(si);
        if tree.children(parent).is_ok_and(|c| c.iter().any(|&k| tree.name(k).ok() == Some(name.as_str()))) {
            return Err(format!("\"{name}\" already exists under {}; choose another name", path_text(&parent_path)));
        }
        let x = self.channel_arg(si, text(input, "x_channel").ok_or("'x_channel' is required")?)?;
        let y = self.channel_arg(si, text(input, "y_channel").ok_or("'y_channel' is required")?)?;
        let keep = input.get("keep_percent").and_then(Json::as_f64).unwrap_or(65.0);
        if !(1.0..=99.0).contains(&keep) {
            return Err("keep_percent is 1 to 99".into());
        }
        let sigma = input.get("smoothing").and_then(Json::as_f64).unwrap_or(10.0);
        if !(1.0..=60.0).contains(&sigma) {
            return Err("smoothing is 1 to 60".into());
        }
        let (xs, ys) = (self.scale_of(si, &x), self.scale_of(si, &y));
        let pts = self.session.population_points(si, parent, &x, &y, &xs, &ys)?;
        let (vx, vy): (Vec<f64>, Vec<f64>) = pts.into_iter().filter(|p| p.0.is_finite() && p.1.is_finite()).unzip();
        let ((x0, x1), (y0, y1)) = (span(&vx)?, span(&vy)?);
        let d = sf_core::wand::densest(&vx, &vy, [x0, x1, y0, y1], keep / 100.0, 1024, sigma)?;
        let gate = Gate::polygon(&x, &y, &d.polygon).map_err(|e| e.to_string())?.with_scales(xs, ys);
        // on this sample only, whatever the app's draw target says (as create_gate)
        let saved = std::mem::replace(&mut self.session.draw_target, crate::session::DrawTarget::ThisSample);
        let made = self.session.paste_gate(si, parent, gate, &name);
        self.session.draw_target = saved;
        let node = made?;
        let (c, pct) = self.pct_of_parent(si, node);
        self.status = format!("Drew '{name}' around the densest {keep}% under {} on sample {si}. Ctrl+Z to undo.", path_text(&parent_path));
        let rest: usize = d.pieces[1..].iter().sum();
        let pieces = if rest > 0 { format!(" The dense region has {} pieces; the outline follows the one with the most events, the others hold {} events.", d.pieces.len(), fmt_count(rest)) } else { String::new() };
        Ok(format!("Created \"{name}\" on sample {si} under {}: {} events, {pct:.2}% of parent.{}\nThe densest {keep}% on [{x}, {y}] (density2d of FlowCal, Castillo-Hair et al. 2016), outlined as a {}-vertex polygon.{pieces}\nLook at it with view_plot; adjust with edit_gate, or undo.", path_text(&parent_path), fmt_count(c), self.outline_note(si, node), d.polygon.len()))
    }
}

/// A value with 4 significant digits, as plain text.
fn sig(v: f64) -> String {
    if v == 0.0 || !v.is_finite() {
        return format!("{v}");
    }
    let d = (3 - v.abs().log10().floor() as i32).max(0) as usize;
    format!("{v:.d$}")
}
