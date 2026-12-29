//! Automatic gates from the shape of the data (plan F3).
//!
//! * [`wand_2d`], a magic wand for 2-D plots: the events are binned on a 128 x 128 grid in display space and smoothed
//!   (Gaussian, sigma 2.2 cells); from the starting point the wand climbs to the nearest density peak, then grows the
//!   region cell by cell while the density stays at or above 8% of the peak and does not rise by more than 2% over
//!   the cell it came from, so it stops at the saddle towards a neighbouring population. The region (holes filled)
//!   is traced around its outside and simplified (Ramer-Douglas-Peucker, tolerance 0.6% of the plot) into a polygon.
//! * [`valley_1d`] for a histogram: 256 bins smoothed (sigma 3 bins); with two peaks above 3% of the tallest, the
//!   threshold is the lowest point between the two tallest; with one, Otsu's threshold (Otsu 1979).

const GRID: usize = 128;
const SIGMA_2D: f64 = 2.2;
const FLOOR: f64 = 0.08;
const RISE: f64 = 1.02;
const RDP_TOL: f64 = 0.006;

/// A wand region.
#[derive(Debug, Clone)]
pub struct Wand {
    /// Polygon vertices in display coordinates (closed implicitly).
    pub polygon: Vec<(f64, f64)>,
    /// The density peak the region grew from, in display coordinates.
    pub peak: (f64, f64),
    /// Grid cells in the region, and in the whole grid.
    pub cells: usize,
    /// Cells refused because the density rose again (a saddle towards another population) rather than fell below
    /// the floor.
    pub saddle_cells: usize,
}

/// Separable Gaussian smoothing of a `w x h` grid (edges clamped to zero).
fn blur(g: &[f64], w: usize, h: usize, sigma: f64) -> Vec<f64> {
    blur_to(g, w, h, sigma, (3.0 * sigma).ceil() as isize)
}

fn blur_to(g: &[f64], w: usize, h: usize, sigma: f64, r: isize) -> Vec<f64> {
    let k: Vec<f64> = (-r..=r).map(|i| (-(i * i) as f64 / (2.0 * sigma * sigma)).exp()).collect();
    let mut tmp = vec![0.0; w * h];
    for y in 0..h {
        for x in 0..w {
            let mut s = 0.0;
            for (j, kv) in k.iter().enumerate() {
                let xx = x as isize + j as isize - r;
                if xx >= 0 && (xx as usize) < w {
                    s += kv * g[y * w + xx as usize];
                }
            }
            tmp[y * w + x] = s;
        }
    }
    let mut out = vec![0.0; w * h];
    for y in 0..h {
        for x in 0..w {
            let mut s = 0.0;
            for (j, kv) in k.iter().enumerate() {
                let yy = y as isize + j as isize - r;
                if yy >= 0 && (yy as usize) < h {
                    s += kv * tmp[yy as usize * w + x];
                }
            }
            out[y * w + x] = s;
        }
    }
    out
}

/// The magic wand on events `(x, y)` (display coordinates) inside `bounds = [x0, x1, y0, y1]`, started at `start`
/// (display coordinates; `None` = the highest peak).
pub fn wand_2d(x: &[f64], y: &[f64], bounds: [f64; 4], start: Option<(f64, f64)>) -> Result<Wand, String> {
    let [x0, x1, y0, y1] = bounds;
    if bounds.iter().any(|v| !v.is_finite()) || x1 <= x0 || y1 <= y0 {
        return Err("the plot range is empty".into());
    }
    if x.len() != y.len() {
        return Err("x and y differ in length".into());
    }
    let (sx, sy) = ((x1 - x0) / GRID as f64, (y1 - y0) / GRID as f64);
    let cell = |vx: f64, vy: f64| -> Option<(usize, usize)> {
        let (i, j) = (((vx - x0) / sx).floor(), ((vy - y0) / sy).floor());
        (i >= 0.0 && j >= 0.0 && (i as usize) < GRID && (j as usize) < GRID).then_some((i as usize, j as usize))
    };
    let mut counts = vec![0.0; GRID * GRID];
    let mut n_in = 0usize;
    for (&a, &b) in x.iter().zip(y) {
        if let Some((i, j)) = cell(a, b) {
            counts[j * GRID + i] += 1.0;
            n_in += 1;
        }
    }
    if n_in < 20 {
        return Err(format!("only {n_in} events on the plot: too few to find a population"));
    }
    let d = blur(&counts, GRID, GRID, SIGMA_2D);
    // start, then climb to the peak (steepest ascent over the 8 neighbours)
    let (mut ci, mut cj) = match start {
        Some((a, b)) => cell(a, b).ok_or("the starting point is outside the plot")?,
        None => {
            let m = (0..GRID * GRID).max_by(|&a, &b| d[a].total_cmp(&d[b])).unwrap_or(0);
            (m % GRID, m / GRID)
        }
    };
    loop {
        let mut best = (ci, cj);
        for dj in -1isize..=1 {
            for di in -1isize..=1 {
                let (ni, nj) = (ci as isize + di, cj as isize + dj);
                if ni >= 0 && nj >= 0 && (ni as usize) < GRID && (nj as usize) < GRID && d[nj as usize * GRID + ni as usize] > d[best.1 * GRID + best.0] {
                    best = (ni as usize, nj as usize);
                }
            }
        }
        if best == (ci, cj) {
            break;
        }
        (ci, cj) = best;
    }
    let peak_d = d[cj * GRID + ci];
    if peak_d <= 0.0 {
        return Err("there are no events near the starting point".into());
    }
    // grow
    let mut inside = vec![false; GRID * GRID];
    inside[cj * GRID + ci] = true;
    let mut queue = std::collections::VecDeque::from([(ci, cj)]);
    let mut saddle = std::collections::HashSet::new();
    while let Some((i, j)) = queue.pop_front() {
        let here = d[j * GRID + i];
        for (di, dj) in [(1isize, 0isize), (-1, 0), (0, 1), (0, -1)] {
            let (ni, nj) = (i as isize + di, j as isize + dj);
            if ni < 0 || nj < 0 || ni as usize >= GRID || nj as usize >= GRID {
                continue;
            }
            let k = nj as usize * GRID + ni as usize;
            if inside[k] || d[k] < FLOOR * peak_d {
                continue;
            }
            if d[k] > RISE * here {
                saddle.insert(k);
                continue;
            }
            inside[k] = true;
            queue.push_back((ni as usize, nj as usize));
        }
    }
    // fill holes: whatever the outside cannot reach belongs to the region
    let mut outside = vec![false; GRID * GRID];
    let mut stack: Vec<usize> = (0..GRID).flat_map(|t| [t, (GRID - 1) * GRID + t, t * GRID, t * GRID + GRID - 1]).filter(|&k| !inside[k]).collect();
    for &k in &stack {
        outside[k] = true;
    }
    while let Some(k) = stack.pop() {
        let (i, j) = (k % GRID, k / GRID);
        for (di, dj) in [(1isize, 0isize), (-1, 0), (0, 1), (0, -1)] {
            let (ni, nj) = (i as isize + di, j as isize + dj);
            if ni < 0 || nj < 0 || ni as usize >= GRID || nj as usize >= GRID {
                continue;
            }
            let nk = nj as usize * GRID + ni as usize;
            if !inside[nk] && !outside[nk] {
                outside[nk] = true;
                stack.push(nk);
            }
        }
    }
    let region: Vec<bool> = outside.iter().map(|o| !o).collect();
    let cells = region.iter().filter(|&&r| r).count();
    let saddle_cells = saddle.iter().filter(|&&k| !region[k]).count();
    let ring = outline(&region, GRID);
    let pts: Vec<(f64, f64)> = ring.iter().map(|&(i, j)| ((i as f64 / GRID as f64), (j as f64 / GRID as f64))).collect();
    let simple = rdp_closed(&pts, RDP_TOL);
    if simple.len() < 3 {
        return Err("the region is too small to outline".into());
    }
    let polygon = simple.into_iter().map(|(u, v)| (x0 + u * (x1 - x0), y0 + v * (y1 - y0))).collect();
    Ok(Wand { polygon, peak: (x0 + (ci as f64 + 0.5) * sx, y0 + (cj as f64 + 0.5) * sy), cells, saddle_cells })
}

/// The densest part of a plot.
#[derive(Debug, Clone)]
pub struct Densest {
    /// Which events are in it (by the grid; the polygon's edge can differ by a few).
    pub inside: Vec<bool>,
    /// The outline of its largest piece, in display coordinates.
    pub polygon: Vec<(f64, f64)>,
    /// Events in each separate piece, most first.
    pub pieces: Vec<usize>,
}

/// The smallest region that holds the share `keep` of the events: a fine histogram is smoothed, and its bins are taken
/// from the densest down until enough events are in (`density2d` of FlowCal, Castillo-Hair et al. 2016, with its 1024
/// bins and sigma 10; the tests hold it to FlowCal's own answer, event by event).
pub fn densest(x: &[f64], y: &[f64], bounds: [f64; 4], keep: f64, bins: usize, sigma: f64) -> Result<Densest, String> {
    let [x0, x1, y0, y1] = bounds;
    if bounds.iter().any(|v| !v.is_finite()) || x1 <= x0 || y1 <= y0 || bins == 0 {
        return Err("the plot range is empty".into());
    }
    if !(keep > 0.0 && keep <= 1.0) {
        return Err("the share to keep is above 0 and at most 1".into());
    }
    let at = |v: f64, lo: f64, hi: f64| -> Option<usize> {
        if v == hi {
            return Some(bins - 1);
        }
        let b = ((v - lo) / (hi - lo) * bins as f64).floor();
        (b >= 0.0 && b < bins as f64).then_some(b as usize)
    };
    let cell: Vec<Option<usize>> = x.iter().zip(y).map(|(&a, &b)| Some(at(b, y0, y1)? * bins + at(a, x0, x1)?)).collect();
    let mut counts = vec![0.0; bins * bins];
    cell.iter().flatten().for_each(|&c| counts[c] += 1.0);
    let all = cell.iter().flatten().count();
    if all < 20 {
        return Err(format!("only {all} events on the plot: too few to find where they are dense"));
    }
    let want = (keep * all as f64).ceil();
    let d = blur_to(&counts, bins, bins, sigma, (6.0 * sigma + 0.5) as isize);
    let mut order: Vec<usize> = (0..bins * bins).filter(|&c| counts[c] > 0.0).collect();
    order.sort_by(|&a, &b| d[b].total_cmp(&d[a]));
    let (mut got, mut level) = (0.0, 0.0);
    for &c in &order {
        got += counts[c];
        level = d[c];
        if got >= want {
            break;
        }
    }
    let region: Vec<bool> = d.iter().map(|v| *v >= level).collect();
    let inside = cell.iter().map(|c| c.is_some_and(|c| region[c])).collect();
    // the separate pieces
    let mut piece = vec![usize::MAX; bins * bins];
    let mut held: Vec<usize> = Vec::new();
    for s in 0..bins * bins {
        if !region[s] || piece[s] != usize::MAX {
            continue;
        }
        let me = held.len();
        held.push(0);
        piece[s] = me;
        let mut stack = vec![s];
        while let Some(k) = stack.pop() {
            held[me] += counts[k] as usize;
            let (i, j) = (k % bins, k / bins);
            for n in [(i > 0).then(|| k - 1), (i + 1 < bins).then(|| k + 1), (j > 0).then(|| k - bins), (j + 1 < bins).then(|| k + bins)].into_iter().flatten() {
                if region[n] && piece[n] == usize::MAX {
                    piece[n] = me;
                    stack.push(n);
                }
            }
        }
    }
    let main = (0..held.len()).max_by_key(|&p| held[p]).ok_or("no dense region was found")?;
    let ring = outline(&piece.iter().map(|&p| p == main).collect::<Vec<_>>(), bins);
    let pts: Vec<(f64, f64)> = ring.iter().map(|&(i, j)| (i as f64 / bins as f64, j as f64 / bins as f64)).collect();
    let polygon: Vec<(f64, f64)> = rdp_closed(&pts, 0.002).into_iter().map(|(u, v)| (x0 + u * (x1 - x0), y0 + v * (y1 - y0))).collect();
    if polygon.len() < 3 {
        return Err("the region is too small to outline".into());
    }
    held.sort_unstable_by_key(|h| std::cmp::Reverse(*h));
    Ok(Densest { inside, polygon, pieces: held })
}

/// The outside boundary of a region of grid cells, as grid corners in order (counter-clockwise). Edges are directed
/// with the region on their left; where two loops touch at a corner the walk turns left, and the loop of the largest
/// area is the outline.
fn outline(region: &[bool], n: usize) -> Vec<(usize, usize)> {
    use std::collections::HashMap;
    let at = |i: isize, j: isize| i >= 0 && j >= 0 && (i as usize) < n && (j as usize) < n && region[j as usize * n + i as usize];
    let mut out: HashMap<(usize, usize), Vec<(usize, usize)>> = HashMap::new();
    for j in 0..n {
        for i in 0..n {
            if !region[j * n + i] {
                continue;
            }
            let (ii, jj) = (i as isize, j as isize);
            if !at(ii, jj - 1) {
                out.entry((i, j)).or_default().push((i + 1, j));
            }
            if !at(ii + 1, jj) {
                out.entry((i + 1, j)).or_default().push((i + 1, j + 1));
            }
            if !at(ii, jj + 1) {
                out.entry((i + 1, j + 1)).or_default().push((i, j + 1));
            }
            if !at(ii - 1, jj) {
                out.entry((i, j + 1)).or_default().push((i, j));
            }
        }
    }
    let mut best: (f64, Vec<(usize, usize)>) = (0.0, vec![]);
    let mut starts: Vec<(usize, usize)> = out.keys().copied().collect();
    starts.sort_unstable();
    for s in starts {
        while out.get(&s).is_some_and(|v| !v.is_empty()) {
            let mut ring = vec![s];
            let mut prev = s;
            let mut cur = out.get_mut(&s).unwrap().pop().unwrap();
            let mut guard = 0;
            while cur != s && guard < 4 * n * n {
                guard += 1;
                ring.push(cur);
                let din = (cur.0 as isize - prev.0 as isize, cur.1 as isize - prev.1 as isize);
                let Some(cands) = out.get_mut(&cur) else { break };
                if cands.is_empty() {
                    break;
                }
                // prefer the left turn, then straight, then right
                let left = (-din.1, din.0);
                let pick = cands.iter().position(|&c| (c.0 as isize - cur.0 as isize, c.1 as isize - cur.1 as isize) == left).or_else(|| cands.iter().position(|&c| (c.0 as isize - cur.0 as isize, c.1 as isize - cur.1 as isize) == din)).unwrap_or(0);
                let next = cands.swap_remove(pick);
                prev = cur;
                cur = next;
            }
            let area: f64 = (0..ring.len()).map(|k| {
                let (a, b) = (ring[k], ring[(k + 1) % ring.len()]);
                a.0 as f64 * b.1 as f64 - b.0 as f64 * a.1 as f64
            }).sum::<f64>() / 2.0;
            if area > best.0 {
                best = (area, ring);
            }
        }
    }
    best.1
}

/// Ramer-Douglas-Peucker on an open polyline.
fn rdp(p: &[(f64, f64)], tol: f64, out: &mut Vec<(f64, f64)>) {
    if p.len() < 3 {
        out.extend_from_slice(&p[..p.len().saturating_sub(1)]);
        return;
    }
    let (a, b) = (p[0], p[p.len() - 1]);
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len = (dx * dx + dy * dy).sqrt();
    let dist = |q: (f64, f64)| if len == 0.0 { ((q.0 - a.0).powi(2) + (q.1 - a.1).powi(2)).sqrt() } else { ((q.0 - a.0) * dy - (q.1 - a.1) * dx).abs() / len };
    let (k, far) = (1..p.len() - 1).map(|k| (k, dist(p[k]))).fold((0, -1.0), |m, c| if c.1 > m.1 { c } else { m });
    if far > tol {
        rdp(&p[..=k], tol, out);
        rdp(&p[k..], tol, out);
    } else {
        out.push(a);
    }
}

/// RDP on a closed ring: split at the vertex farthest from the first, simplify both halves.
fn rdp_closed(ring: &[(f64, f64)], tol: f64) -> Vec<(f64, f64)> {
    if ring.len() < 4 {
        return ring.to_vec();
    }
    let a = ring[0];
    let k = (1..ring.len()).max_by(|&i, &j| {
        let di = (ring[i].0 - a.0).powi(2) + (ring[i].1 - a.1).powi(2);
        let dj = (ring[j].0 - a.0).powi(2) + (ring[j].1 - a.1).powi(2);
        di.total_cmp(&dj)
    }).unwrap_or(1);
    let first: Vec<(f64, f64)> = ring[..=k].to_vec();
    let mut second: Vec<(f64, f64)> = ring[k..].to_vec();
    second.push(a);
    let mut out = Vec::new();
    rdp(&first, tol, &mut out);
    rdp(&second, tol, &mut out);
    out
}

/// A 1-D threshold.
#[derive(Debug, Clone, PartialEq)]
pub struct Valley {
    pub threshold: f64,
    /// The two peaks it lies between (display units), when there were two.
    pub peaks: Option<(f64, f64)>,
}

/// The threshold between the two tallest peaks of `v` (display units) in `[lo, hi]`, or Otsu's with one peak.
pub fn valley_1d(v: &[f64], lo: f64, hi: f64) -> Result<Valley, String> {
    const BINS: usize = 256;
    if hi.partial_cmp(&lo) != Some(std::cmp::Ordering::Greater) || !lo.is_finite() || !hi.is_finite() {
        return Err("the axis range is empty".into());
    }
    let w = (hi - lo) / BINS as f64;
    let mut h = vec![0.0; BINS];
    let mut n = 0;
    for &x in v {
        let b = ((x - lo) / w).floor();
        if b >= 0.0 && (b as usize) < BINS {
            h[b as usize] += 1.0;
            n += 1;
        }
    }
    if n < 20 {
        return Err(format!("only {n} events on the axis: too few to find a valley"));
    }
    let s = blur(&h, BINS, 1, 3.0);
    let top = s.iter().cloned().fold(0.0, f64::max);
    let centre = |b: usize| lo + (b as f64 + 0.5) * w;
    let mut peaks: Vec<usize> = (0..BINS).filter(|&b| s[b] > 0.03 * top && (b == 0 || s[b] >= s[b - 1]) && (b + 1 == BINS || s[b] > s[b + 1])).collect();
    if peaks.len() >= 2 {
        peaks.sort_by(|&a, &b| s[b].total_cmp(&s[a]));
        let (a, b) = (peaks[0].min(peaks[1]), peaks[0].max(peaks[1]));
        let m = (a..=b).min_by(|&i, &j| s[i].total_cmp(&s[j])).unwrap_or(a);
        return Ok(Valley { threshold: centre(m), peaks: Some((centre(a), centre(b))) });
    }
    // Otsu: the cut that maximises the between-class variance of the (unsmoothed) histogram
    let total: f64 = h.iter().sum();
    let sum_all: f64 = h.iter().enumerate().map(|(b, c)| b as f64 * c).sum();
    let (mut w0, mut sum0, mut best, mut cut) = (0.0, 0.0, -1.0, 0usize);
    for (b, &c) in h.iter().enumerate() {
        w0 += c;
        sum0 += b as f64 * c;
        let w1 = total - w0;
        if w0 == 0.0 || w1 == 0.0 {
            continue;
        }
        let (m0, m1) = (sum0 / w0, (sum_all - sum0) / w1);
        let between = w0 * w1 * (m0 - m1).powi(2);
        if between > best {
            best = between;
            cut = b;
        }
    }
    Ok(Valley { threshold: lo + (cut as f64 + 1.0) * w, peaks: None })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    fn gauss(r: &mut Rng) -> f64 {
        let (u, v) = (r.next_f64().max(1e-300), r.next_f64());
        (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
    }

    fn inside(poly: &[(f64, f64)], p: (f64, f64)) -> bool {
        let mut c = false;
        let mut j = poly.len() - 1;
        for i in 0..poly.len() {
            let (a, b) = (poly[i], poly[j]);
            if (a.1 > p.1) != (b.1 > p.1) && p.0 < (b.0 - a.0) * (p.1 - a.1) / (b.1 - a.1) + a.0 {
                c = !c;
            }
            j = i;
        }
        c
    }

    #[test]
    fn the_wand_takes_the_population_it_starts_in_and_stops_at_the_saddle() {
        // two round populations close enough to share a saddle, one twice the size of the other
        let mut r = Rng::new(5);
        let (mut x, mut y, mut who) = (vec![], vec![], vec![]);
        for k in 0..6000 {
            let a = k % 3 != 0;
            let (cx, cy) = if a { (30.0, 40.0) } else { (52.0, 50.0) };
            x.push(cx + 6.0 * gauss(&mut r));
            y.push(cy + 6.0 * gauss(&mut r));
            who.push(a);
        }
        let w = wand_2d(&x, &y, [0.0, 100.0, 0.0, 100.0], Some((25.0, 35.0))).unwrap();
        assert!((w.peak.0 - 30.0).abs() < 3.0 && (w.peak.1 - 40.0).abs() < 3.0, "climbed to {:?}", w.peak);
        let got: Vec<bool> = x.iter().zip(&y).map(|(&a, &b)| inside(&w.polygon, (a, b))).collect();
        let tp = got.iter().zip(&who).filter(|(g, a)| **g && **a).count();
        let fp = got.iter().zip(&who).filter(|(g, a)| **g && !**a).count();
        let n_a = who.iter().filter(|&&a| a).count();
        eprintln!("recall {tp}/{n_a}, took {fp} of the other, saddle cells {}, {} vertices", w.saddle_cells, w.polygon.len());
        assert!(tp as f64 > 0.85 * n_a as f64, "recall {tp}/{n_a}");
        // the two overlap (3.7 SD apart): a split at the saddle takes a few percent of the smaller one
        assert!((fp as f64) < 0.08 * (who.len() - n_a) as f64, "took {fp} of the other population");
        assert!(w.saddle_cells > 0, "it stopped at the saddle, not only at the floor");
        assert!(w.polygon.len() >= 6 && w.polygon.len() < 80, "{} vertices", w.polygon.len());
        // started near the other population: it takes that one instead
        let w2 = wand_2d(&x, &y, [0.0, 100.0, 0.0, 100.0], Some((56.0, 53.0))).unwrap();
        assert!((w2.peak.0 - 52.0).abs() < 3.0, "{:?}", w2.peak);
        // no start: the highest peak (the larger population)
        assert!((wand_2d(&x, &y, [0.0, 100.0, 0.0, 100.0], None).unwrap().peak.0 - 30.0).abs() < 3.0);
        assert!(wand_2d(&x, &y, [0.0, 100.0, 0.0, 100.0], Some((200.0, 0.0))).is_err());
    }

    #[test]
    fn a_ring_of_cells_is_outlined_counter_clockwise_around_its_outside() {
        let n = 8;
        let mut r = vec![false; n * n];
        for j in 2..5 {
            for i in 1..6 {
                r[j * n + i] = true;
            }
        }
        let ring = outline(&r, n);
        assert_eq!(ring.len(), 2 * (5 + 3));
        assert!(ring.contains(&(1, 2)) && ring.contains(&(6, 5)));
    }

    #[test]
    fn the_valley_lies_between_two_peaks_and_otsu_splits_one() {
        let mut r = Rng::new(9);
        let v: Vec<f64> = (0..4000).map(|k| if k % 4 == 0 { 70.0 + 5.0 * gauss(&mut r) } else { 20.0 + 6.0 * gauss(&mut r) }).collect();
        let t = valley_1d(&v, 0.0, 100.0).unwrap();
        let (a, b) = t.peaks.unwrap();
        assert!((a - 20.0).abs() < 3.0 && (b - 70.0).abs() < 3.0, "{t:?}");
        assert!(t.threshold > 38.0 && t.threshold < 55.0, "{t:?}");
        let one: Vec<f64> = (0..4000).map(|_| 50.0 + 8.0 * gauss(&mut r)).collect();
        let o = valley_1d(&one, 0.0, 100.0).unwrap();
        assert!(o.peaks.is_none() && (o.threshold - 50.0).abs() < 5.0, "{o:?}");
        assert!(valley_1d(&[1.0], 0.0, 100.0).is_err());
    }
}
