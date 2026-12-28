//! One measurement against another, a point per sample (or per channel), with its straight line: the frame, ticks and
//! type of [`crate::summary_plot`].

use crate::figure::{Align, Figure, Item, Stroke, Text, VAlign, BLACK};
use crate::summary_plot::{nice_ticks, COLOURS};

pub struct Relation {
    pub title: String,
    pub note: String,
    pub x_label: String,
    pub y_label: String,
    /// Name, x, y.
    pub points: Vec<(String, f64, f64)>,
    /// Slope and intercept.
    pub line: (f64, f64),
}

fn tick(v: f64) -> String {
    let a = v.abs();
    if a >= 10_000.0 {
        format!("{:.0}k", v / 1000.0)
    } else if v == v.round() || a >= 100.0 {
        format!("{v:.0}")
    } else {
        format!("{v:.2}")
    }
}

pub fn figure(r: &Relation) -> Figure {
    let (left, top, side) = (62.0_f32, 48.0_f32, 260.0_f32);
    let wide = crate::figure::text_width(&r.title, 10.0, true).max(crate::figure::text_width(&r.note, 8.0, false));
    let (w, h) = ((left + side).max(left + wide) + 18.0, top + side + 46.0);
    let mut fig = Figure::new(w, h);
    fig.push(Item::Rect { x: 0.0, y: 0.0, w, h, fill: Some([255, 255, 255, 255]), stroke: None });
    fig.push(Item::Text(Text::new(left, 18.0, r.title.clone(), 10.0).bold().align(Align::Left, VAlign::Bottom)));
    fig.push(Item::Text(Text::new(left, 32.0, r.note.clone(), 8.0).align(Align::Left, VAlign::Bottom).color([70, 70, 70, 255])));
    let span = |v: Vec<f64>| {
        let (lo, hi) = (v.iter().copied().fold(f64::INFINITY, f64::min), v.iter().copied().fold(f64::NEG_INFINITY, f64::max));
        let pad = ((hi - lo) * 0.07).max(1e-9);
        (lo - pad, hi + pad)
    };
    let (x0, x1) = span(r.points.iter().map(|p| p.1).collect());
    let (y0, y1) = span(r.points.iter().map(|p| p.2).collect());
    let px = |x: f64| left + ((x - x0) / (x1 - x0)) as f32 * side;
    let py = |y: f64| top + side - ((y - y0) / (y1 - y0)) as f32 * side;
    fig.push(Item::Rect { x: left, y: top, w: side, h: side, fill: None, stroke: Some(Stroke::new(BLACK, 1.0)) });
    for t in nice_ticks(x0, x1) {
        fig.push(Item::Line { a: (px(t), top + side), b: (px(t), top + side + 4.0), stroke: Stroke::new(BLACK, 0.8) });
        fig.push(Item::Text(Text::new(px(t), top + side + 6.0, tick(t), 8.0).align(Align::Center, VAlign::Top)));
    }
    for t in nice_ticks(y0, y1) {
        fig.push(Item::Line { a: (left - 4.0, py(t)), b: (left, py(t)), stroke: Stroke::new(BLACK, 0.8) });
        fig.push(Item::Text(Text::new(left - 6.0, py(t), tick(t), 8.0).align(Align::Right, VAlign::Middle)));
    }
    fig.push(Item::Text(Text::new(left + side / 2.0, top + side + 26.0, r.x_label.clone(), 9.0).align(Align::Center, VAlign::Top)));
    fig.push(Item::Text(Text::new(16.0, top + side / 2.0, r.y_label.clone(), 9.0).vertical().align(Align::Center, VAlign::Middle)));
    let mut inside = Vec::new();
    let at = |x: f64| r.line.1 + r.line.0 * x;
    inside.push(Item::Line { a: (px(x0), py(at(x0))), b: (px(x1), py(at(x1))), stroke: Stroke::new([90, 90, 90, 255], 1.2) });
    let c = COLOURS[0];
    for p in &r.points {
        let (cx, cy) = (px(p.1), py(p.2));
        let pts = (0..16).map(|t| t as f32 * std::f32::consts::TAU / 16.0).map(|a| (cx + 3.2 * a.cos(), cy + 3.2 * a.sin())).collect();
        inside.push(Item::Poly { pts, closed: true, fill: Some([c[0], c[1], c[2], 255]), stroke: Some(Stroke::new(BLACK, 0.6)) });
    }
    fig.push(Item::Clip { x: left, y: top, w: side, h: side, items: inside });
    fig
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_point_is_drawn_with_its_line_and_names() {
        let f = figure(&Relation { title: "A".into(), note: "r = 1".into(), x_label: "CD4".into(), y_label: "CD8".into(), points: (0..5).map(|i| (format!("s{i}"), i as f64, 2.0 * i as f64 + 1.0)).collect(), line: (2.0, 1.0) });
        let Some(Item::Clip { items, .. }) = f.items.last() else { panic!("the points are clipped to the frame") };
        assert_eq!(items.len(), 6);
        assert!(f.texts().iter().any(|t| t == "CD8") && f.texts().iter().any(|t| t == "r = 1"));
    }
}
