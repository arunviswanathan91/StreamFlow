//! The clusters as one picture to read and to print. A cluster keeps the colour its place in the tree gives it on the
//! map, in the grid and beside the samples. The grid holds the cells themselves: a small histogram for each cluster and
//! marker over all the cells, so a cluster that is half positive looks half positive.
//!
//! The tree is average linkage (UPGMA, Sokal and Michener 1958) on the z-scores of the cluster medians. Every part is a
//! [`Figure`] in screen points, drawn on the screen and exported by the same code.

use crate::figure::{text_width, Align, Figure, Item, Rgba, Stroke, Text, VAlign};

const INK: Rgba = [28, 31, 35, 255];
const SOFT: Rgba = [84, 92, 102, 255];
const RIM: Rgba = [255, 255, 255, 235];
const PICKED: Rgba = [238, 246, 249, 255];
const ACCENT: Rgba = [0, 121, 154, 255];
const BINS: usize = 40;

/// Sizes of the grid, in screen points.
pub const ROW: f32 = 22.0;
pub const HEAD: f32 = 62.0;
const NAMES: f32 = 160.0;
const TREE: f32 = 48.0;
const SHARES: f32 = 124.0;
/// The narrowest a marker's column gets.
const NARROW: f32 = 15.0;
/// The room above a small map for its title.
pub const TITLE: f32 = 18.0;

/// The samples that get a mark of their own shape; with more of them every sample is a small circle.
pub const SHAPES: usize = 6;

/// A joining of the tree: the rows below it in drawing order, how far apart its two halves are, and the halves.
#[derive(Debug, Clone)]
pub struct Node {
    pub rows: Vec<usize>,
    pub height: f64,
    pub kids: Option<Box<(Node, Node)>>,
}

/// Average linkage of the rows by Euclidean distance; the larger branch is drawn first.
pub fn tree(rows: &[Vec<f64>]) -> Option<Node> {
    let mut g: Vec<Node> = (0..rows.len()).map(|i| Node { rows: vec![i], height: 0.0, kids: None }).collect();
    let mut d: Vec<Vec<f64>> = rows.iter().map(|a| rows.iter().map(|b| a.iter().zip(b).map(|(x, y)| (x - y).powi(2)).sum::<f64>().sqrt()).collect()).collect();
    while g.len() > 1 {
        let mut best = (f64::INFINITY, 0, 1);
        for p in 0..g.len() {
            for q in p + 1..g.len() {
                if d[p][q] < best.0 {
                    best = (d[p][q], p, q);
                }
            }
        }
        let (h, p, q) = best;
        let (np, nq) = (g[p].rows.len() as f64, g[q].rows.len() as f64);
        // the mean over all pairs of members, from the means of the two halves
        let joined: Vec<f64> = (0..g.len()).filter(|&k| k != p && k != q).map(|k| (np * d[p][k] + nq * d[q][k]) / (np + nq)).collect();
        for k in [q, p] {
            d.remove(k);
            d.iter_mut().for_each(|r| {
                r.remove(k);
            });
        }
        d.iter_mut().zip(&joined).for_each(|(r, v)| r.push(*v));
        d.push(joined.into_iter().chain([0.0]).collect());
        let b = g.remove(q);
        let a = g.remove(p);
        let (a, b) = if b.rows.len() > a.rows.len() { (b, a) } else { (a, b) };
        g.push(Node { rows: a.rows.iter().chain(&b.rows).copied().collect(), height: h, kids: Some(Box::new((a, b))) });
    }
    g.pop()
}

/// A colour given by lightness, chroma and hue (OKLCH, Ottosson 2020) for the screen.
pub fn oklch(l: f64, c: f64, h: f64) -> [u8; 3] {
    let (a, b) = (c * h.to_radians().cos(), c * h.to_radians().sin());
    let l_ = (l + 0.3963377774 * a + 0.2158037573 * b).powi(3);
    let m_ = (l - 0.1055613458 * a - 0.0638541728 * b).powi(3);
    let s_ = (l - 0.0894841775 * a - 1.2914855480 * b).powi(3);
    let on = |v: f64| (255.0 * if v <= 0.0031308 { 12.92 * v } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }).round().clamp(0.0, 255.0) as u8;
    [on(4.0767416621 * l_ - 3.3077115913 * m_ + 0.2309699292 * s_), on(-1.2684380046 * l_ + 2.6097574011 * m_ - 0.3413193965 * s_), on(-0.0041960863 * l_ - 0.7034186147 * m_ + 1.7076147010 * s_)]
}

/// The colour of a marker's value, 0 to 255: low is a light grey, high a dark blue.
pub fn ramp(v: u8) -> [u8; 3] {
    const S: [[f32; 3]; 4] = [[222.0, 226.0, 230.0], [120.0, 190.0, 205.0], [0.0, 121.0, 154.0], [10.0, 42.0, 84.0]];
    let t = v as f32 / 255.0 * 3.0;
    let p = (t as usize).min(2);
    [0, 1, 2].map(|q| (S[p][q] + (S[p + 1][q] - S[p][q]) * (t - p as f32)).round() as u8)
}

/// Neighbours in the tree share a hue; the hue steps by how far apart they are, light and dark take turns in a family.
fn colours(t: &Node) -> Vec<[u8; 3]> {
    fn gaps(t: &Node, out: &mut Vec<f64>) {
        if let Some(k) = &t.kids {
            gaps(&k.0, out);
            out.push(t.height.powf(2.2));
            gaps(&k.1, out);
        }
    }
    let mut gap = Vec::new();
    gaps(t, &mut gap);
    let all = (gap.iter().sum::<f64>() * 1.09).max(1e-12);
    let mut out = vec![[0; 3]; t.rows.len()];
    let mut s = 0.0;
    for (j, &k) in t.rows.iter().enumerate() {
        if j > 0 {
            s += gap[j - 1];
        }
        out[k] = oklch([0.60, 0.73, 0.50][j % 3], [0.15, 0.125, 0.13][j % 3], 28.0 + 360.0 * s / all);
    }
    out
}

/// What the map is coloured by, and which cluster is shown alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Look {
    pub alone: Option<usize>,
    pub marker: Option<usize>,
}

/// Which part of the picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Part {
    Map,
    Grid,
    Sample(usize),
    Marker(usize),
}

/// What the picture is made from.
pub struct Source<'a> {
    pub names: Vec<String>,
    pub markers: Vec<String>,
    pub samples: Vec<String>,
    /// Cells by markers, on the scale of the clustering.
    pub values: &'a [f64],
    /// The place of each cell on the map, when there is a map.
    pub xy: Option<&'a [f64]>,
    pub labels: &'a [Option<usize>],
    /// The sample of each cell, as an index into `samples`.
    pub sample: Vec<usize>,
    /// The median of each marker in each cluster.
    pub medians: &'a [f64],
}

#[derive(Debug, Clone)]
pub struct ClusterFigure {
    pub names: Vec<String>,
    pub markers: Vec<String>,
    pub samples: Vec<String>,
    /// The clusters and the markers in the order of their trees.
    pub order: Vec<usize>,
    pub marker_order: Vec<usize>,
    pub colours: Vec<[u8; 3]>,
    /// The percentage of each sample's cells in each cluster.
    pub share: Vec<Vec<f64>>,
    pub counts: Vec<usize>,
    pub has_map: bool,
    tree: Node,
    n: usize,
    xy: Vec<[f32; 2]>,
    labels: Vec<Option<usize>>,
    sample: Vec<usize>,
    v: Vec<u8>,
    every: Vec<[f32; BINS]>,
    curves: Vec<Vec<[f32; BINS]>>,
    deep: Vec<Vec<f32>>,
    mix: Vec<u32>,
}

impl ClusterFigure {
    /// `None` when there is nothing to draw, or the parts do not belong together.
    pub fn new(s: Source) -> Option<ClusterFigure> {
        let (k, m, n, ns) = (s.names.len(), s.markers.len(), s.labels.len(), s.samples.len());
        if k == 0 || m == 0 || n == 0 || s.values.len() != n * m || s.medians.len() != k * m || s.sample.len() != n || s.labels.iter().flatten().any(|&l| l >= k) || s.sample.iter().any(|&q| q >= ns) {
            return None;
        }
        // each marker from its 0.5th to its 99.5th percentile, so that a few cells do not press the others together
        let mut v = vec![0u8; n * m];
        for j in 0..m {
            let mut some: Vec<f64> = (0..n).step_by((n / 50_000).max(1)).map(|i| s.values[i * m + j]).filter(|x| x.is_finite()).collect();
            some.sort_unstable_by(f64::total_cmp);
            let at = |q: f64| some.get(((some.len().max(1) - 1) as f64 * q).round() as usize).copied().unwrap_or(0.0);
            let (lo, hi) = (at(0.005), at(0.995));
            for i in 0..n {
                v[i * m + j] = (255.0 * (s.values[i * m + j] - lo) / (hi - lo).max(1e-12)).round().clamp(0.0, 255.0) as u8;
            }
        }
        let mut counts = vec![0; k];
        let mut of = vec![0usize; ns];
        let mut share = vec![vec![0.0; ns]; k];
        let mut every = vec![[0f32; BINS]; m];
        let mut curves = vec![vec![[0f32; BINS]; m]; k];
        for i in 0..n {
            of[s.sample[i]] += 1;
            if let Some(c) = s.labels[i] {
                counts[c] += 1;
                share[c][s.sample[i]] += 1.0;
            }
            for j in 0..m {
                let b = v[i * m + j] as usize * BINS / 256;
                every[j][b] += 1.0;
                if let Some(c) = s.labels[i] {
                    curves[c][j][b] += 1.0;
                }
            }
        }
        share.iter_mut().for_each(|r| r.iter_mut().zip(&of).for_each(|(x, n)| *x *= 100.0 / (*n).max(1) as f64));
        every.iter_mut().chain(curves.iter_mut().flatten()).for_each(smooth);

        let med = |c: usize, j: usize| s.medians[c * m + j];
        let mut z = vec![vec![0.0; m]; k];
        let mut deep = vec![vec![0f32; m]; k];
        for j in 0..m {
            let col: Vec<f64> = (0..k).map(|c| med(c, j)).collect();
            let mean = col.iter().sum::<f64>() / k as f64;
            let sd = (col.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / k as f64).sqrt();
            let (lo, hi) = col.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |a, &x| (a.0.min(x), a.1.max(x)));
            for c in 0..k {
                z[c][j] = (col[c] - mean) / if sd > 0.0 { sd } else { 1.0 };
                deep[c][j] = ((col[c] - lo) / (hi - lo).max(1e-12)) as f32;
            }
        }
        let t = tree(&z)?;
        let across: Vec<Vec<f64>> = (0..m).map(|j| z.iter().map(|r| r[j]).collect()).collect();
        let marker_order = tree(&across)?.rows;

        let map = s.xy.filter(|q| q.len() == 2 * n);
        let mut xy = Vec::new();
        if let Some(q) = map {
            let (mut lo, mut hi) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
            for (i, x) in q.iter().enumerate().filter(|x| x.1.is_finite()) {
                lo[i % 2] = lo[i % 2].min(*x);
                hi[i % 2] = hi[i % 2].max(*x);
            }
            xy = q.chunks_exact(2).map(|p| [0, 1].map(|a| if p[a].is_finite() { ((p[a] - lo[a]) / (hi[a] - lo[a]).max(1e-12)) as f32 } else { f32::NAN })).collect();
        }
        // the cells are drawn in a mixed order, so that no cluster or sample lies over the others
        let mut mix: Vec<u32> = (0..n as u32).collect();
        let mut seed = 7u64;
        for i in (1..n).rev() {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            mix.swap(i, ((seed >> 33) as usize) % (i + 1));
        }
        Some(ClusterFigure {
            colours: colours(&t),
            order: t.rows.clone(),
            marker_order,
            tree: t,
            share,
            counts,
            has_map: map.is_some(),
            n,
            xy,
            labels: s.labels.to_vec(),
            sample: s.sample,
            v,
            every,
            curves,
            deep,
            mix,
            names: s.names,
            markers: s.markers,
            samples: s.samples,
        })
    }

    pub fn cells(&self) -> usize {
        self.n
    }

    /// A cluster that comes nearly only from one sample: that sample.
    pub fn one_sample(&self, c: usize) -> Option<usize> {
        let mut by: Vec<usize> = (0..self.samples.len()).collect();
        by.sort_by(|a, b| self.share[c][*b].total_cmp(&self.share[c][*a]));
        (by.len() > 1 && self.share[c][by[0]] > 20.0 * self.share[c][by[1]]).then(|| by[0])
    }

    pub fn grid_size(&self, width: f32) -> (f32, f32) {
        (TREE + NAMES + self.column(width) * self.markers.len() as f32 + SHARES + 14.0, HEAD + ROW * self.names.len() as f32 + 22.0)
    }

    fn column(&self, width: f32) -> f32 {
        ((width - TREE - NAMES - SHARES - 14.0) / self.markers.len() as f32).clamp(NARROW, 60.0)
    }

    /// One part, `width` screen points wide, its cells drawn with `dots` pixels to the point.
    pub fn part(&self, part: Part, width: f32, look: Look, dots: f32) -> Figure {
        match part {
            Part::Map => self.map(width, look, dots),
            Part::Grid => self.grid(width, look),
            Part::Sample(q) => self.small(&self.samples[q], width, 1.2, dots, &|i| self.labels[i].map(|c| self.colours[c]), &|i| self.sample[i] == q && look.alone.is_none_or(|c| self.labels[i] == Some(c)), true),
            Part::Marker(j) => self.small(&self.markers[j], width, 1.0, dots, &|i| Some(ramp(self.v[i * self.markers.len() + j])), &|i| look.alone.is_none_or(|c| self.labels[i] == Some(c)), look.alone.is_some()),
        }
    }

    fn at(&self, i: usize, s: f32) -> (f32, f32) {
        (6.0 + self.xy[i][0] * (s - 12.0), 6.0 + (1.0 - self.xy[i][1]) * (s - 12.0))
    }

    fn map(&self, s: f32, look: Look, dots: f32) -> Figure {
        let mut f = Figure::new(s, s);
        let m = self.markers.len();
        let alone = |i: usize| look.alone.is_none_or(|c| self.labels[i] == Some(c));
        match look.marker {
            Some(j) => f.push(self.dots(s, 1.7, dots, &|i| Some(ramp(self.v[i * m + j])), &alone, look.alone.is_some())),
            None => f.push(self.dots(s, 1.7, dots, &|i| self.labels[i].map(|c| self.colours[c]), &alone, true)),
        }
        for p in self.places(s).iter().filter(|p| look.alone.is_none_or(|c| c == p.cluster)) {
            if (p.x - p.from.0).hypot(p.y - p.from.1) > 12.0 {
                f.push(Item::Line { a: p.from, b: (p.x, p.y + if p.from.1 > p.y { 7.0 } else { -7.0 }), stroke: Stroke::new([107, 115, 125, 255], 0.8) });
            }
            f.push(Item::Text(Text::new(p.x, p.y, &*self.names[p.cluster], 11.0).align(Align::Center, VAlign::Middle).color(INK).halo(RIM, 3.5)));
        }
        if let Some(j) = look.marker {
            let y = s - 12.0;
            f.push(Item::Text(Text::new(8.0, y, &*self.markers[j], 11.0).align(Align::Left, VAlign::Middle).color(INK).halo(RIM, 3.5)));
            let x = 16.0 + text_width(&self.markers[j], 11.0, false);
            let rgb = (0..64u32).flat_map(|q| ramp((q * 255 / 63) as u8)).collect();
            f.push(Item::Image { x, y: y - 3.5, w: 70.0, h: 7.0, px_w: 64, px_h: 1, rgb });
        }
        f
    }

    fn small(&self, title: &str, s: f32, size: f32, dots: f32, colour: &dyn Fn(usize) -> Option<[u8; 3]>, keep: &dyn Fn(usize) -> bool, back: bool) -> Figure {
        let mut inner = Figure::new(s, s);
        inner.push(self.dots(s, size, dots, colour, keep, back));
        let mut f = Figure::new(s, s + TITLE);
        f.place(inner, 0.0, TITLE);
        let size = 11.0 * (s / text_width(title, 11.0, false).max(1.0)).clamp(0.6, 1.0);
        f.push(Item::Text(Text::new(s / 2.0, TITLE / 2.0, title, size).align(Align::Center, VAlign::Middle).color(INK)));
        f
    }

    /// The cells as soft dots: where many lie on each other the colour is full.
    fn dots(&self, s: f32, size: f32, dots: f32, colour: &dyn Fn(usize) -> Option<[u8; 3]>, keep: &dyn Fn(usize) -> bool, back: bool) -> Item {
        let px = ((s * dots).round() as usize).clamp(16, 4800);
        let k = px as f32 / s;
        // with very many cells smaller dots keep the shapes open
        let half = size * (30_000.0 / self.n as f32).powf(0.25).clamp(0.6, 1.0) * k / 2.0;
        let mut rgb = vec![255u8; px * px * 3];
        let mut dot = |i: usize, c: [u8; 3], a: f32| {
            let (x, y) = self.at(i, s);
            if !x.is_finite() || !y.is_finite() {
                return;
            }
            let (x0, x1, y0, y1) = (x * k - half, x * k + half, y * k - half, y * k + half);
            for py in y0.max(0.0) as usize..(y1.ceil().max(0.0) as usize).min(px) {
                let h = (y1.min(py as f32 + 1.0) - y0.max(py as f32)).max(0.0);
                for qx in x0.max(0.0) as usize..(x1.ceil().max(0.0) as usize).min(px) {
                    let a = a * h * (x1.min(qx as f32 + 1.0) - x0.max(qx as f32)).max(0.0);
                    for (o, c) in rgb[(py * px + qx) * 3..][..3].iter_mut().zip(c) {
                        *o = (*o as f32 + (c as f32 - *o as f32) * a).round() as u8;
                    }
                }
            }
        };
        let all = self.mix.iter().map(|i| *i as usize);
        if back {
            all.clone().filter(|&i| !keep(i) || colour(i).is_none()).for_each(|i| dot(i, [223, 226, 230], 0.5));
        }
        all.filter(|&i| keep(i)).for_each(|i| {
            if let Some(c) = colour(i) {
                dot(i, c, 0.62)
            }
        });
        Item::Image { x: 0.0, y: 0.0, w: s, h: s, px_w: px as u32, px_h: px as u32, rgb }
    }

    /// Where the names stand on a map of `s` points: on the thickest place of the cluster, moved aside only where two
    /// would cover each other.
    pub fn places(&self, s: f32) -> Vec<Place> {
        if !self.has_map {
            return vec![];
        }
        let mut heap: Vec<std::collections::BTreeMap<(i32, i32), (usize, f32, f32)>> = vec![Default::default(); self.names.len()];
        for i in 0..self.n {
            let (Some(c), (x, y)) = (self.labels[i], self.at(i, s)) else { continue };
            if x.is_finite() && y.is_finite() {
                let o = heap[c].entry(((x / 14.0).round() as i32, (y / 14.0).round() as i32)).or_default();
                *o = (o.0 + 1, o.1 + x, o.2 + y);
            }
        }
        let mut b: Vec<Place> = self.order.iter().filter_map(|&c| {
            let o = heap[c].values().max_by_key(|o| o.0)?;
            let (x, y) = (o.1 / o.0 as f32, o.2 / o.0 as f32);
            Some(Place { cluster: c, x, y, from: (x, y), w: text_width(&self.names[c], 11.0, false) + 6.0, h: 15.0 })
        }).collect();
        for _ in 0..600 {
            let mut moved = false;
            for i in 0..b.len() {
                for j in i + 1..b.len() {
                    let ox = (b[i].w + b[j].w) / 2.0 - (b[i].x - b[j].x).abs();
                    let oy = (b[i].h + b[j].h) / 2.0 + 1.0 - (b[i].y - b[j].y).abs();
                    if ox > 0.0 && oy > 0.01 {
                        moved = true;
                        let up = if b[i].y <= b[j].y { -1.0 } else { 1.0 };
                        b[i].y += up * oy / 2.0;
                        b[j].y -= up * oy / 2.0;
                    }
                }
            }
            for p in &mut b {
                p.x = p.x.max(p.w / 2.0 + 2.0).min((s - p.w / 2.0 - 2.0).max(s / 2.0));
                p.y = p.y.clamp(10.0, (s - 10.0).max(10.0));
            }
            if !moved {
                break;
            }
        }
        b
    }

    /// The cluster most cells near a point of the map belong to.
    pub fn cluster_near(&self, s: f32, x: f32, y: f32) -> Option<usize> {
        if !self.has_map {
            return None;
        }
        let mut n = vec![0usize; self.names.len()];
        for i in 0..self.n {
            let (a, b) = self.at(i, s);
            if let (true, Some(c)) = ((a - x).abs() < 6.0 && (b - y).abs() < 6.0, self.labels[i]) {
                n[c] += 1;
            }
        }
        (0..n.len()).max_by_key(|&c| n[c]).filter(|&c| n[c] > 0)
    }

    /// What lies at a point of the grid: a cluster's row, or a marker's name.
    pub fn grid_at(&self, width: f32, x: f32, y: f32) -> (Option<usize>, Option<usize>) {
        let row = (y >= HEAD).then(|| ((y - HEAD) / ROW) as usize).and_then(|j| self.order.get(j).copied());
        let col = (y < HEAD && x >= TREE + NAMES).then(|| ((x - TREE - NAMES) / self.column(width)) as usize).and_then(|q| self.marker_order.get(q).copied());
        (row, col)
    }

    fn grid(&self, width: f32, look: Look) -> Figure {
        let (w, h) = self.grid_size(width);
        let (k, m, cw) = (self.names.len(), self.markers.len(), self.column(width));
        let mut f = Figure::new(w, h);
        let (x0, bottom) = (TREE + NAMES, HEAD + ROW * k as f32);
        let text = |x: f32, y: f32, t: &str, size: f32, c: Rgba| Text::new(x, y, t, size).align(Align::Left, VAlign::Middle).color(c);
        if let Some(j) = look.alone.and_then(|c| self.order.iter().position(|o| *o == c)) {
            f.push(Item::Rect { x: TREE, y: HEAD + j as f32 * ROW, w: w - TREE, h: ROW, fill: Some(PICKED), stroke: None });
        }
        if let Some(q) = look.marker.and_then(|j| self.marker_order.iter().position(|o| *o == j)) {
            f.push(Item::Rect { x: x0 + q as f32 * cw, y: 0.0, w: cw, h: bottom, fill: Some(PICKED), stroke: None });
        }
        for (q, &j) in self.marker_order.iter().enumerate() {
            let on = look.marker == Some(j);
            let size = 11.0 * ((HEAD - 10.0) / text_width(&self.markers[j], 11.0, on).max(1.0)).clamp(0.55, 1.0);
            let mut t = text(x0 + (q as f32 + 0.5) * cw, HEAD - 7.0, &self.markers[j], size, if on { ACCENT } else { INK }).vertical();
            t.bold = on;
            f.push(Item::Text(t));
        }
        // the tree
        fn walk(f: &mut Figure, t: &Node, top: f64, row: &dyn Fn(usize) -> f32) -> (f32, f32) {
            let Some(two) = &t.kids else { return (TREE - 6.0, row(t.rows[0])) };
            let (a, b) = (walk(f, &two.0, top, row), walk(f, &two.1, top, row));
            let x = TREE - 6.0 - (TREE - 12.0) * (t.height / top.max(1e-12)) as f32;
            f.push(Item::Poly { pts: vec![a, (x, a.1), (x, b.1), b], closed: false, fill: None, stroke: Some(Stroke::new([139, 147, 156, 255], 1.0)) });
            (x, (a.1 + b.1) / 2.0)
        }
        walk(&mut f, &self.tree, self.tree.height, &|c| HEAD + (self.order.iter().position(|o| *o == c).unwrap_or(0) as f32 + 0.5) * ROW);
        // the share of every sample, on a square-root axis so that small shares can be told apart
        let top = self.share.iter().flatten().copied().fold(0.0, f64::max);
        let end = ((top / 10.0).ceil() * 10.0).max(10.0);
        let right = x0 + cw * m as f32 + 14.0;
        let dx = |v: f64| right + (SHARES - 14.0) * (v / end).sqrt() as f32;
        for v in [0.0, 1.0, 5.0, 20.0, end] {
            if v > end || (v != end && v > 0.0 && dx(end) - dx(v) < 26.0) {
                continue;
            }
            f.push(Item::Line { a: (dx(v), HEAD), b: (dx(v), bottom), stroke: Stroke::new([228, 231, 234, 255], 1.0) });
            let t = if v == end { format!("{v} %") } else { v.to_string() };
            f.push(Item::Text(Text::new(dx(v).min(w - 13.0), bottom + 11.0, t, 11.0).align(Align::Center, VAlign::Middle).color(SOFT)));
        }
        f.push(Item::Text(text(dx(0.0) - 4.0, HEAD - 10.0, "% of each sample", 11.0, SOFT)));
        // which mark is which sample
        if (2..=SHAPES).contains(&self.samples.len()) {
            let cols = if self.samples.len() > 4 { 2 } else { 1 };
            let rows = self.samples.len().div_ceil(cols);
            for (q, name) in self.samples.iter().enumerate() {
                let (x, y) = (TREE + 5.0 + (q / rows) as f32 * (NAMES / 2.0), HEAD - 9.0 - 13.5 * (rows - 1 - q % rows) as f32);
                mark(&mut f, q, x, y, 255);
                let room = NAMES / cols as f32 - 18.0;
                let size = 11.0 * (room / text_width(name, 11.0, false).max(1.0)).clamp(0.55, 1.0);
                f.push(Item::Text(text(x + 9.0, y, name, size, SOFT)));
            }
        }
        for (j, &c) in self.order.iter().enumerate() {
            let y = HEAD + j as f32 * ROW;
            let dim = look.alone.is_some_and(|a| a != c);
            let pale = |c: [u8; 3], a: f32| [c[0], c[1], c[2], (255.0 * a * if dim { 0.35 } else { 1.0 }).round() as u8];
            f.push(Item::Rect { x: TREE, y: y + 6.0, w: 10.0, h: 10.0, fill: Some(pale(self.colours[c], 1.0)), stroke: None });
            let on = look.alone == Some(c);
            let lines = lines(&self.names[c], NAMES - 22.0);
            for (q, (line, size)) in lines.iter().enumerate() {
                let mut t = text(TREE + 16.0, y + ROW / 2.0 + 11.5 * (q as f32 - (lines.len() - 1) as f32 / 2.0), line, *size, pale([28, 31, 35], 1.0));
                t.bold = on;
                f.push(Item::Text(t));
            }
            for (p, &q) in self.marker_order.iter().enumerate() {
                let (x, wide, base) = (x0 + p as f32 * cw + 1.5, cw - 3.0, y + ROW - 2.0);
                let hill = |h: &[f32; BINS], fill: Rgba| {
                    let pts = std::iter::once((x, base)).chain(h.iter().enumerate().map(|(b, v)| (x + wide * b as f32 / (BINS - 1) as f32, base - v * (ROW - 4.0)))).chain([(x + wide, base)]).collect();
                    Item::Poly { pts, closed: true, fill: Some(fill), stroke: None }
                };
                f.push(hill(&self.every[q], pale([227, 230, 234], 1.0)));
                f.push(hill(&self.curves[c][q], pale(self.colours[c], 0.2 + 0.8 * self.deep[c][q])));
            }
            for (q, v) in self.share[c].iter().enumerate() {
                mark(&mut f, if self.samples.len() > SHAPES { usize::MAX } else { q }, dx(*v), y + ROW / 2.0, if dim { 90 } else { 255 });
            }
        }
        f.push(Item::Line { a: (TREE, HEAD + 0.5), b: (x0 + cw * m as f32, HEAD + 0.5), stroke: Stroke::new([210, 214, 219, 255], 1.0) });
        f
    }
}

/// Where every part stands on a page, in screen points.
#[derive(Debug, Clone)]
pub struct Page {
    /// Part, left, top, width, height.
    pub parts: Vec<(Part, f32, f32, f32, f32)>,
    pub headings: Vec<(&'static str, f32)>,
    /// A line of words below the large map and the grid.
    pub words: f32,
    pub height: f32,
}

impl ClusterFigure {
    pub fn page(&self, width: f32) -> Page {
        const GAP: f32 = 8.0;
        let mut parts = Vec::new();
        let mut y = 0.0;
        let beside = self.beside(width);
        let side = beside.unwrap_or(width.min(560.0));
        let mut grid = |x: f32, y: f32, w: f32| {
            let s = self.grid_size(w);
            parts.push((Part::Grid, x, y, s.0, s.1));
            s.1
        };
        if !self.has_map {
            y += grid(0.0, 0.0, width);
        } else if beside.is_some() {
            y += grid(side + GAP, 0.0, width - side - GAP).max(side);
            parts.insert(0, (Part::Map, 0.0, 0.0, side, side));
        } else {
            y += side + GAP + grid(0.0, side + GAP, width);
            parts.insert(0, (Part::Map, 0.0, 0.0, side, side));
        }
        let words = y + 4.0;
        y += 28.0;
        let mut headings = Vec::new();
        if self.has_map {
            let mut tiles = |name: &'static str, all: Vec<Part>, least: f32, most: f32, y: &mut f32| {
                headings.push((name, *y));
                *y += 22.0;
                let cols = (((width + GAP) / (least + GAP)) as usize).clamp(1, all.len().max(1));
                let w = ((width - GAP * (cols - 1) as f32) / cols as f32).min(most);
                let left = if all.len() > cols { 0.0 } else { (width - w * cols as f32 - GAP * (cols - 1) as f32).max(0.0) / 2.0 };
                for (i, p) in all.iter().enumerate() {
                    parts.push((*p, left + (i % cols) as f32 * (w + GAP), *y + (i / cols) as f32 * (w + TITLE + GAP), w, w + TITLE));
                }
                *y += all.len().div_ceil(cols) as f32 * (w + TITLE + GAP) + 6.0;
            };
            if self.samples.len() > 1 {
                tiles("Each sample", (0..self.samples.len()).map(Part::Sample).collect(), 220.0, 340.0, &mut y);
            }
            tiles("Each marker", self.marker_order.iter().map(|j| Part::Marker(*j)).collect(), 140.0, 220.0, &mut y);
        }
        Page { parts, headings, words, height: y }
    }

    /// Everything on one page.
    pub fn whole(&self, width: f32, look: Look, dots: f32) -> Figure {
        let p = self.page(width);
        let right = p.parts.iter().map(|q| q.1 + q.3).fold(width, f32::max);
        let mut f = Figure::new(right + 16.0, p.height + 16.0);
        for (part, x, y, w, _) in p.parts {
            f.place(self.part(part, if part == Part::Grid { self.grid_width(width) } else { w }, look, dots), x + 8.0, y + 8.0);
        }
        for (name, y) in p.headings {
            f.push(Item::Text(Text::new(8.0, y + 18.0, name, 12.0).align(Align::Left, VAlign::Middle).color(INK).bold()));
        }
        f
    }

    /// The width the grid is asked to fill on a page.
    pub fn grid_width(&self, width: f32) -> f32 {
        self.beside(width).map_or(width, |side| width - side - 8.0)
    }

    /// The side of the large map when the grid fits beside it: the map gives way before the grid is cut.
    fn beside(&self, width: f32) -> Option<f32> {
        let least = TREE + NAMES + NARROW * self.markers.len() as f32 + SHARES + 14.0;
        let side = (width * 5.0 / 13.0).min(560.0).min(width - 8.0 - least);
        (self.has_map && side >= 340.0).then_some(side)
    }
}

/// A name on the map.
#[derive(Debug, Clone, Copy)]
pub struct Place {
    pub cluster: usize,
    pub x: f32,
    pub y: f32,
    pub from: (f32, f32),
    pub w: f32,
    pub h: f32,
}

/// Smoothed twice over neighbours (1-2-1), then to its own peak.
fn smooth(h: &mut [f32; BINS]) {
    for _ in 0..2 {
        let p = *h;
        for b in 0..BINS {
            h[b] = (p[b.saturating_sub(1)] + 2.0 * p[b] + p[(b + 1).min(BINS - 1)]) / 4.0;
        }
    }
    let top = h.iter().copied().fold(0.0, f32::max);
    if top > 0.0 {
        h.iter_mut().for_each(|v| *v /= top);
    }
}

/// The mark of a sample: a circle, a triangle, a square, a diamond, a triangle on its tip, a bar; small circles when
/// there are more samples than shapes.
fn mark(f: &mut Figure, sample: usize, x: f32, y: f32, alpha: u8) {
    let pts: Vec<(f32, f32)> = match sample {
        1 => vec![(-4.0, 3.0), (-4.0, 3.0), (0.0, -4.2), (4.0, 3.0), (4.0, 3.0)],
        2 => vec![(-3.0, 3.0), (-3.0, -3.0), (3.0, -3.0), (3.0, 3.0)],
        3 => vec![(-4.2, 0.0), (-4.2, 0.0), (0.0, -4.2), (4.2, 0.0), (0.0, 4.2), (-4.2, 0.0)],
        4 => vec![(-4.0, -3.0), (-4.0, -3.0), (0.0, 4.2), (4.0, -3.0), (4.0, -3.0)],
        5 => vec![(-1.6, 4.2), (-1.6, -4.2), (1.6, -4.2), (1.6, 4.2)],
        _ => {
            let r = if sample == usize::MAX { 2.4 } else { 3.4 };
            (0..=24).map(|i| (i as f32 / 24.0 + 0.5) * std::f32::consts::TAU).map(|a| (r * a.cos(), r * a.sin())).collect()
        }
    };
    let c = [INK[0], INK[1], INK[2], alpha];
    f.push(Item::Poly { pts: pts.iter().map(|p| (x + p.0, y + p.1)).collect(), closed: true, fill: Some([255, 255, 255, alpha]), stroke: Some(Stroke::new(c, if sample == usize::MAX { 1.0 } else { 1.5 })) });
}

/// A name on one line, or on two when it would have to be printed small; with the size of the letters.
/// Measured bold, so that a name does not move when its cluster is chosen.
fn lines(name: &str, room: f32) -> Vec<(String, f32)> {
    let size = |t: &str, most: f32| most * (room / text_width(t, most, true).max(1.0)).clamp(0.6, 1.0);
    if size(name, 12.0) >= 10.0 {
        return vec![(name.into(), size(name, 12.0))];
    }
    let cut = name.char_indices().filter(|(_, c)| *c == ' ').map(|(i, _)| i).min_by(|a, b| {
        let widest = |i: usize| text_width(&name[..i], 1.0, true).max(text_width(&name[i + 1..], 1.0, true));
        widest(*a).total_cmp(&widest(*b))
    });
    match cut {
        Some(i) => {
            let s = size(&name[..i], 10.5).min(size(&name[i + 1..], 10.5));
            vec![(name[..i].into(), s), (name[i + 1..].into(), s)]
        }
        None => vec![(name.into(), size(name, 12.0))],
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_long_name_takes_two_lines_that_can_be_read() {
        let two = super::lines("CD161+ CD366+ CD45RA+ CD38+ CD8lo", 138.0);
        assert_eq!(two.len(), 2, "{two:?}");
        assert!(two.iter().all(|(t, s)| *s >= 9.5 && super::text_width(t, *s, true) <= 138.1), "{two:?}");
        assert_eq!(super::lines("CD4+", 138.0), [("CD4+".to_string(), 12.0)]);
    }

    use super::*;

    /// Four groups of 200 cells in three samples; the last group is only in the last sample.
    fn four() -> ClusterFigure {
        let centre = [[0.0, 0.0, 5.0], [0.2, 0.1, 4.0], [5.0, 5.0, 0.0], [5.0, 4.5, 1.0]];
        let mut r = 1u64;
        let mut noise = || {
            r = r.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (r >> 40) as f64 / (1u64 << 24) as f64 - 0.5
        };
        let (mut values, mut xy, mut labels, mut sample) = (vec![], vec![], vec![], vec![]);
        for c in 0..4 {
            for i in 0..200 {
                values.extend(centre[c].map(|v| v + noise()));
                xy.extend([(c % 2) as f64 + 0.05 * noise(), 0.03 * (c / 2) as f64 + 0.05 * noise()]);
                labels.push(Some(c));
                sample.push(if c == 3 { 2 } else { i % 3 });
            }
        }
        labels[0] = None;
        let medians: Vec<f64> = centre.concat();
        let names = ["CD4 T cells", "CD8 T cells", "B cells", "Monocytes"].map(String::from).to_vec();
        ClusterFigure::new(Source { names, markers: ["CD19", "CD20", "CD3"].map(String::from).to_vec(), samples: ["a", "b", "c"].map(String::from).to_vec(), values: &values, xy: Some(&xy), labels: &labels, sample, medians: &medians }).unwrap()
    }

    #[test]
    fn the_tree_is_average_linkage() {
        // by hand: 0 and 1 join at 1, then with 5 at the mean of 5 and 4
        let t = tree(&[vec![0.0], vec![1.0], vec![5.0]]).unwrap();
        assert_eq!((t.rows.clone(), t.height), (vec![0, 1, 2], 4.5));
        assert_eq!(t.kids.unwrap().0.height, 1.0);
        assert!(tree(&[]).is_none());
        assert_eq!(tree(&[vec![1.0]]).unwrap().rows, [0]);
    }

    #[test]
    fn neighbours_in_the_tree_stand_together_and_no_two_clusters_share_a_colour() {
        let f = four();
        let at = |c| f.order.iter().position(|o| *o == c).unwrap() as i32;
        assert_eq!(((at(0) - at(1)).abs(), (at(2) - at(3)).abs()), (1, 1));
        for a in 0..4 {
            for b in 0..a {
                let d: i32 = (0..3).map(|k| (f.colours[a][k] as i32 - f.colours[b][k] as i32).abs()).sum();
                assert!(d > 40, "{a} and {b}: {:?} {:?}", f.colours[a], f.colours[b]);
            }
        }
        // CSS: oklch(0.6 0.15 28) is rgb(192, 85, 75), give or take its rounding
        assert!(oklch(0.6, 0.15, 28.0).iter().zip([196u8, 84, 75]).all(|(a, b)| a.abs_diff(b) <= 6), "{:?}", oklch(0.6, 0.15, 28.0));
        assert_eq!(oklch(1.0, 0.0, 0.0), [255; 3]);
    }

    #[test]
    fn shares_are_of_each_sample_and_a_cluster_of_one_sample_is_noticed() {
        let f = four();
        assert_eq!(f.counts, [199, 200, 200, 200]);
        assert_eq!(f.one_sample(3), Some(2));
        assert_eq!(f.one_sample(1), None);
        // sample b: 67 cells of each of the first three clusters
        assert!((f.share[1][1] - 100.0 / 3.0).abs() < 0.5, "{:?}", f.share);
    }

    #[test]
    fn names_on_the_map_never_cover_each_other() {
        let f = four();
        for s in [140.0, 300.0, 548.0] {
            let p = f.places(s);
            assert_eq!(p.len(), 4);
            for a in 0..4 {
                assert!(p[a].x - p[a].w / 2.0 >= 0.0 && p[a].x + p[a].w / 2.0 <= s && p[a].y >= 9.0 && p[a].y <= s - 9.0, "{:?} on {s}", p[a]);
                for b in 0..a {
                    assert!((p[a].x - p[b].x).abs() >= (p[a].w + p[b].w) / 2.0 - 0.5 || (p[a].y - p[b].y).abs() >= 15.0, "{:?} and {:?} on {s}", p[a], p[b]);
                }
            }
        }
    }

    #[test]
    fn every_part_can_be_written_in_every_format_and_the_grid_answers_a_click() {
        let f = four();
        let look = Look { alone: Some(2), marker: Some(1) };
        for part in [Part::Map, Part::Grid, Part::Sample(2), Part::Marker(0)] {
            for look in [Look::default(), look] {
                let fig = f.part(part, 300.0, look, 1.0);
                assert!(crate::figure::validate_pdf(&crate::figure::to_pdf(std::slice::from_ref(&fig), "t")).unwrap() == 1);
                let r = crate::raster::rasterize(&fig, 96.0, false).unwrap();
                assert!(r.rgba.chunks_exact(4).filter(|p| p[..3].iter().any(|c| *c < 200)).count() > 50, "{part:?} is not empty");
            }
        }
        // the page: nothing lies on anything else, and all of it is on the page
        for w in [600.0, 1100.0, 1700.0] {
            let p = f.page(w);
            assert_eq!(p.parts.len(), 2 + 3 + 3);
            assert!(p.parts.iter().all(|a| a.1 + a.3 <= w + 0.1), "nothing is cut at the right of {w}: {:?}", p.parts);
            for (i, a) in p.parts.iter().enumerate() {
                assert!(a.2 + a.4 <= p.height + 0.1, "{a:?}");
                for b in &p.parts[..i] {
                    assert!(a.1 >= b.1 + b.3 || b.1 >= a.1 + a.3 || a.2 >= b.2 + b.4 || b.2 >= a.2 + a.4, "{a:?} on {b:?}");
                }
            }
            let whole = f.whole(w, Look::default(), 1.0);
            assert!(whole.texts().iter().any(|t| t == "Each marker"));
        }
        let first = f.order[0];
        assert_eq!(f.grid_at(700.0, 100.0, HEAD + 3.0), (Some(first), None));
        assert_eq!(f.grid_at(700.0, TREE + NAMES + 2.0, 10.0), (None, Some(f.marker_order[0])));
        assert_eq!(f.grid_at(700.0, 100.0, HEAD + 4.0 * ROW + 3.0), (None, None));
        let p = f.places(300.0).into_iter().find(|p| p.cluster == 3).unwrap();
        assert_eq!(f.cluster_near(300.0, p.from.0, p.from.1), Some(3));
    }
}
