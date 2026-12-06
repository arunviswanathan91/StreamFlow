//! A name for a gate the user just drew, from what it was drawn on and where (plan F4): "Singlets" on FSC-A vs FSC-H,
//! "Cells" on FSC vs SSC, "Live" / "Dead" on the low / high side of a viability dye, "Time OK" on Time, and
//! "CD4+ CD8-" from the side of each fluorescence axis the gate sits on. The side is judged against the drawn
//! population itself: the middle of its 1st-99th percentile span on that axis, in display space; an axis the gate
//! spans almost entirely (80% or more) is left out of the name. Renaming stays one right-click away.

use super::Session;
use crate::drawing::Shape;
use sf_gating::NodeId;

fn is_scatter(c: &str) -> bool {
    let u = c.trim_start_matches(crate::sample::COMP_PREFIX).to_ascii_uppercase();
    u.starts_with("FSC") || u.starts_with("SSC") || u.starts_with("FS ") || u.starts_with("SS ")
}

fn scatter_kind(c: &str) -> (String, String) {
    // ("FSC", "A") from FSC-A, FSC-H, FSC-W
    let u = c.to_ascii_uppercase();
    let base = u.get(..3).unwrap_or("").to_string();
    let suffix = u.rsplit(['-', ' ']).next().unwrap_or("").to_string();
    (base, suffix)
}

fn is_viability(word: &str) -> bool {
    let w = word.to_ascii_lowercase().replace([' ', '_'], "");
    ["live", "dead", "viab", "zombie", "7aad", "7-aad", "dapi", "sytox", "fvs", "l/d", "livedead", "propidium", "eflour780", "efluor780"].iter().any(|k| w.contains(k)) || w == "pi" || w == "ld"
}

impl Session {
    /// The suggested name for `shape` drawn in window `id` (unique among the population's children), or `None`
    /// when nothing about it says what it holds.
    pub fn suggest_name(&mut self, id: u64, shape: &Shape) -> Option<String> {
        let w = self.window(id)?.clone();
        let (xc, yc) = (w.x_chan.clone(), w.y_chan.clone());
        // the extent of the shape on each axis, in display space; Interval leaves y unbounded
        let (xr, yr) = match shape {
            Shape::Rect { x0, x1, y0, y1 } => ((x0.min(*x1), x0.max(*x1)), Some((y0.min(*y1), y0.max(*y1)))),
            Shape::Ellipse { cx, cy, rx, ry } => ((cx - rx.abs(), cx + rx.abs()), Some((cy - ry.abs(), cy + ry.abs()))),
            Shape::Interval { x0, x1 } => ((x0.min(*x1), x0.max(*x1)), None),
            Shape::Polygon(p) if !p.is_empty() => {
                let fx = p.iter().map(|q| q.0);
                let fy = p.iter().map(|q| q.1);
                ((fx.clone().fold(f64::INFINITY, f64::min), fx.fold(f64::NEG_INFINITY, f64::max)), Some((fy.clone().fold(f64::INFINITY, f64::min), fy.fold(f64::NEG_INFINITY, f64::max))))
            }
            _ => return None,
        };
        let y_used = yr.is_some() && !matches!(shape, Shape::Interval { .. });
        let name = if y_used && is_scatter(&xc) && is_scatter(&yc) {
            let ((bx, sx), (by, sy)) = (scatter_kind(&xc), scatter_kind(&yc));
            if bx == by && sx != sy { "Singlets".to_string() } else { "Cells".to_string() }
        } else {
            let pts = self.window_points(id).ok()?;
            let side = |vals: Vec<f64>, (a, b): (f64, f64)| -> Option<bool> {
                let v: Vec<f64> = vals.into_iter().filter(|v| v.is_finite()).collect();
                if v.len() < 10 {
                    return None;
                }
                let (lo, hi) = (sf_core::stats::percentile(&v, 1.0), sf_core::stats::percentile(&v, 99.0));
                let span = hi - lo;
                if !(span > 0.0) {
                    return None;
                }
                let (ca, cb) = (a.max(lo), b.min(hi));
                if cb - ca >= 0.8 * span {
                    return None; // the gate takes nearly the whole axis: it says nothing about this marker
                }
                Some((a + b) / 2.0 > lo + span / 2.0)
            };
            let mut words: Vec<String> = Vec::new();
            let mut live: Option<String> = None;
            let mut axes = vec![(xc.clone(), pts.iter().map(|p| p.0).collect::<Vec<_>>(), xr)];
            if let (true, Some(yr)) = (y_used, yr) {
                axes.push((yc.clone(), pts.iter().map(|p| p.1).collect(), yr));
            }
            for (chan, vals, range) in axes {
                if chan.eq_ignore_ascii_case("Time") {
                    live = live.or(Some("Time OK".into()));
                    continue;
                }
                if is_scatter(&chan) {
                    continue;
                }
                let word = self.gate_word(&chan);
                let Some(high) = side(vals, range) else { continue };
                if is_viability(&word) || is_viability(&chan) {
                    live = Some(if high { "Dead" } else { "Live" }.to_string());
                } else {
                    words.push(format!("{word}{}", if high { "+" } else { "-" }));
                }
            }
            match (live, words.is_empty()) {
                (Some(l), true) => l,
                (Some(l), false) => format!("{l} {}", words.join(" ")),
                (None, false) => words.join(" "),
                (None, true) => return None,
            }
        };
        Some(self.unique_child_name(w.sample, w.node, &name))
    }

    /// `name`, or `name (2)`, `name (3)`, ... when a child of `parent` already has it.
    pub fn unique_child_name(&self, sample: usize, parent: NodeId, name: &str) -> String {
        let t = &self.states[sample].tree;
        let taken: Vec<String> = t.children(parent).map(|c| c.iter().filter_map(|&k| t.name(k).ok().map(str::to_string)).collect()).unwrap_or_default();
        if !taken.iter().any(|t| t == name) {
            return name.to_string();
        }
        (2..).map(|i| format!("{name} ({i})")).find(|n| !taken.contains(n)).unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sample::LoadedSample;
    use sf_gating::GateTree;

    #[test]
    fn drawn_gates_are_named_from_their_axes_and_side() {
        // FSC-A, FSC-H, SSC-A, CD4 (PE-A), CD8 (FITC-A), viability (APC-A): half the events high on each marker
        let n = 400;
        let ev: Vec<f32> = (0..n).flat_map(|i| {
            let hi = |k: usize| if (i >> k) & 1 == 1 { 20_000.0f32 } else { 50.0 };
            [50_000.0 + (i % 50) as f32 * 100.0, 40_000.0 + (i % 50) as f32 * 80.0, 20_000.0 + (i % 30) as f32 * 300.0, hi(0), hi(1), hi(2)]
        }).collect();
        let mut s = LoadedSample::synthetic("n.fcs", &["FSC-A", "FSC-H", "SSC-A", "PE-A", "FITC-A", "APC-A"], vec![262_144.0; 6], ev);
        s.labels = vec![String::new(), String::new(), String::new(), "CD4".into(), "CD8".into(), "Zombie NIR".into()];
        let mut ses = Session::new();
        ses.add_sample(s);
        let id = ses.open_population(0, GateTree::ROOT).unwrap();
        let set_axes = |ses: &mut Session, x: &str, y: &str| {
            let w = ses.window_mut(id).unwrap();
            w.x_chan = x.into();
            w.y_chan = y.into();
            let (xs, ys) = (crate::session::default_scale(x, 262_144.0), crate::session::default_scale(y, 262_144.0));
            w.x_scale = xs;
            w.y_scale = ys;
        };
        let pts = |ses: &mut Session| ses.window_points(id).unwrap();
        let span = |v: Vec<f64>| (sf_core::stats::percentile(&v, 1.0), sf_core::stats::percentile(&v, 99.0));
        set_axes(&mut ses, "FSC-A", "FSC-H");
        assert_eq!(ses.suggest_name(id, &Shape::Rect { x0: 0.0, x1: 1e9, y0: 0.0, y1: 1e9 }).as_deref(), Some("Singlets"));
        set_axes(&mut ses, "FSC-A", "SSC-A");
        assert_eq!(ses.suggest_name(id, &Shape::Ellipse { cx: 1.0, cy: 1.0, rx: 1.0, ry: 1.0 }).as_deref(), Some("Cells"));
        // CD4 vs CD8: the upper-left box is CD4- CD8+, a box over the whole CD8 axis names only CD4
        set_axes(&mut ses, "PE-A", "FITC-A");
        let p = pts(&mut ses);
        let ((x0, x1), (y0, y1)) = (span(p.iter().map(|q| q.0).collect()), span(p.iter().map(|q| q.1).collect()));
        let (xm, ym) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
        assert_eq!(ses.suggest_name(id, &Shape::Rect { x0, x1: xm - 0.01, y0: ym + 0.01, y1 }).as_deref(), Some("CD4- CD8+"));
        assert_eq!(ses.suggest_name(id, &Shape::Rect { x0: xm + 0.01, x1, y0, y1 }).as_deref(), Some("CD4+"));
        assert_eq!(ses.suggest_name(id, &Shape::Interval { x0: xm + 0.01, x1 }).as_deref(), Some("CD4+"));
        assert_eq!(ses.suggest_name(id, &Shape::Rect { x0, x1, y0, y1 }), None, "a box over everything says nothing");
        // viability: low side is Live, and a name already taken gets a number
        set_axes(&mut ses, "APC-A", "SSC-A");
        let p = pts(&mut ses);
        let (v0, v1) = span(p.iter().map(|q| q.0).collect());
        let live = Shape::Rect { x0: v0, x1: (v0 + v1) / 2.0 - 0.01, y0: -1e9, y1: 1e9 };
        assert_eq!(ses.suggest_name(id, &live).as_deref(), Some("Live"));
        ses.commit_shape(id, &live, "Live").unwrap();
        assert_eq!(ses.suggest_name(id, &live).as_deref(), Some("Live (2)"));
        assert_eq!(ses.suggest_name(id, &Shape::Rect { x0: (v0 + v1) / 2.0 + 0.01, x1: v1, y0: -1e9, y1: 1e9 }).as_deref(), Some("Dead"));
    }
}
