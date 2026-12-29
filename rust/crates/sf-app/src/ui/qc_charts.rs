//! The QC screen's own small charts: a file's flow rate in one line, the Levey-Jennings chart, a bead's peaks on its
//! channel's curve, and the detection limits on one line.

use super::assistant_beadqc::LjReport;
use super::assistant_ep17::{pct, LimitsReport};
use super::assistant_tools::fmt_val;
use super::glance::{draw_shapes, Shape};
use super::theme;
use eframe::egui::{self, Align2, FontId, Pos2, Rect, Sense, Stroke, Vec2};
use sf_core::scale::ScaleSpec;
use std::rc::Rc;

/// The names' column left of the charts.
const LEFT: f32 = 118.0;

/// A file's events per slice over its run.
pub(super) fn rate_line(ui: &mut egui::Ui, w: f32, rate: Option<&Vec<f32>>) {
    let (r, _) = ui.allocate_exact_size(Vec2::new(w, 16.0), Sense::hover());
    let Some(v) = rate.filter(|v| v.len() > 1) else { return };
    let pts = v.iter().enumerate().map(|(i, y)| Pos2::new(r.left() + i as f32 / (v.len() - 1) as f32 * r.width(), r.bottom() - 1.0 - y * (r.height() - 3.0))).collect();
    ui.painter().add(egui::Shape::line(pts, Stroke::new(1.0_f32, theme::muted())));
}

/// The Levey-Jennings chart: a row per channel, a column per run, each run at its z between the 1, 2 and 3 SD lines.
/// Pointing at a run names it on every channel; a click returns it.
pub(super) fn levey_jennings(ui: &mut egui::Ui, rep: &LjReport, names: &[String], baseline: usize) -> Option<usize> {
    let rows: Vec<_> = rep.channels.iter().filter(|c| c.sd > 0.0 && c.z.len() == names.len()).collect();
    let n = names.len();
    if rows.is_empty() || n == 0 {
        return None;
    }
    let (row, gap) = (66.0, 10.0);
    let (area, r) = ui.allocate_exact_size(Vec2::new(ui.available_width(), rows.len() as f32 * (row + gap) + 18.0), Sense::click());
    super::picture::here(ui, "qc chart 1", "QC", area);
    let plot = Rect::from_min_max(Pos2::new(area.left() + LEFT, area.top()), Pos2::new(area.right() - 8.0, area.bottom() - 18.0));
    let col = (plot.width() / n as f32).min(120.0);
    let x = |i: usize| plot.left() + (i as f32 + 0.5) * col;
    let right = plot.left() + col * n as f32;
    let over = r.hover_pos().filter(|p| p.x >= plot.left() && p.x < right).map(|p| (((p.x - plot.left()) / col) as usize).min(n - 1));
    let p = ui.painter().clone();
    let (font, small) = (FontId::proportional(12.0), FontId::proportional(10.0));
    if let Some(i) = over {
        p.rect_filled(Rect::from_min_max(Pos2::new(x(i) - col / 2.0, plot.top()), Pos2::new(x(i) + col / 2.0, plot.bottom())), 0.0, theme::hover());
    }
    for (k, c) in rows.iter().enumerate() {
        let top = plot.top() + k as f32 * (row + gap);
        let mid = top + row / 2.0;
        // beyond 4 SD a run sits at the edge, and its number says how far it is
        let y = |z: f64| mid - (z.clamp(-4.0, 4.0) / 4.0) as f32 * (row / 2.0 - 3.0);
        p.text(Pos2::new(area.left(), top + 2.0), Align2::LEFT_TOP, theme::elide_middle(ui, &c.label, &font, LEFT - 40.0), font.clone(), theme::text());
        p.text(Pos2::new(area.left(), top + 18.0), Align2::LEFT_TOP, format!("target {}", fmt_val(c.mean)), small.clone(), theme::muted());
        for s in [-3.0, -2.0, -1.0, 0.0, 1.0, 2.0, 3.0_f64] {
            let line = Stroke::new(1.0_f32, if s.abs() == 3.0 { theme::warn().gamma_multiply(0.6) } else { theme::line() });
            let ends = [Pos2::new(plot.left(), y(s)), Pos2::new(right, y(s))];
            if s == 0.0 || s.abs() == 3.0 {
                p.line_segment(ends, line);
            } else {
                p.extend(egui::Shape::dashed_line(&ends, line, 3.0, 3.0));
            }
            if s.abs() == 3.0 {
                p.text(Pos2::new(plot.left() - 4.0, y(s)), Align2::RIGHT_CENTER, format!("{s:+.0} SD"), small.clone(), theme::muted());
            }
        }
        if baseline < n {
            let b = plot.left() + baseline as f32 * col;
            p.line_segment([Pos2::new(b, top), Pos2::new(b, top + row)], Stroke::new(1.0_f32, theme::muted()));
        }
        let pts: Vec<Pos2> = c.z.iter().enumerate().map(|(i, z)| Pos2::new(x(i), y(*z))).collect();
        p.add(egui::Shape::line(pts.clone(), Stroke::new(1.2_f32, theme::plot_ink_soft())));
        for (i, q) in pts.iter().enumerate() {
            let reject = sf_core::beadqc::rejects(&c.rules[i]);
            if reject {
                // a rejected run is a cross, told apart without its colour
                let s = Stroke::new(2.0_f32, theme::warn());
                p.line_segment([*q + Vec2::new(-4.0, -4.0), *q + Vec2::new(4.0, 4.0)], s);
                p.line_segment([*q + Vec2::new(-4.0, 4.0), *q + Vec2::new(4.0, -4.0)], s);
            } else if c.rules[i].is_empty() {
                p.circle_filled(*q, 3.0, theme::plot_ink());
            } else {
                p.circle_stroke(*q, 3.5, Stroke::new(1.5_f32, theme::warn()));
            }
        }
    }
    if let Some(i) = over {
        egui::show_tooltip_at_pointer(ui.ctx(), ui.layer_id(), egui::Id::new("lj_run"), |ui| {
            ui.label(egui::RichText::new(&names[i]).strong());
            for c in &rows {
                let rules = if c.rules[i].is_empty() { String::new() } else { format!(" · {}", c.rules[i].join(", ")) };
                ui.label(format!("{}: {} (z {:+.1}{rules})", c.label, fmt_val(c.vals[i]), c.z[i]));
            }
            theme::caption(ui, "Click to look at this run.");
        });
    }
    // the runs' names where they fit, else the first and the last
    for i in 0..n {
        if col >= 60.0 || i == 0 || i + 1 == n {
            let room = if col >= 60.0 { col - 6.0 } else { (right - plot.left()) / 2.0 - 6.0 };
            let (a, at) = if col >= 60.0 { (Align2::CENTER_TOP, x(i)) } else if i == 0 { (Align2::LEFT_TOP, plot.left()) } else { (Align2::RIGHT_TOP, right) };
            p.text(Pos2::new(at, plot.bottom() + 1.0), a, theme::elide_middle(ui, &names[i], &small, room), small.clone(), theme::muted());
        }
    }
    theme::caption(ui, "Dashed: 1 and 2 SD. ○ a warning, ✕ a rejected run.");
    over.filter(|_| r.clicked())
}

/// A bead's channel with a mark at each peak found: whether the peaks found are the peaks one sees.
pub(super) fn bead_peaks(ui: &mut egui::Ui, label: &str, shape: &[Rc<Shape>], scale: &ScaleSpec, peaks: &[sf_core::beadqc::BeadPeak]) {
    let (area, r) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 46.0), Sense::hover());
    super::picture::here(ui, "qc chart 2", "QC", area);
    let plot = Rect::from_min_max(Pos2::new(area.left() + LEFT, area.top() + 6.0), Pos2::new(area.right() - 8.0, area.bottom() - 6.0));
    let font = FontId::proportional(12.0);
    ui.painter().text(Pos2::new(area.left(), plot.center().y), Align2::LEFT_CENTER, theme::elide_middle(ui, label, &font, LEFT - 8.0), font.clone(), theme::text());
    draw_shapes(ui.painter(), plot, shape, theme::plot_ink());
    let (Some(s), Ok(t)) = (shape.first(), scale.build()) else { return };
    let (lo, hi) = s.ends();
    if !(hi > lo) {
        return;
    }
    let mut near: Option<(f32, usize)> = None;
    for (i, k) in peaks.iter().enumerate() {
        let x = plot.left() + ((t.forward(k.median) - lo) / (hi - lo)) as f32 * plot.width();
        if x < plot.left() || x > plot.right() {
            continue;
        }
        ui.painter().line_segment([Pos2::new(x, plot.top() - 3.0), Pos2::new(x, plot.bottom())], Stroke::new(1.0_f32, theme::accent()));
        if let Some(d) = r.hover_pos().map(|p| (p.x - x).abs()).filter(|d| *d < 14.0 && near.map_or(true, |n| *d < n.0)) {
            near = Some((d, i));
        }
    }
    if let Some((_, i)) = near {
        let k = &peaks[i];
        r.on_hover_text_at_pointer(format!("Peak {} of {}: median {}, robust CV {:.1}%, {} events", i + 1, peaks.len(), fmt_val(k.median), 100.0 * k.rcv, k.n));
    }
}

/// Blanks, low-level replicates and the three limits on one line of % of parent, with what each stretch means.
pub(super) fn limits_line(ui: &mut egui::Ui, rep: &LimitsReport) {
    let l = &rep.limits;
    let low: Vec<f64> = rep.low.iter().flatten().copied().collect();
    let top = rep.blanks.iter().chain(&low).copied().chain([l.lob]).chain(l.lod).chain(l.loq).filter(|v| v.is_finite()).fold(0.0, f64::max) * 1.12;
    if !(top > 0.0) {
        return;
    }
    let (area, r) = ui.allocate_exact_size(Vec2::new(ui.available_width().min(820.0), 84.0), Sense::hover());
    super::picture::here(ui, "qc chart 3", "QC", area);
    let (left, right, y) = (area.left() + 8.0, area.right() - 8.0, area.top() + 46.0);
    let x = |v: f64| left + (v / top) as f32 * (right - left);
    let p = ui.painter();
    let small = FontId::proportional(10.5);
    p.line_segment([Pos2::new(left, y), Pos2::new(right, y)], Stroke::new(1.0_f32, theme::plot_axis()));
    // the names step down when two limits lie close together
    let mut marks: Vec<(&str, f64)> = [("LoB", Some(l.lob)), ("LoD", l.lod), ("LoQ", l.loq)].into_iter().filter_map(|(n, v)| v.map(|v| (n, v))).collect();
    marks.sort_by(|a, b| a.1.total_cmp(&b.1));
    let mut last = [f32::NEG_INFINITY; 3];
    for (n, v) in &marks {
        let text = format!("{n} {}", pct(*v));
        let w = ui.fonts(|f| f.layout_no_wrap(text.clone(), small.clone(), theme::text()).size().x);
        let at = (x(*v) - w / 2.0).clamp(left, right - w);
        let k = (0..3).find(|&k| at > last[k] + 6.0).unwrap_or(2);
        last[k] = at + w;
        let ty = area.top() + 26.0 - 12.0 * k as f32;
        p.text(Pos2::new(at, ty), Align2::LEFT_TOP, text, small.clone(), theme::text());
        p.line_segment([Pos2::new(x(*v), ty + 12.0), Pos2::new(x(*v), y + 6.0)], Stroke::new(1.5_f32, theme::accent()));
    }
    for v in rep.blanks.iter().filter(|v| v.is_finite()) {
        p.circle_stroke(Pos2::new(x(*v), y), 4.0, Stroke::new(1.5_f32, theme::plot_ink()));
    }
    for v in low.iter().filter(|v| v.is_finite()) {
        p.circle_filled(Pos2::new(x(*v), y), 4.0, theme::plot_ink());
    }
    p.text(Pos2::new(left, y + 12.0), Align2::LEFT_TOP, "○ blank   ● low level   % of parent", small.clone(), theme::muted());
    if let Some(q) = r.hover_pos() {
        let v = (((q.x - left) / (right - left)).clamp(0.0, 1.0)) as f64 * top;
        let means = if v < l.lob {
            "not detected"
        } else if l.lod.is_some_and(|d| v < d) {
            "detected, below the limit of detection"
        } else if l.loq.is_some_and(|d| v < d) {
            "detected, not quantifiable"
        } else if l.loq.is_some() {
            "can be reported as a number"
        } else {
            "above the blanks"
        };
        r.on_hover_text_at_pointer(format!("A sample with {}: {means}", pct(v)));
    }
}
