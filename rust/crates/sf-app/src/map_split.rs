//! A pooled map (t-SNE / UMAP) shown as one panel per group or per sample, on shared axes and with the SAME number
//! of events in every panel, so that a denser region in one panel means a real difference and not a bigger file.
//! Pure functions: which events go in which panel, a panel as pixels, and the whole comparison as a figure.

use crate::density::{bin, render, Range};
use crate::embed::EmbedInput;
use crate::figure::{Align, Figure, Item, Stroke, Text, VAlign};
use crate::session::Session;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SplitBy {
    Off,
    Group,
    Sample,
}

impl SplitBy {
    pub const ALL: [SplitBy; 3] = [SplitBy::Off, SplitBy::Group, SplitBy::Sample];
    pub fn label(self) -> &'static str {
        match self {
            SplitBy::Off => "One map",
            SplitBy::Group => "Split by group",
            SplitBy::Sample => "Split by sample",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MapPanel {
    pub title: String,
    /// Indices into the pooled events, already thinned to the common panel size.
    pub events: Vec<usize>,
    /// How many pooled events this group or sample has in all.
    pub available: usize,
}

/// The panels of a split map. By group: one per sample group that has pooled events, plus "Not in a group" for
/// pooled samples that belong to none (a sample in two groups is in both panels). By sample: one per pooled
/// sample. Every panel is thinned, evenly and without randomness, to the size of the smallest.
pub fn split_panels(session: &Session, input: &EmbedInput, by: SplitBy) -> Vec<MapPanel> {
    let of_samples = |samples: &[usize]| -> Vec<usize> { (0..input.n()).filter(|&i| samples.contains(&input.rows[i].0)).collect() };
    let mut raw: Vec<(String, Vec<usize>)> = match by {
        SplitBy::Off => vec![],
        SplitBy::Sample => input.request.samples.iter().map(|&si| (session.sample(si).name.trim_end_matches(".fcs").to_string(), of_samples(&[si]))).collect(),
        SplitBy::Group => {
            let mut out: Vec<(String, Vec<usize>)> = Vec::new();
            let mut grouped: Vec<usize> = Vec::new();
            for g in &session.groups {
                let members = session.member_indices(&g.name);
                grouped.extend(&members);
                out.push((g.name.clone(), of_samples(&members)));
            }
            let rest: Vec<usize> = input.request.samples.iter().copied().filter(|s| !grouped.contains(s)).collect();
            if !out.is_empty() && !rest.is_empty() {
                out.push(("Not in a group".to_string(), of_samples(&rest)));
            }
            out
        }
    };
    raw.retain(|(_, e)| !e.is_empty());
    let Some(n_min) = raw.iter().map(|(_, e)| e.len()).min() else { return vec![] };
    raw.into_iter()
        .map(|(title, e)| {
            let len = e.len();
            MapPanel { title, events: (0..n_min).map(|k| e[k * len / n_min]).collect(), available: len }
        })
        .collect()
}

/// One panel as `w x h` RGB pixels on white, row 0 at the top. `colours` gives every pooled event its colour;
/// `None` draws the density of the panel's events instead.
pub fn panel_rgb(xy: &[f64], events: &[usize], colours: Option<&[[u8; 3]]>, range: Range, w: usize, h: usize) -> Vec<u8> {
    let mut rgb = vec![255u8; w * h * 3];
    match colours {
        None => {
            let grid = bin(events.iter().map(|&i| (xy[2 * i], xy[2 * i + 1])), range, w, h);
            for (k, p) in render(&grid).iter().enumerate().take(w * h) {
                let a = p[3] as f32 / 255.0;
                for c in 0..3 {
                    rgb[k * 3 + c] = (p[c] as f32 * a + 255.0 * (1.0 - a)).round() as u8;
                }
            }
        }
        Some(cols) => {
            for &i in events {
                let (x, y) = (xy[2 * i], xy[2 * i + 1]);
                if !(x.is_finite() && y.is_finite()) || x < range.x0 || x > range.x1 || y < range.y0 || y > range.y1 {
                    continue;
                }
                let cx = ((((x - range.x0) / (range.x1 - range.x0)) * w as f64) as usize).min(w - 1);
                let cy = h - 1 - ((((y - range.y0) / (range.y1 - range.y0)) * h as f64) as usize).min(h - 1);
                for (dx, dy) in [(0usize, 0usize), (1, 0), (0, 1), (1, 1)] {
                    let k = ((cy + dy).min(h - 1) * w + (cx + dx).min(w - 1)) * 3;
                    rgb[k..k + 3].copy_from_slice(&cols[i]);
                }
            }
        }
    }
    rgb
}

/// Full colour at this log2 fold change (4 times more events in one panel).
pub const DIFF_FULL_LOG2: f64 = 2.0;
/// Smoothed events (A + B) a cell needs before its colour counts in full; sparser cells fade towards white.
const DIFF_EVIDENCE: f64 = 4.0;
/// Pseudocount (smoothed events) added to both panels before the ratio, so an empty cell is not "infinitely" different.
const DIFF_PSEUDO: f64 = 0.5;

/// Where panel A has more events than panel B (red) or fewer (blue), cell by cell, on white where they are
/// alike. Both panels hold the same number of events, so the difference is one of distribution. Counts are taken
/// on a grid of 2-pixel cells and lightly smoothed over the neighbouring cells.
///
/// The colour is the LOG fold change log2((A + ½) / (B + ½)), full at [`DIFF_FULL_LOG2`] (4×) on a fixed scale, so
/// panels and maps can be compared. A raw count difference was dominated by counting noise: in a dense island
/// 1,000 against 1,030 events differ by 30, more than a real 3-fold change in a sparse population, and every dense
/// island speckled red and blue. On the log scale that noise is near white and real shifts show wherever they are;
/// cells with few events fade (a stray event is not a region).
pub fn difference_rgb(xy: &[f64], a: &[usize], b: &[usize], range: Range, w: usize, h: usize) -> Vec<u8> {
    let (gw, gh) = ((w / 2).max(1), (h / 2).max(1));
    let count = |ev: &[usize]| -> Vec<f64> {
        let mut g = vec![0.0f64; gw * gh];
        for &i in ev {
            let (x, y) = (xy[2 * i], xy[2 * i + 1]);
            if !(x.is_finite() && y.is_finite()) || x < range.x0 || x > range.x1 || y < range.y0 || y > range.y1 {
                continue;
            }
            let cx = ((((x - range.x0) / (range.x1 - range.x0)) * gw as f64) as usize).min(gw - 1);
            let cy = gh - 1 - ((((y - range.y0) / (range.y1 - range.y0)) * gh as f64) as usize).min(gh - 1);
            g[cy * gw + cx] += 1.0;
        }
        // 3 x 3 binomial smoothing (centre 4, sides 2, corners 1, over 16). Cells beyond the edge count as empty:
        // averaging over only the cells that exist would make the border brighter than the peak next to it.
        (0..gw * gh)
            .map(|k| {
                let (cx, cy) = (k % gw, k / gw);
                let mut s = 0.0;
                for yy in cy.saturating_sub(1)..=(cy + 1).min(gh - 1) {
                    for xx in cx.saturating_sub(1)..=(cx + 1).min(gw - 1) {
                        let wgt = if xx == cx && yy == cy { 4.0 } else if xx == cx || yy == cy { 2.0 } else { 1.0 };
                        s += wgt * g[yy * gw + xx];
                    }
                }
                s / 16.0
            })
            .collect()
    };
    let (ga, gb) = (count(a), count(b));
    // signed strength in -1..1: the log2 fold change on its fixed scale, faded where the cell holds few events
    let diff: Vec<f64> = ga
        .iter()
        .zip(&gb)
        .map(|(&p, &q)| {
            if p <= 0.0 && q <= 0.0 {
                return 0.0;
            }
            let lfc = ((p + DIFF_PSEUDO) / (q + DIFF_PSEUDO)).log2();
            (lfc / DIFF_FULL_LOG2).clamp(-1.0, 1.0) * ((p + q) / DIFF_EVIDENCE).min(1.0)
        })
        .collect();
    let mut rgb = vec![255u8; w * h * 3];
    let top = 1.0;
    for py in 0..h {
        for px in 0..w {
            let v = (diff[(py * gh / h).min(gh - 1) * gw + (px * gw / w).min(gw - 1)] / top).clamp(-1.0, 1.0);
            let fade = (255.0 * (1.0 - v.abs())).round() as u8;
            let k = (py * w + px) * 3;
            // red where A has more, blue where B has more
            let c = if v >= 0.0 { [255, fade, fade] } else { [fade, fade, 255] };
            rgb[k..k + 3].copy_from_slice(&c);
        }
    }
    rgb
}

/// The comparison as a figure for PDF / SVG / PNG: a title, then the panels in rows of `cols`, each with its name
/// and event count. `images[k]` is panel `k` as `px x px` RGB.
pub fn split_figure(title: &str, note: &str, panels: &[MapPanel], images: &[Vec<u8>], px: usize, cols: usize) -> Figure {
    let (side, gap, head, label) = (190.0_f32, 14.0_f32, 44.0_f32, 16.0_f32);
    let cols = cols.clamp(1, panels.len().max(1));
    let rows = panels.len().div_ceil(cols);
    let mut fig = Figure::new(gap + cols as f32 * (side + gap), head + rows as f32 * (side + label + gap));
    let ink = [40, 40, 40, 255];
    fig.push(Item::Text(Text::new(gap, 18.0, title, 11.0).align(Align::Left, VAlign::Middle).bold().color(ink)));
    fig.push(Item::Text(Text::new(gap, 33.0, note, 7.5).align(Align::Left, VAlign::Middle).color([110, 110, 110, 255])));
    for (k, (p, img)) in panels.iter().zip(images).enumerate() {
        let (x, y) = (gap + (k % cols) as f32 * (side + gap), head + (k / cols) as f32 * (side + label + gap));
        fig.push(Item::Text(Text::new(x, y + label / 2.0, if p.events.is_empty() { p.title.clone() } else { format!("{} ({} events)", p.title, p.events.len()) }, 8.0).align(Align::Left, VAlign::Middle).color(ink)));
        fig.push(Item::Image { x, y: y + label, w: side, h: side, px_w: px as u32, px_h: px as u32, rgb: img.clone() });
        fig.push(Item::Rect { x, y: y + label, w: side, h: side, fill: None, stroke: Some(Stroke::new([150, 150, 150, 255], 0.6)) });
    }
    fig
}

#[cfg(test)]
mod tests {
    use super::*;

    const R: Range = Range { x0: 0.0, x1: 10.0, y0: 0.0, y1: 10.0 };

    fn px(img: &[u8], w: usize, x: usize, y: usize) -> [u8; 3] {
        let k = (y * w + x) * 3;
        [img[k], img[k + 1], img[k + 2]]
    }

    #[test]
    fn a_point_like_difference_stays_sharp() {
        // 50 events of A at one spot, none of B there; B's 50 events far away
        let mut xy = vec![5.0, 5.0].repeat(50);
        xy.extend([1.0, 1.0].repeat(50));
        let (a, b): (Vec<usize>, Vec<usize>) = ((0..50).collect(), (50..100).collect());
        let w = 200;
        let img = difference_rgb(&xy, &a, &b, R, w, w);
        // the red spot is centred on (100, 99) and is at most 6 pixels across (2-pixel cells + one ring of smoothing)
        let red: Vec<usize> = (0..w).filter(|&x| px(&img, w, x, 99) != [255, 255, 255]).collect();
        assert!(!red.is_empty() && red.len() <= 6, "{red:?}");
        assert_eq!(px(&img, w, 100, 99)[0], 255);
        assert!(px(&img, w, 100, 99)[1] < 60, "full red at the spot: {:?}", px(&img, w, 100, 99));
    }

    #[test]
    fn one_hot_spot_does_not_wash_out_the_rest() {
        // A: 400 events piled on one spot and small groups of 5 at 60 other places; B: 700 events far away in a line
        let mut xy = vec![2.0, 8.0].repeat(400);
        for k in 0..60 {
            xy.extend([3.0 + 6.0 * (k as f64 / 60.0), 3.0 + 4.0 * ((k * 7 % 60) as f64 / 60.0)].repeat(5));
        }
        for k in 0..700 {
            xy.extend([0.5 + 9.0 * (k as f64 / 700.0), 0.5]);
        }
        let a: Vec<usize> = (0..700).collect();
        let b: Vec<usize> = (700..1400).collect();
        let w = 200;
        let img = difference_rgb(&xy, &a, &b, R, w, w);
        // a small group of A elsewhere still shows strongly next to the 400-event hot spot (fixed log scale)
        let (x, y) = ((3.0f64 / 10.0 * w as f64) as usize, w - 1 - (3.0f64 / 10.0 * w as f64) as usize);
        let c = px(&img, w, x, y);
        assert!(c[0] == 255 && c[1] <= 200, "a small group of A events is visible: {c:?}");
    }

    #[test]
    fn counting_noise_in_a_dense_island_stays_near_white() {
        // the same dense island in both panels, 1,000 vs 1,060 events (6 % more: counting noise, not a shift), and a
        // sparse population present only in A (30 events)
        let mut xy = vec![5.0, 5.0].repeat(1000 + 1060);
        xy.extend([2.0, 2.0].repeat(30));
        let a: Vec<usize> = (0..1000).chain(2060..2090).collect();
        let b: Vec<usize> = (1000..2060).collect();
        let w = 200;
        let img = difference_rgb(&xy, &a, &b, R, w, w);
        let island = px(&img, w, 100, 99);
        assert!(island.iter().all(|&c| c >= 235), "the dense island is near white: {island:?}");
        let sparse = px(&img, w, 40, w - 1 - 40);
        assert!(sparse[0] == 255 && sparse[1] < 60, "the population only A has is full red: {sparse:?}");
    }
}
