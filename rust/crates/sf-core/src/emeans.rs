//! e-means (Bessa et al. 2026, arXiv 2611.09501): k-means whose centres follow small random batches by a moving
//! average, with a step that shrinks along a cosine and centres that do nothing moved to where they are needed.
//!
//! After `faiss/contrib/e_means` (MIT, Copyright (c) Meta Platforms, Inc. and affiliates; see NOTICE): the batch and
//! step rules, the moving averages and the revival are those of its FAISS 1.16.1 release. Two things differ. The
//! original closes with the means of its last pass, which needs bookkeeping for the centres moved during it; here the
//! run ends with ordinary full passes over all rows, so the labels are exactly the nearest centres. And several starts
//! are always made: with a few clusters a single one can end badly (measured on real cytometry files).
//!
//! The rules were fitted by its authors for 256 clusters and more; the starts and the closing passes carry it below.
//! Seeded: the same `(data, k, seed)` gives the same result on any number of threads.

use crate::kmeans::KMeans;
use crate::rng::Rng;

/// How a run is made. `Default` is what the app uses.
#[derive(Debug, Clone, Copy)]
pub struct Params {
    /// Passes over the data in each start.
    pub passes: usize,
    /// Independent starts; the one with the lowest loss is kept.
    pub starts: usize,
    /// At most this many ordinary k-means passes on the kept start (it stops when no row changes its centre).
    pub closing: usize,
    pub seed: u64,
}

impl Default for Params {
    fn default() -> Params {
        Params { passes: 5, starts: 10, closing: 25, seed: 1 }
    }
}

/// Batches between two looks for centres to move.
const REVIVE_EVERY: usize = 5;
/// A centre may move if taking it away costs less than this share of the median cost.
const REMOVAL_SHARE: f64 = 0.3;
/// Rows per piece of a full pass; fixed, so sums do not depend on the number of threads.
const PIECE: usize = 4096;

/// The batch size and first step for `n` rows, `d` channels, `k` clusters and `t` passes.
pub fn recipe(n: usize, d: usize, k: usize, t: usize) -> (usize, f64) {
    let (nf, kf, tf) = (n as f64, k as f64, t as f64);
    let raw = |c: f64| c * kf.powf(0.134749) * nf.powf(0.876473) * tf.powf(0.813344);
    let batch = if d <= 16 { round_power_of_two(raw(0.00439175)).min(n / 2) } else { round_power_of_two(raw(0.035134)).min(round_power_of_two(nf / 2.0)) };
    let batch = batch.clamp(1, n.max(1));
    let step = 0.8244 * kf.powf(-0.4617) * (batch as f64).powf(0.9003) * nf.powf(-0.4498) * tf.powf(-0.1057);
    (batch, step.clamp(1e-4, 1.0))
}

fn round_power_of_two(v: f64) -> usize {
    if v <= 1.0 {
        return 1;
    }
    let low = 2f64.powi(v.log2().floor() as i32);
    if v / low < 2.0 * low / v { low as usize } else { 2 * low as usize }
}

fn dist2(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| (x - y) * (x - y)).sum()
}

/// The nearest centre, its squared distance and that of the second nearest (ties to the lower index).
fn nearest_two(row: &[f32], centres: &[f32], d: usize) -> (usize, f32, f32) {
    let (mut at, mut one, mut two) = (0, f32::INFINITY, f32::INFINITY);
    for (c, centre) in centres.chunks_exact(d).enumerate() {
        let v = dist2(row, centre);
        if v < one {
            (at, one, two) = (c, v, one);
        } else if v < two {
            two = v;
        }
    }
    (at, one, two)
}

/// `data` is `n x d` row-major.
pub fn emeans(data: &[f64], n: usize, d: usize, k: usize, p: &Params) -> Result<KMeans, String> {
    if d == 0 || data.len() != n * d {
        return Err(format!("e-means: data length {} is not {n} x {d}", data.len()));
    }
    if k == 0 || k > n {
        return Err(format!("e-means: need 1 <= k <= n, got k={k}, n={n}"));
    }
    let x: Vec<f32> = data.iter().map(|&v| v as f32).collect();
    if x.iter().any(|v| !v.is_finite()) {
        return Err("e-means: data contains NaN or infinite values".into());
    }
    let threads = std::thread::available_parallelism().map_or(1, |t| t.get()).min(16);
    let mut best: Option<(f64, Vec<f32>)> = None;
    let starts: Vec<u64> = (0..p.starts.max(1) as u64).collect();
    for group in starts.chunks(threads) {
        let ends: Vec<Vec<f32>> = std::thread::scope(|s| {
            let runs: Vec<_> = group.iter().map(|&i| { let x = &x; s.spawn(crate::cancel::carry(move || one_start(x, n, d, k, p.passes.max(1), p.seed.wrapping_mul(1_000_003).wrapping_add(i)))) }).collect();
            runs.into_iter().map(|r| r.join().unwrap_or_else(|e| std::panic::resume_unwind(e))).collect()
        });
        for centres in ends {
            let loss = full_pass(&x, d, k, &centres, threads).loss;
            if best.as_ref().is_none_or(|b| loss < b.0) {
                best = Some((loss, centres));
            }
        }
    }
    let mut centres = best.expect("at least one start").1;
    let mut pass = full_pass(&x, d, k, &centres, threads);
    for _ in 0..p.closing.max(1) {
        crate::cancel::here();
        for c in 0..k {
            if pass.counts[c] > 0 {
                for j in 0..d {
                    centres[c * d + j] = (pass.sums[c * d + j] / pass.counts[c] as f64) as f32;
                }
            } else {
                // a centre without rows starts again at the row farthest from its own centre
                let far = (0..n).max_by(|&a, &b| pass.dist[a].total_cmp(&pass.dist[b])).unwrap();
                centres[c * d..(c + 1) * d].copy_from_slice(&x[far * d..(far + 1) * d]);
                pass.dist[far] = 0.0;
            }
        }
        let next = full_pass(&x, d, k, &centres, threads);
        let same = next.labels == pass.labels;
        pass = next;
        if same {
            break;
        }
    }
    Ok(KMeans { labels: pass.labels, centers: centres.iter().map(|&v| v as f64).collect(), inertia: pass.loss })
}

struct Pass {
    labels: Vec<usize>,
    dist: Vec<f32>,
    sums: Vec<f64>,
    counts: Vec<usize>,
    loss: f64,
}

/// Every row to its nearest centre, with the sum and count of each centre's rows.
fn full_pass(x: &[f32], d: usize, k: usize, centres: &[f32], threads: usize) -> Pass {
    let pieces: Vec<&[f32]> = x.chunks(PIECE * d).collect();
    let one = |piece: &[f32]| {
        let mut p = Pass { labels: Vec::with_capacity(PIECE), dist: Vec::with_capacity(PIECE), sums: vec![0.0; k * d], counts: vec![0; k], loss: 0.0 };
        for row in piece.chunks_exact(d) {
            let (c, v, _) = nearest_two(row, centres, d);
            p.labels.push(c);
            p.dist.push(v);
            p.loss += v as f64;
            p.counts[c] += 1;
            for (s, &v) in p.sums[c * d..(c + 1) * d].iter_mut().zip(row) {
                *s += v as f64;
            }
        }
        p
    };
    let share = pieces.len().div_ceil(threads.max(1)).max(1);
    let parts: Vec<Pass> = std::thread::scope(|s| {
        let runs: Vec<_> = pieces.chunks(share).map(|ps| s.spawn(move || ps.iter().map(|p| one(p)).collect::<Vec<_>>())).collect();
        runs.into_iter().flat_map(|r| r.join().unwrap_or_else(|e| std::panic::resume_unwind(e))).collect()
    });
    let mut out = Pass { labels: Vec::with_capacity(x.len() / d), dist: Vec::with_capacity(x.len() / d), sums: vec![0.0; k * d], counts: vec![0; k], loss: 0.0 };
    for p in parts {
        out.labels.extend(p.labels);
        out.dist.extend(p.dist);
        out.loss += p.loss;
        out.sums.iter_mut().zip(&p.sums).for_each(|(a, b)| *a += b);
        out.counts.iter_mut().zip(&p.counts).for_each(|(a, b)| *a += b);
    }
    out
}

/// The moving averages of one start.
struct State {
    d: usize,
    centres: Vec<f32>,
    /// Rows held, as a moving average.
    mass: Vec<f64>,
    /// The spread along each centre's longest axis (`k x d`), and that axis as a unit vector.
    spread: Vec<f64>,
    axes: Vec<f32>,
    /// What taking the centre away would cost: its rows' distance to their second centre, less that to it.
    removal: Vec<f64>,
}

fn one_start(x: &[f32], n: usize, d: usize, k: usize, passes: usize, seed: u64) -> Vec<f32> {
    let mut rng = Rng::new(seed);
    let (batch, first_step) = recipe(n, d, k, passes);
    let mut order: Vec<usize> = (0..n).collect();
    shuffle(&mut order, &mut rng);
    let mut s = State {
        d,
        centres: order[..k].iter().flat_map(|&i| x[i * d..(i + 1) * d].iter().copied()).collect(),
        mass: vec![2f64.powi(-16); k],
        spread: vec![0.0; k * d],
        axes: Vec::with_capacity(k * d),
        removal: vec![0.0; k],
    };
    for _ in 0..k {
        let v: Vec<f64> = (0..d).map(|_| (-2.0 * (1.0 - rng.next_f64()).ln()).sqrt() * (std::f64::consts::TAU * rng.next_f64()).cos()).collect();
        let len = v.iter().map(|a| a * a).sum::<f64>().sqrt().max(1e-300);
        s.axes.extend(v.iter().map(|a| (a / len) as f32));
    }
    let total = passes * n.div_ceil(batch);
    let (mut sums, mut counts) = (vec![0f64; k * d], vec![0usize; k]);
    let (mut spread, mut removal) = (vec![0f64; k * d], vec![0f64; k]);
    let mut away = vec![0f32; d];
    let mut step = 0;
    for _ in 0..passes {
        shuffle(&mut order, &mut rng);
        for rows in order.chunks(batch) {
            crate::cancel::here();
            sums.fill(0.0);
            counts.fill(0);
            spread.fill(0.0);
            removal.fill(0.0);
            for &i in rows {
                let row = &x[i * d..(i + 1) * d];
                let (c, one, two) = nearest_two(row, &s.centres, d);
                counts[c] += 1;
                if k > 1 {
                    removal[c] += (two - one) as f64;
                }
                let at = c * d..(c + 1) * d;
                let mut along = 0f32;
                for (((a, v), m), u) in away.iter_mut().zip(row).zip(&s.centres[at.clone()]).zip(&s.axes[at.clone()]) {
                    *a = v - m;
                    along += *a * u;
                }
                for (((t, w), v), a) in sums[at.clone()].iter_mut().zip(&mut spread[at]).zip(row).zip(&away) {
                    *t += *v as f64;
                    *w += (along * a) as f64;
                }
            }
            let part = step as f64 / total as f64;
            let alpha = first_step * (0.1 + 0.9 * 0.5 * (1.0 + (std::f64::consts::PI * part).cos()));
            s.follow(alpha, &sums, &counts, &spread, &removal);
            step += 1;
            if step % REVIVE_EVERY == 0 && k > 1 {
                s.revive();
            }
        }
    }
    s.centres
}

fn shuffle(v: &mut [usize], rng: &mut Rng) {
    for i in (1..v.len()).rev() {
        v.swap(i, rng.below(i + 1));
    }
}

impl State {
    /// Every average takes `alpha` of the batch and keeps the rest of what it was.
    fn follow(&mut self, alpha: f64, sums: &[f64], counts: &[usize], spread: &[f64], removal: &[f64]) {
        let (d, keep) = (self.d, 1.0 - alpha);
        for c in 0..counts.len() {
            let at = c * d..(c + 1) * d;
            self.removal[c] = keep * self.removal[c] + alpha * removal[c];
            for (a, b) in self.spread[at.clone()].iter_mut().zip(&spread[at.clone()]) {
                *a = keep * *a + alpha * b;
            }
            let count = counts[c] as f64;
            if counts[c] == 0 {
                // a step of one replaces what the batch touched and leaves the rest
                if alpha < 1.0 {
                    self.mass[c] *= keep;
                }
                continue;
            }
            let long = self.length(c);
            if long > 0.0 {
                for (u, w) in self.axes[at.clone()].iter_mut().zip(&self.spread[at.clone()]) {
                    *u = (w / long) as f32;
                }
            }
            let mass = keep * self.mass[c] + alpha * count;
            let weight = alpha * count / mass;
            for (m, t) in self.centres[at.clone()].iter_mut().zip(&sums[at]) {
                *m = (*m as f64 + weight * (t / count - *m as f64)) as f32;
            }
            self.mass[c] = mass;
        }
    }

    fn length(&self, c: usize) -> f64 {
        self.spread[c * self.d..(c + 1) * self.d].iter().map(|v| v * v).sum::<f64>().sqrt()
    }

    /// Centres that are cheap to take away go to split the longest clusters, while the split gains more than it costs.
    fn revive(&mut self) {
        let k = self.mass.len();
        let mut sorted = self.removal.clone();
        sorted.sort_by(f64::total_cmp);
        let median = if k % 2 == 1 { sorted[k / 2] } else { 0.5 * (sorted[k / 2 - 1] + sorted[k / 2]) };
        let mut idle: Vec<usize> = (0..k).filter(|&c| self.removal[c] <= 0.0 || self.removal[c] < REMOVAL_SHARE * median).collect();
        if idle.is_empty() {
            return;
        }
        let mut donors: Vec<(usize, f64)> = (0..k).filter(|&c| self.mass[c] > 0.0 && !idle.contains(&c)).map(|c| (c, self.length(c))).collect();
        idle.sort_by(|&a, &b| self.removal[a].total_cmp(&self.removal[b]));
        donors.sort_by(|a, b| b.1.total_cmp(&a.1));
        for (&to, &(from, long)) in idle.iter().zip(&donors) {
            if self.removal[to] > 0.0 && std::f64::consts::FRAC_2_PI * long <= self.removal[to] {
                break;
            }
            self.split(from, to, long);
        }
    }

    /// `to` leaves its place and takes half of `from`: the two sit at the half-means of a normal along the long axis.
    fn split(&mut self, from: usize, to: usize, long: f64) {
        let d = self.d;
        let half = if long > 0.0 && self.mass[from] > 0.0 { (std::f64::consts::FRAC_2_PI * long / self.mass[from]).sqrt() } else { 0.0 };
        let mut apart = false;
        for j in 0..d {
            let (m, off) = (self.centres[from * d + j] as f64, half * self.axes[from * d + j] as f64);
            let (a, b) = ((m - off) as f32, (m + off) as f32);
            apart |= a != b;
            self.centres[from * d + j] = a;
            self.centres[to * d + j] = b;
            self.axes[to * d + j] = self.axes[from * d + j];
            self.spread[from * d + j] /= 2.0;
            self.spread[to * d + j] = self.spread[from * d + j];
        }
        if !apart {
            self.centres[to * d] = self.centres[to * d].next_up();
        }
        self.mass[from] /= 2.0;
        self.mass[to] = self.mass[from];
        self.removal[from] /= 2.0;
        self.removal[to] = self.removal[from];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blobs(centres: &[[f64; 3]], each: usize) -> (Vec<f64>, Vec<usize>) {
        let mut r = Rng::new(9);
        let mut g = || (-2.0 * (1.0 - r.next_f64()).ln()).sqrt() * (std::f64::consts::TAU * r.next_f64()).cos();
        let (mut x, mut l) = (Vec::new(), Vec::new());
        for _ in 0..each {
            for (i, c) in centres.iter().enumerate() {
                x.extend(c.iter().map(|m| m + 0.3 * g()));
                l.push(i);
            }
        }
        (x, l)
    }

    #[test]
    fn the_recipe_is_the_one_faiss_resolves() {
        // batch_size and alpha0 as faiss 1.16.1 (NumpyEmeans.recipe) reports them for the same n, d, k and passes
        for (n, d, k, t, batch, step) in [(20_000, 2, 5, 5, 128, 0.30343120813441254), (20_000, 2, 5, 25, 512, 0.8916896526023833)] {
            let (b, a) = recipe(n, d, k, t);
            assert_eq!(b, batch);
            assert!((a - step).abs() < 1e-12, "{a} {step}");
        }
    }

    #[test]
    fn separate_groups_are_found_every_time_and_the_seed_repeats() {
        let c = [[0.0, 0.0, 0.0], [5.0, 0.0, 0.0], [0.0, 5.0, 0.0], [0.0, 0.0, 5.0], [5.0, 5.0, 5.0]];
        let (x, l) = blobs(&c, 800);
        for seed in 0..12 {
            let r = emeans(&x, l.len(), 3, 5, &Params { seed, ..Default::default() }).unwrap();
            let named: Vec<usize> = (0..5).map(|g| r.labels[l.iter().position(|&v| v == g).unwrap()]).collect();
            assert!(r.labels.iter().zip(&l).all(|(&a, &b)| a == named[b]), "seed {seed}");
        }
        let p = Params::default();
        let (a, b) = (emeans(&x, l.len(), 3, 7, &p).unwrap(), emeans(&x, l.len(), 3, 7, &p).unwrap());
        assert_eq!((a.labels, a.centers), (b.labels, b.centers));
    }

    #[test]
    fn labels_are_the_nearest_centres_and_no_cluster_is_empty() {
        let (x, l) = blobs(&[[0.0, 0.0, 0.0], [3.0, 1.0, 0.0]], 1500);
        let r = emeans(&x, l.len(), 3, 40, &Params::default()).unwrap();
        let mut loss = 0.0;
        for (i, row) in x.chunks_exact(3).enumerate() {
            let v: Vec<f64> = r.centers.chunks_exact(3).map(|c| c.iter().zip(row).map(|(a, b)| (a - b) * (a - b)).sum()).collect();
            let low = v.iter().cloned().fold(f64::INFINITY, f64::min);
            assert!(v[r.labels[i]] <= low + 1e-5);
            loss += v[r.labels[i]];
        }
        assert!((loss / r.inertia - 1.0).abs() < 1e-4);
        assert!((0..40).all(|c| r.labels.contains(&c)));
        // as good as k-means++ with as many starts
        let k = crate::kmeans::kmeans(&x, l.len(), 3, 40, 5, 100, 1).unwrap();
        assert!(r.inertia < 1.03 * k.inertia, "{} {}", r.inertia, k.inertia);
    }

    #[test]
    fn hard_inputs_do_not_break_it() {
        assert!(emeans(&[1.0, f64::NAN], 2, 1, 1, &Params::default()).is_err());
        assert!(emeans(&[1.0, 2.0], 2, 1, 3, &Params::default()).is_err());
        // every row the same: nothing to separate
        let r = emeans(&vec![2.5; 300], 100, 3, 4, &Params::default()).unwrap();
        assert!(r.inertia < 1e-9 && r.centers.iter().all(|v| v.is_finite()));
        let r = emeans(&[1.0, 2.0, 9.0], 3, 1, 3, &Params::default()).unwrap();
        assert_eq!(r.inertia, 0.0);
        assert_eq!(emeans(&[1.0, 2.0, 9.0], 3, 1, 1, &Params::default()).unwrap().centers, [4.0]);
    }
}
