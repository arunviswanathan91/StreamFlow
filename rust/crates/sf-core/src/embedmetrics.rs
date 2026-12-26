//! Quality measures for low-dimensional embeddings (t-SNE, UMAP). Coordinates of such embeddings are
//! arbitrary up to rotation and the optimiser's random path, so they cannot be compared with another
//! implementation directly; what can be compared is how well neighbourhoods are preserved.
//!
//! * [`trustworthiness`] (Venna & Kaski 2001; the same definition as scikit-learn's): the fraction of
//!   embedding-space neighbours that are really neighbours in the data, with intruders penalised by how
//!   far down the data-space ranking they sit. 1 = perfect, ~0.5 = random.
//! * [`knn_preservation`]: the average share of each point's `k` data-space neighbours that are also among
//!   its `k` nearest in the embedding.

fn sq_dists(x: &[f64], n: usize, d: usize, i: usize) -> Vec<f64> {
    let a = &x[i * d..(i + 1) * d];
    (0..n)
        .map(|j| {
            if j == i {
                f64::INFINITY // self is never its own neighbour
            } else {
                (0..d).map(|c| (a[c] - x[j * d + c]).powi(2)).sum()
            }
        })
        .collect()
}

fn order(dist: &[f64]) -> Vec<usize> {
    let mut idx: Vec<usize> = (0..dist.len()).collect();
    idx.sort_by(|&a, &b| dist[a].partial_cmp(&dist[b]).unwrap().then(a.cmp(&b)));
    idx
}

/// Trustworthiness of embedding `y` (`n x dy`) of data `x` (`n x dx`) for `k` neighbours. Needs `k < n/2`.
pub fn trustworthiness(x: &[f64], dx: usize, y: &[f64], dy: usize, n: usize, k: usize) -> Result<f64, String> {
    if x.len() != n * dx || y.len() != n * dy {
        return Err("matrix sizes do not match n".into());
    }
    if k == 0 || 2 * k >= n {
        return Err(format!("need 0 < k < n/2 (k={k}, n={n})"));
    }
    let mut penalty = 0.0;
    for i in 0..n {
        let ord_x = order(&sq_dists(x, n, dx, i)); // self last (infinite distance)
        let mut rank = vec![0usize; n]; // 1-based data-space rank of every other point
        for (r, &j) in ord_x.iter().take(n - 1).enumerate() {
            rank[j] = r + 1;
        }
        let ord_y = order(&sq_dists(y, n, dy, i));
        for &j in ord_y.iter().take(k) {
            if rank[j] > k {
                penalty += (rank[j] - k) as f64;
            }
        }
    }
    let (nf, kf) = (n as f64, k as f64);
    Ok(1.0 - 2.0 / (nf * kf * (2.0 * nf - 3.0 * kf - 1.0)) * penalty)
}

/// Mean fraction of each point's `k` nearest data neighbours that are also `k`-nearest in the embedding.
pub fn knn_preservation(x: &[f64], dx: usize, y: &[f64], dy: usize, n: usize, k: usize) -> Result<f64, String> {
    if x.len() != n * dx || y.len() != n * dy || k == 0 || k >= n {
        return Err("bad arguments".into());
    }
    let mut total = 0.0;
    for i in 0..n {
        let a: std::collections::HashSet<usize> = order(&sq_dists(x, n, dx, i)).into_iter().take(k).collect();
        let hits = order(&sq_dists(y, n, dy, i)).into_iter().take(k).filter(|j| a.contains(j)).count();
        total += hits as f64 / k as f64;
    }
    Ok(total / n as f64)
}

// ---- map quality report for real maps (subsampled, multithreaded) -------------------------------------------------

/// Everything a user (or an agent) should know before reading a map.
#[derive(Debug, Clone)]
pub struct MapQuality {
    pub k: usize,
    /// Events whose neighbourhoods were scored exactly (a seeded subsample).
    pub queries: usize,
    /// Venna & Kaski trustworthiness, estimated from the queries (1 = no false neighbours on the map).
    pub trustworthiness: f64,
    /// The mirror measure: 1 = no true neighbours torn apart on the map.
    pub continuity: f64,
    /// Mean share of each query's `k` data neighbours that are also its `k` map neighbours.
    pub preservation: f64,
    /// What `preservation` would be for a random map, `k / (n - 1)`.
    pub chance: f64,
    /// Per-event reliability in 0..1 (Venna et al. 2010 local precision/recall; raw per event, not smoothed).
    pub reliability: Vec<f32>,
    /// Share of events below [`UNRELIABLE`].
    pub unreliable_share: f64,
    /// Sample mixing (normalised LISI, Korsunsky 2019): `(on the map, in the data)`; 1 = as mixed as the sample
    /// shares allow, 0 = every neighbourhood from one sample. `None` with one sample.
    pub mixing: Option<(f64, f64)>,
    /// Plain-language findings, worst first.
    pub notes: Vec<String>,
}

/// Reliability below which a map region is shaded.
pub const UNRELIABLE: f32 = 0.4;

fn sq(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(x, y)| (x - y) * (x - y)).sum()
}

/// Run `f(i)` for every index in parallel and collect the results in order.
fn par_map<T: Send>(m: usize, f: impl Fn(usize) -> T + Sync) -> Vec<T> {
    let threads = std::thread::available_parallelism().map_or(1, |p| p.get()).min(16).max(1);
    let chunk = m.div_ceil(threads).max(1);
    let f = &f;
    std::thread::scope(|s| {
        let handles: Vec<_> = (0..m).step_by(chunk).map(|start| s.spawn(move || (start..(start + chunk).min(m)).map(f).collect::<Vec<T>>())).collect();
        handles.into_iter().flat_map(|h| h.join().expect("map quality worker")).collect()
    })
}

/// Trustworthiness, continuity and kNN preservation estimated exactly for each of `queries` (seeded) against all
/// `n` events. Each query costs `O(n (dx + dy + k))`, so the estimate is cheap on real maps and unbiased.
pub fn neighbourhood_scores(x: &[f64], dx: usize, y: &[f64], dy: usize, n: usize, k: usize, queries: usize, seed: u64) -> Result<(f64, f64, f64, usize), String> {
    if x.len() != n * dx || y.len() != n * dy {
        return Err("matrix sizes do not match n".into());
    }
    if k == 0 || 2 * k >= n {
        return Err(format!("need 0 < k < n/2 (k={k}, n={n})"));
    }
    let q: Vec<usize> = if queries >= n { (0..n).collect() } else { crate::rng::Rng::new(seed).choose_sorted(n, queries) };
    let per: Vec<(f64, f64, f64)> = par_map(q.len(), |qi| {
        let i = q[qi];
        let dxs: Vec<f64> = (0..n).map(|j| if j == i { f64::INFINITY } else { sq(&x[i * dx..(i + 1) * dx], &x[j * dx..(j + 1) * dx]) }).collect();
        let dys: Vec<f64> = (0..n).map(|j| if j == i { f64::INFINITY } else { sq(&y[i * dy..(i + 1) * dy], &y[j * dy..(j + 1) * dy]) }).collect();
        let knn_of = |d: &[f64]| -> Vec<usize> {
            let mut idx: Vec<usize> = (0..n).filter(|&j| j != i).collect();
            let cmp = |a: &usize, b: &usize| d[*a].total_cmp(&d[*b]).then(a.cmp(b));
            idx.select_nth_unstable_by(k - 1, cmp);
            idx.truncate(k);
            idx
        };
        // rank of j around i in a space = 1 + number of points strictly closer (ties broken by index, as `order`)
        let rank = |d: &[f64], j: usize| -> usize { 1 + (0..n).filter(|&m| m != i && (d[m] < d[j] || (d[m] == d[j] && m < j))).count() };
        let (nx, ny) = (knn_of(&dxs), knn_of(&dys));
        let sx: std::collections::HashSet<usize> = nx.iter().copied().collect();
        let mut trust_pen = 0.0;
        let mut cont_pen = 0.0;
        let mut hits = 0usize;
        for &j in &ny {
            if sx.contains(&j) {
                hits += 1;
            } else {
                trust_pen += (rank(&dxs, j) - k) as f64;
            }
        }
        let sy: std::collections::HashSet<usize> = ny.iter().copied().collect();
        for &j in &nx {
            if !sy.contains(&j) {
                cont_pen += (rank(&dys, j) - k) as f64;
            }
        }
        (trust_pen, cont_pen, hits as f64 / k as f64)
    });
    let (nf, kf, qf) = (n as f64, k as f64, q.len() as f64);
    let norm = 2.0 / (qf * kf * (2.0 * nf - 3.0 * kf - 1.0));
    let t = 1.0 - norm * per.iter().map(|p| p.0).sum::<f64>();
    let c = 1.0 - norm * per.iter().map(|p| p.1).sum::<f64>();
    let pres = per.iter().map(|p| p.2).sum::<f64>() / qf;
    Ok((t, c, pres, q.len()))
}

/// Per-event reliability (Venna et al. 2010, JMLR 11:451): precision = share of an event's `k` map neighbours among
/// its `5k` data neighbours, recall = share of its `k` data neighbours among its `5k` map neighbours (the wide
/// neighbourhood is needed: which cells are the very nearest is mostly noise, so even a good map scores ~1/3 with
/// `k` on both sides); raw = their mean, then averaged over the event and its `k` map neighbours. Returns scores
/// for the events `idx` (computed among those events only).
fn reliability_on(x: &[f64], dx: usize, y: &[f64], dy: usize, idx: &[usize], k: usize) -> Result<Vec<f32>, String> {
    let m = idx.len();
    let wide = (5 * k).min(m - 1);
    let sub = |v: &[f64], d: usize| -> Vec<f64> { idx.iter().flat_map(|&i| v[i * d..(i + 1) * d].iter().copied()).collect() };
    let (xs, ys) = (sub(x, dx), sub(y, dy));
    let nx = crate::graphcluster::knn(&xs, m, dx, wide)?;
    let ny = crate::graphcluster::knn(&ys, m, dy, wide)?;
    // Not smoothed over map neighbours: a misplaced event's map neighbours are mostly well-placed events of other
    // populations, so smoothing would hide exactly the events the score is there to show.
    let raw: Vec<f64> = par_map(m, |i| {
        let xw = &nx[i * wide..(i + 1) * wide];
        let yw = &ny[i * wide..(i + 1) * wide];
        let prec = yw[..k].iter().filter(|j| xw.contains(j)).count() as f64 / k as f64;
        let rec = xw[..k].iter().filter(|j| yw.contains(j)).count() as f64 / k as f64;
        (prec + rec) / 2.0
    });
    Ok(raw.into_iter().map(|r| r as f32).collect())
}

/// Mean LISI of `labels` over neighbourhoods in `v` (Korsunsky et al. 2019: Gaussian weights on unsquared distances
/// to the `3 * perplexity` nearest points, self included, calibrated to the perplexity by bisection; LISI = 1 / sum
/// of squared label shares).
fn mean_lisi(v: &[f64], d: usize, labels: &[usize], perplexity: f64) -> Result<f64, String> {
    let m = labels.len();
    if m < 2 {
        return Err("neighbours need at least 2 points".into());
    }
    let kk = ((3.0 * perplexity) as usize).min(m - 1);
    let nn = crate::graphcluster::knn(v, m, d, kk)?;
    let n_labels = labels.iter().max().map_or(0, |&l| l + 1);
    let target = perplexity.ln();
    let vals: Vec<f64> = par_map(m, |i| {
        // self (distance 0) plus the kk neighbours
        let mut dist = vec![0.0];
        let mut lab = vec![labels[i]];
        for &j in &nn[i * kk..(i + 1) * kk] {
            dist.push(sq(&v[i * d..(i + 1) * d], &v[j as usize * d..(j as usize + 1) * d]).sqrt());
            lab.push(labels[j as usize]);
        }
        let weights = |beta: f64| -> Vec<f64> {
            let w: Vec<f64> = dist.iter().map(|&x| (-x * beta).exp()).collect();
            let s: f64 = w.iter().sum();
            w.iter().map(|x| x / s).collect()
        };
        let entropy = |w: &[f64]| -> f64 { -w.iter().filter(|&&p| p > 0.0).map(|p| p * p.ln()).sum::<f64>() };
        let (mut lo, mut hi, mut beta) = (0.0f64, f64::INFINITY, 1.0f64);
        let mut w = weights(beta);
        for _ in 0..60 {
            let h = entropy(&w);
            if (h - target).abs() < 1e-5 {
                break;
            }
            if h > target {
                lo = beta;
                beta = if hi.is_finite() { (beta + hi) / 2.0 } else { beta * 2.0 };
            } else {
                hi = beta;
                beta = (beta + lo) / 2.0;
            }
            w = weights(beta);
        }
        let mut share = vec![0.0; n_labels];
        for (wi, &l) in w.iter().zip(&lab) {
            share[l] += wi;
        }
        1.0 / share.iter().map(|s| s * s).sum::<f64>()
    });
    Ok(vals.iter().sum::<f64>() / m as f64)
}

/// The full quality report of a map `y` (`n x 2`) of data `x` (`n x dx`); `labels` = sample of each event (for
/// mixing). Seeded: the same inputs give the same report.
pub fn map_quality(x: &[f64], dx: usize, y: &[f64], n: usize, labels: Option<&[usize]>, seed: u64) -> Result<MapQuality, String> {
    const K: usize = 15;
    const QUERIES: usize = 1000;
    const SCORED: usize = 10_000;
    if n < 4 * K {
        return Err(format!("too few events ({n}) to judge the map"));
    }
    let (trustworthiness, continuity, preservation, queries) = neighbourhood_scores(x, dx, y, 2, n, K, QUERIES, seed)?;
    let chance = K as f64 / (n as f64 - 1.0);

    // reliability on a seeded subsample; every other event takes the score of its nearest scored event on the map
    let scored: Vec<usize> = if n <= SCORED { (0..n).collect() } else { crate::rng::Rng::new(seed ^ 0x5EED).choose_sorted(n, SCORED) };
    let rel_sub = reliability_on(x, dx, y, 2, &scored, K)?;
    let reliability: Vec<f32> = if scored.len() == n {
        rel_sub.clone()
    } else {
        let grid = Grid2::new(y, &scored);
        let mut out = vec![0f32; n];
        for (s, &i) in scored.iter().enumerate() {
            out[i] = rel_sub[s];
        }
        let fill: Vec<f32> = par_map(n, |i| rel_sub[grid.nearest(y[2 * i], y[2 * i + 1])]);
        for i in 0..n {
            if scored.binary_search(&i).is_err() {
                out[i] = fill[i];
            }
        }
        out
    };
    let unreliable_share = reliability.iter().filter(|&&r| r < UNRELIABLE).count() as f64 / n as f64;

    let mixing = match labels {
        Some(l) if l.len() == n => {
            let sub_l: Vec<usize> = scored.iter().map(|&i| l[i]).collect();
            let n_lab = sub_l.iter().max().map_or(0, |&m| m + 1);
            let mut count = vec![0usize; n_lab];
            for &v in &sub_l {
                count[v] += 1;
            }
            let present = count.iter().filter(|&&c| c > 0).count();
            if present < 2 {
                None
            } else {
                let ideal = 1.0 / count.iter().map(|&c| (c as f64 / sub_l.len() as f64).powi(2)).sum::<f64>();
                let sub = |v: &[f64], d: usize| -> Vec<f64> { scored.iter().flat_map(|&i| v[i * d..(i + 1) * d].iter().copied()).collect() };
                let on_map = mean_lisi(&sub(y, 2), 2, &sub_l, 30.0)?;
                let in_data = mean_lisi(&sub(x, dx), dx, &sub_l, 30.0)?;
                let norm = |v: f64| ((v - 1.0) / (ideal - 1.0)).clamp(0.0, 1.0);
                Some((norm(on_map), norm(in_data)))
            }
        }
        _ => None,
    };

    let mut notes = Vec::new();
    if preservation < (10.0 * chance).max(0.05) {
        notes.push(format!("Neighbourhoods are largely lost: only {:.0}% of each event's {K} nearest neighbours stay its neighbours on the map (random would be {:.1}%). Do not read structure from this map.", 100.0 * preservation, 100.0 * chance));
    } else if preservation < 0.35 {
        notes.push(format!("{:.0}% of each event's {K} nearest neighbours stay neighbours on the map ({:.1}% by chance); this is usual for t-SNE/UMAP: islands are meaningful, exact positions inside them are not.", 100.0 * preservation, 100.0 * chance));
    }
    if trustworthiness < 0.85 {
        notes.push(format!("Trustworthiness {trustworthiness:.3} is LOW: the map puts unrelated cells side by side; clusters that touch on the map may not be similar."));
    } else if trustworthiness < 0.92 {
        notes.push(format!("Trustworthiness {trustworthiness:.3} is moderate: some neighbours on the map are not neighbours in the data."));
    }
    if continuity < 0.85 {
        notes.push(format!("Continuity {continuity:.3} is low: one population may appear as several separate islands."));
    }
    if unreliable_share > 0.10 {
        notes.push(format!("{:.0}% of events sit in unreliable regions (reliability < {UNRELIABLE}); they are shaded on the map.", 100.0 * unreliable_share));
    }
    if let Some((m, d)) = mixing {
        if m < 0.3 {
            notes.push(if d < 0.3 {
                format!("Samples separate on the map (mixing {m:.2}) and already in the data ({d:.2}): a real difference between samples, or a batch effect; check before comparing.")
            } else {
                format!("Samples separate on the map (mixing {m:.2}) more than in the data ({d:.2}): the map exaggerates differences between samples.")
            });
        } else if d - m > 0.25 {
            notes.push(format!("Samples are less mixed on the map ({m:.2}) than in the data ({d:.2})."));
        }
    }
    Ok(MapQuality { k: K, queries, trustworthiness, continuity, preservation, chance, reliability, unreliable_share, mixing, notes })
}

/// A uniform grid over 2-D points for nearest-point lookups.
struct Grid2<'a> {
    y: &'a [f64],
    pts: &'a [usize],
    x0: f64,
    y0: f64,
    cell: f64,
    nx: usize,
    ny: usize,
    cells: Vec<Vec<u32>>,
}

impl<'a> Grid2<'a> {
    fn new(y: &'a [f64], pts: &'a [usize]) -> Grid2<'a> {
        let (mut x0, mut x1, mut y0, mut y1) = (f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY);
        for &i in pts {
            x0 = x0.min(y[2 * i]);
            x1 = x1.max(y[2 * i]);
            y0 = y0.min(y[2 * i + 1]);
            y1 = y1.max(y[2 * i + 1]);
        }
        let side = (pts.len() as f64).sqrt().ceil().max(1.0);
        let cell = ((x1 - x0).max(y1 - y0) / side).max(1e-12);
        let nx = ((x1 - x0) / cell) as usize + 1;
        let ny = ((y1 - y0) / cell) as usize + 1;
        let mut cells = vec![Vec::new(); nx * ny];
        for (s, &i) in pts.iter().enumerate() {
            let cx = (((y[2 * i] - x0) / cell) as usize).min(nx - 1);
            let cy = (((y[2 * i + 1] - y0) / cell) as usize).min(ny - 1);
            cells[cy * nx + cx].push(s as u32);
        }
        Grid2 { y, pts, x0, y0, cell, nx, ny, cells }
    }

    /// Index (into `pts`) of the nearest point to `(px, py)`.
    fn nearest(&self, px: f64, py: f64) -> usize {
        let cx = (((px - self.x0) / self.cell).max(0.0) as usize).min(self.nx - 1) as i64;
        let cy = (((py - self.y0) / self.cell).max(0.0) as usize).min(self.ny - 1) as i64;
        let (mut best, mut bd) = (0usize, f64::INFINITY);
        for r in 0..(self.nx.max(self.ny) as i64) {
            for gy in (cy - r).max(0)..=(cy + r).min(self.ny as i64 - 1) {
                for gx in (cx - r).max(0)..=(cx + r).min(self.nx as i64 - 1) {
                    if (gx - cx).abs() != r && (gy - cy).abs() != r {
                        continue; // only the ring at distance r
                    }
                    for &s in &self.cells[gy as usize * self.nx + gx as usize] {
                        let i = self.pts[s as usize];
                        let d = (self.y[2 * i] - px).powi(2) + (self.y[2 * i + 1] - py).powi(2);
                        if d < bd {
                            bd = d;
                            best = s as usize;
                        }
                    }
                }
            }
            // any point beyond ring r is at least r * cell away
            if bd.is_finite() && (r as f64 * self.cell).powi(2) >= bd {
                break;
            }
        }
        best
    }
}

#[cfg(test)]
mod quality_tests {
    use super::*;

    fn test_blobs(n_per: usize, centers: &[[f64; 3]], seed: u64) -> Vec<f64> {
        let mut rng = crate::rng::Rng::new(seed);
        let mut g = || {
            // Box-Muller
            let (u, v) = (rng.next_f64().max(1e-12), rng.next_f64());
            (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
        };
        centers.iter().flat_map(|c| (0..n_per).flat_map(|_| [c[0] + g(), c[1] + g(), c[2] + g()]).collect::<Vec<_>>()).collect()
    }


    #[test]
    fn the_subsample_estimate_equals_the_exact_measure_when_every_event_is_a_query() {
        let x = test_blobs(60, &[[0.0, 0.0, 0.0], [6.0, 0.0, 0.0], [0.0, 6.0, 3.0]], 1);
        let n = 180;
        let y: Vec<f64> = x.chunks(3).flat_map(|p| [p[0] + 0.3 * p[2], p[1]]).collect();
        let (t, _, pres, q) = neighbourhood_scores(&x, 3, &y, 2, n, 10, 10_000, 0).unwrap();
        assert_eq!(q, n);
        assert!((t - trustworthiness(&x, 3, &y, 2, n, 10).unwrap()).abs() < 1e-12);
        assert!((pres - knn_preservation(&x, 3, &y, 2, n, 10).unwrap()).abs() < 1e-12);
        // and a 60-query estimate is close to it
        let (t60, ..) = neighbourhood_scores(&x, 3, &y, 2, n, 10, 60, 5).unwrap();
        assert!((t60 - t).abs() < 0.03, "{t60} vs {t}");
    }

    #[test]
    fn an_identity_map_is_perfect_and_a_scattered_blob_is_flagged() {
        let n_per = 150;
        let mut x = test_blobs(n_per, &[[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [0.0, 10.0, 0.0]], 2);
        // a thin third dimension, so dropping it is (almost) no loss
        x.iter_mut().skip(2).step_by(3).for_each(|z| *z *= 0.02);
        let n = 3 * n_per;
        let ident: Vec<f64> = x.chunks(3).flat_map(|p| [p[0], p[1]]).collect();
        let q = map_quality(&x, 3, &ident, n, None, 1).unwrap();
        assert!(q.trustworthiness > 0.97 && q.continuity > 0.97, "{q:?}");
        // scatter the third blob at random over the map
        let mut rng = crate::rng::Rng::new(9);
        let mut bad = ident.clone();
        for i in 2 * n_per..n {
            bad[2 * i] = rng.next_f64() * 14.0 - 2.0;
            bad[2 * i + 1] = rng.next_f64() * 14.0 - 2.0;
        }
        let q = map_quality(&x, 3, &bad, n, None, 1).unwrap();
        let mean = |r: std::ops::Range<usize>| r.clone().map(|i| q.reliability[i] as f64).sum::<f64>() / r.len() as f64;
        let (good, scattered) = (mean(0..2 * n_per), mean(2 * n_per..n));
        assert!(good > 2.0 * scattered, "faithful {good} vs scattered {scattered}");
        assert!(q.trustworthiness < 0.97);
    }

    #[test]
    fn mixing_tells_segregated_from_interleaved_samples() {
        let n_per = 200;
        let x = test_blobs(n_per, &[[0.0, 0.0, 0.0], [8.0, 0.0, 0.0]], 3);
        let n = 2 * n_per;
        let y: Vec<f64> = x.chunks(3).flat_map(|p| [p[0], p[1]]).collect();
        // sample = blob: fully segregated, in the data and on the map
        let seg: Vec<usize> = (0..n).map(|i| i / n_per).collect();
        let (m, d) = map_quality(&x, 3, &y, n, Some(&seg), 1).unwrap().mixing.unwrap();
        assert!(m < 0.1 && d < 0.1, "{m} {d}");
        // samples alternate: interleaved everywhere
        let mix: Vec<usize> = (0..n).map(|i| i % 2).collect();
        let (m, d) = map_quality(&x, 3, &y, n, Some(&mix), 1).unwrap().mixing.unwrap();
        assert!(m > 0.8 && d > 0.8, "{m} {d}");
    }

    #[test]
    fn the_grid_finds_the_true_nearest_point() {
        let mut rng = crate::rng::Rng::new(4);
        let y: Vec<f64> = (0..400).map(|_| rng.next_f64() * 10.0).collect();
        let pts: Vec<usize> = (0..200).step_by(3).collect();
        let g = Grid2::new(&y, &pts);
        for _ in 0..200 {
            let (px, py) = (rng.next_f64() * 12.0 - 1.0, rng.next_f64() * 12.0 - 1.0);
            let brute = (0..pts.len()).min_by(|&a, &b| {
                let da = (y[2 * pts[a]] - px).powi(2) + (y[2 * pts[a] + 1] - py).powi(2);
                let db = (y[2 * pts[b]] - px).powi(2) + (y[2 * pts[b] + 1] - py).powi(2);
                da.total_cmp(&db)
            }).unwrap();
            let got = g.nearest(px, py);
            let d = |s: usize| (y[2 * pts[s]] - px).powi(2) + (y[2 * pts[s] + 1] - py).powi(2);
            assert!((d(got) - d(brute)).abs() < 1e-12);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_isometric_embedding_is_perfectly_trustworthy() {
        let x: Vec<f64> = (0..40).flat_map(|i| [i as f64, (i * i % 7) as f64]).collect();
        // rotate by 90 degrees and translate: all distances preserved
        let y: Vec<f64> = x.chunks(2).flat_map(|p| [-p[1] + 3.0, p[0] - 1.0]).collect();
        assert_eq!(trustworthiness(&x, 2, &y, 2, 40, 5).unwrap(), 1.0);
        assert_eq!(knn_preservation(&x, 2, &y, 2, 40, 5).unwrap(), 1.0);
    }

    #[test]
    fn a_hand_computed_intruder_penalty() {
        // data on a line 0,1,2,3,4,5 (n=6, k=1). Embedding swaps point 1 and 3 positions: y = 0,3,2,1,4,5
        let x = [0.0, 1.0, 2.0, 3.0, 4.0, 5.0];
        let y = [0.0, 3.0, 2.0, 1.0, 4.0, 5.0];
        // nearest in y to each point i: 0->{3 (|0-1|=1)} data rank of 3 around 0 is 3 -> penalty 2
        // 1(y=3): pt2 and pt4 tie at distance 1 -> lower index pt2; around x=1 pt0 and pt2 tie at distance 1, so by index pt0 is rank 1 and pt2 rank 2 -> penalty 1
        // 2(y=2): y=1 (pt3) and y=3 (pt1) tie -> pt1; data rank of 1 around 2 is 1 -> 0
        // 3(y=1): nearest y=0 (pt0) / y=2 (pt2) tie -> pt0; data rank of 0 around 3 (x=3): order 2,4,1,5,0 -> rank 5 -> penalty 4
        // 4(y=4): y=5 (pt5) and y=3 (pt1) tie -> pt1; data rank of 1 around 4: 3,5,2,1.. wait order 3,5,2,1,0 -> rank 4 -> penalty 3
        // 5(y=5): y=4 -> pt4, rank 1 -> 0
        let penalty = 2.0 + 1.0 + 0.0 + 4.0 + 3.0 + 0.0;
        let want = 1.0 - 2.0 / (6.0 * 1.0 * (12.0 - 3.0 - 1.0)) * penalty;
        let got = trustworthiness(&x, 1, &y, 1, 6, 1).unwrap();
        assert!((got - want).abs() < 1e-12, "{got} vs {want}");
    }

    #[test]
    fn bad_arguments_are_errors() {
        let x = [0.0; 10];
        assert!(trustworthiness(&x, 1, &x, 1, 10, 5).is_err(), "k must be < n/2");
        assert!(trustworthiness(&x, 1, &x[..9], 1, 10, 2).is_err());
        assert!(knn_preservation(&x, 1, &x, 1, 10, 0).is_err());
    }
}
