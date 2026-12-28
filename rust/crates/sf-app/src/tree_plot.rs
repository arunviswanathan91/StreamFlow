//! Populations as a tree on paper: a circle each, its area the number of cells (the rarest drawn just large enough to
//! be seen), joined to the ones it is most like, and
//! coloured by one number of each, named under the scale, on request.

use crate::figure::{Align, Figure, Item, Stroke, Text, VAlign, BLACK};
use crate::plate::viridis;

pub struct Node {
    pub name: String,
    pub cells: usize,
    pub value: Option<f64>,
}

/// Radius of the largest circle, and the least a circle is drawn with (reached at about half a percent of the largest).
const LARGEST: f64 = 22.0;
const SEEN: f64 = 1.5;

fn circle(cells: usize, most: f64) -> f64 {
    (LARGEST * (cells as f64 / most).sqrt()).max(SEEN)
}

pub fn figure(nodes: &[Node], links: &[(usize, usize, f64)], at: &[(f64, f64)], color: Option<&str>) -> Figure {
    const UNIT: f64 = 62.0;
    let most = nodes.iter().map(|n| n.cells).max().unwrap_or(1).max(1) as f64;
    let radius = |n: &Node| circle(n.cells, most) as f32;
    let label = |n: &Node| crate::figure::text_width(&n.name, 8.0, false);
    let span = |f: &dyn Fn(usize) -> (f64, f64)| (0..nodes.len()).map(f).fold((f64::INFINITY, f64::NEG_INFINITY), |a, b| (a.0.min(b.0), a.1.max(b.1)));
    let half = |i: usize| f64::from(radius(&nodes[i]).max(label(&nodes[i]) / 2.0));
    let (x0, x1) = span(&|i| (at[i].0 * UNIT - half(i), at[i].0 * UNIT + half(i)));
    let (y0, y1) = span(&|i| (at[i].1 * UNIT - f64::from(radius(&nodes[i])), at[i].1 * UNIT + f64::from(radius(&nodes[i])) + 14.0));
    let foot = if color.is_some() { 48.0 } else { 14.0 };
    let (w, h) = (((x1 - x0) as f32 + 28.0).max(230.0), (y1 - y0) as f32 + 14.0 + foot);
    let left = (w - (x1 - x0) as f32) / 2.0;
    let place = |i: usize| (left + (at[i].0 * UNIT - x0) as f32, 14.0 + (at[i].1 * UNIT - y0) as f32);
    let mut fig = Figure::new(w, h);
    fig.push(Item::Rect { x: 0.0, y: 0.0, w, h, fill: Some([255, 255, 255, 255]), stroke: None });
    for l in links {
        fig.push(Item::Line { a: place(l.0), b: place(l.1), stroke: Stroke::new([120, 120, 120, 255], 1.4) });
    }
    let (lo, hi) = nodes.iter().filter_map(|n| n.value).fold((f64::INFINITY, f64::NEG_INFINITY), |a, v| (a.0.min(v), a.1.max(v)));
    let paint = |v: Option<f64>| v.map_or([214, 220, 228, 255], |v| {
        let c = viridis(if hi > lo { (v - lo) / (hi - lo) } else { 0.5 });
        [c[0], c[1], c[2], 255]
    });
    for (i, n) in nodes.iter().enumerate() {
        let ((cx, cy), r) = (place(i), radius(n));
        let pts = (0..40).map(|t| t as f32 * std::f32::consts::TAU / 40.0).map(|a| (cx + r * a.cos(), cy + r * a.sin())).collect();
        fig.push(Item::Poly { pts, closed: true, fill: Some(paint(n.value)), stroke: Some(Stroke::new(BLACK, 0.8)) });
    }
    // names last, on a white ground, so no link runs through one
    for (i, n) in nodes.iter().enumerate() {
        let (cx, cy) = place(i);
        let (tw, y) = (label(n), cy + radius(n) + 2.0);
        fig.push(Item::Rect { x: cx - tw / 2.0 - 1.0, y, w: tw + 2.0, h: 10.0, fill: Some([255, 255, 255, 220]), stroke: None });
        fig.push(Item::Text(Text::new(cx, y, n.name.clone(), 8.0).align(Align::Center, VAlign::Top)));
    }
    if let Some(name) = color {
        let (bw, bx, by) = (150.0, w / 2.0 - 75.0, h - 26.0);
        fig.push(Item::Text(Text::new(w / 2.0, by - 3.0, name, 8.0).align(Align::Center, VAlign::Bottom)));
        for i in 0..50 {
            let c = viridis(i as f64 / 49.0);
            fig.push(Item::Rect { x: bx + bw * i as f32 / 50.0, y: by, w: bw / 50.0 + 0.3, h: 8.0, fill: Some([c[0], c[1], c[2], 255]), stroke: None });
        }
        fig.push(Item::Text(Text::new(bx, by + 10.0, "lowest", 7.5).align(Align::Left, VAlign::Top)));
        fig.push(Item::Text(Text::new(bx + bw, by + 10.0, "highest", 7.5).align(Align::Right, VAlign::Top)));
    }
    fig
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_circles_area_is_its_share_of_the_cells() {
        for share in [0.01, 0.1, 0.5, 1.0] {
            let r = circle((share * 1e5) as usize, 1e5) / circle(100_000, 1e5);
            assert!((r * r - share).abs() < 1e-9, "{share}: {}", r * r);
        }
        assert_eq!(circle(1, 1e6), SEEN);
    }
}
