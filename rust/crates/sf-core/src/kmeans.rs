//! k-means (Lloyd) with k-means++ seeding and several restarts, seeded and deterministic.
//!
//! Results are reproducible for a given `(data, k, seed)` but are **not** bit-identical to
//! scikit-learn's (different RNG and initialisation order); anything validated against it is checked
//! on cluster *structure*, not label numbering. The starts run side by side, their rows on all cores, and distances
//! that can no longer win are left unfinished; none of it changes a bit of the result.

use crate::rng::Rng;

#[derive(Debug, Clone)]
pub struct KMeans {
    /// Cluster index per row.
    pub labels: Vec<usize>,
    /// `k x d` row-major centres.
    pub centers: Vec<f64>,
    /// Sum of squared distances to the assigned centre.
    pub inertia: f64,
}

fn dist2(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(x, y)| (x - y) * (x - y)).sum()
}

/// `dist2`, given up once it is above `bound` (the sum only grows, so it could not have won).
fn dist2_below(a: &[f64], b: &[f64], bound: f64) -> f64 {
    let mut sum = 0.0;
    for (x, y) in a.chunks(4).zip(b.chunks(4)) {
        for (x, y) in x.iter().zip(y) {
            sum += (x - y) * (x - y);
        }
        if sum > bound {
            return f64::INFINITY;
        }
    }
    sum
}

/// The nearest centre of a row, ties to the lower index; `guess` is looked at first.
fn nearest(row: &[f64], centers: &[f64], d: usize, guess: usize) -> usize {
    let mut at = guess;
    let mut low = dist2(row, &centers[guess * d..(guess + 1) * d]);
    for (c, centre) in centers.chunks_exact(d).enumerate() {
        if c != guess {
            let v = dist2_below(row, centre, low);
            if v < low || (v == low && c < at) {
                (at, low) = (c, v);
            }
        }
    }
    at
}

fn cores() -> usize {
    std::thread::available_parallelism().map_or(1, |t| t.get()).min(16)
}

/// `f(first row, rows of out)` over `threads` pieces of `out`, side by side when the work is worth it.
fn side_by_side<T: Send>(out: &mut [T], work: usize, threads: usize, f: impl Fn(usize, &mut [T]) + Sync) {
    let threads = if work < 500_000 { 1 } else { threads };
    if threads == 1 {
        return f(0, out);
    }
    let piece = out.len().div_ceil(threads).max(1);
    std::thread::scope(|s| {
        for (i, part) in out.chunks_mut(piece).enumerate() {
            let f = &f;
            s.spawn(move || f(i * piece, part));
        }
    });
}

/// `data` is `n x d` row-major. Keeps the best of `n_init` restarts (lowest inertia).
pub fn kmeans(data: &[f64], n: usize, d: usize, k: usize, n_init: usize, max_iter: usize, seed: u64) -> Result<KMeans, String> {
    if d == 0 || data.len() != n * d {
        return Err(format!("kmeans: data length {} is not {n} x {d}", data.len()));
    }
    if k == 0 || k > n {
        return Err(format!("kmeans: need 1 <= k <= n, got k={k}, n={n}"));
    }
    if data.iter().any(|v| !v.is_finite()) {
        return Err("kmeans: data contains NaN or infinite values".into());
    }
    let mut rng = Rng::new(seed);
    let n_init = n_init.max(1);
    // only the first centres draw random numbers, so they are drawn one start after the other
    let starts: Vec<Vec<f64>> = (0..n_init).map(|_| plus_plus(data, n, d, k, &mut rng)).collect();
    let runs: Vec<KMeans> = if n_init == 1 || n * k * d < 500_000 {
        starts.into_iter().map(|c| lloyd(data, n, d, k, max_iter, c, 1.max(cores() / n_init))).collect()
    } else {
        let mut runs = Vec::with_capacity(n_init);
        let mut starts = starts.into_iter().peekable();
        while starts.peek().is_some() {
            let group: Vec<Vec<f64>> = starts.by_ref().take(cores()).collect();
            let each = cores().div_ceil(group.len());
            std::thread::scope(|s| {
                let going: Vec<_> = group.into_iter().map(|c| s.spawn(crate::cancel::carry(move || lloyd(data, n, d, k, max_iter, c, each)))).collect();
                runs.extend(going.into_iter().map(|g| g.join().unwrap_or_else(|e| std::panic::resume_unwind(e))));
            });
        }
        runs
    };
    let mut best: Option<KMeans> = None;
    for run in runs {
        if best.as_ref().map_or(true, |b| run.inertia < b.inertia) {
            best = Some(run);
        }
    }
    Ok(best.expect("n_init >= 1"))
}

/// The first `k` centres (k-means++): each drawn with a chance in proportion to its squared distance from those before.
fn plus_plus(data: &[f64], n: usize, d: usize, k: usize, rng: &mut Rng) -> Vec<f64> {
    let row = |i: usize| &data[i * d..(i + 1) * d];
    let mut centers = Vec::with_capacity(k * d);
    centers.extend_from_slice(row(rng.below(n)));
    let mut nearest_to: Vec<f64> = (0..n).map(|i| dist2(row(i), &centers[..d])).collect();
    while centers.len() < k * d {
        crate::cancel::here();
        let total: f64 = nearest_to.iter().sum();
        let pick = if total <= 0.0 {
            rng.below(n)
        } else {
            let mut target = rng.next_f64() * total;
            let mut chosen = n - 1;
            for (i, &w) in nearest_to.iter().enumerate() {
                if target < w {
                    chosen = i;
                    break;
                }
                target -= w;
            }
            chosen
        };
        let c0 = centers.len();
        centers.extend_from_slice(row(pick));
        let new = &centers[c0..c0 + d];
        side_by_side(&mut nearest_to, n * d, cores(), |from, part| {
            for (t, v) in part.iter_mut().enumerate() {
                *v = v.min(dist2(row(from + t), new));
            }
        });
    }
    centers
}

fn lloyd(data: &[f64], n: usize, d: usize, k: usize, max_iter: usize, mut centers: Vec<f64>, threads: usize) -> KMeans {
    let row = |i: usize| &data[i * d..(i + 1) * d];
    let mut labels = vec![usize::MAX; n];
    for _ in 0..max_iter.max(1) {
        crate::cancel::here();
        let before = labels.clone();
        side_by_side(&mut labels, n * k * d, threads, |from, part| {
            for (t, l) in part.iter_mut().enumerate() {
                *l = nearest(row(from + t), &centers, d, if *l < k { *l } else { 0 });
            }
        });
        let changed = labels != before;
        if !changed {
            break;
        }
        let mut sums = vec![0.0; k * d];
        let mut counts = vec![0usize; k];
        for i in 0..n {
            counts[labels[i]] += 1;
            for j in 0..d {
                sums[labels[i] * d + j] += data[i * d + j];
            }
        }
        let mut taken: Vec<usize> = Vec::new(); // points that restart an empty cluster in this round: one each
        for c in 0..k {
            if counts[c] > 0 {
                for j in 0..d {
                    centers[c * d + j] = sums[c * d + j] / counts[c] as f64;
                }
            } else {
                // empty cluster: restart it at the point farthest from its own centre
                let far = (0..n)
                    .filter(|p| !taken.contains(p))
                    .max_by(|&p, &q| {
                        dist2(row(p), &centers[labels[p] * d..(labels[p] + 1) * d])
                            .total_cmp(&dist2(row(q), &centers[labels[q] * d..(labels[q] + 1) * d]))
                    })
                    .unwrap();
                taken.push(far);
                centers[c * d..(c + 1) * d].copy_from_slice(row(far));
            }
        }
    }
    let inertia = (0..n).map(|i| dist2(row(i), &centers[labels[i] * d..(labels[i] + 1) * d])).sum();
    KMeans { labels, centers, inertia }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blobs(seed: u64) -> (Vec<f64>, usize) {
        let mut r = Rng::new(seed);
        let mut v = Vec::new();
        for (cx, cy) in [(0.0, 0.0), (10.0, 0.0), (0.0, 10.0)] {
            for _ in 0..100 {
                v.push(cx + (r.next_f64() - 0.5));
                v.push(cy + (r.next_f64() - 0.5));
            }
        }
        (v, 300)
    }

    #[test]
    fn recovers_three_well_separated_blobs() {
        let (data, n) = blobs(3);
        let km = kmeans(&data, n, 2, 3, 5, 100, 1).unwrap();
        // each true blob must be one pure cluster
        for blob in 0..3 {
            let first = km.labels[blob * 100];
            assert!(km.labels[blob * 100..(blob + 1) * 100].iter().all(|&l| l == first), "blob {blob} split");
        }
        let mut ids: Vec<usize> = (0..3).map(|b| km.labels[b * 100]).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), 3);
        assert!(km.inertia < 300.0 * 0.5, "inertia {}", km.inertia);
    }

    #[test]
    fn deterministic_for_a_seed() {
        let (data, n) = blobs(4);
        let a = kmeans(&data, n, 2, 3, 3, 100, 77).unwrap();
        let b = kmeans(&data, n, 2, 3, 3, 100, 77).unwrap();
        assert_eq!(a.labels, b.labels);
        assert_eq!(a.centers, b.centers);
    }

    #[test]
    fn rejects_bad_input_with_messages() {
        assert!(kmeans(&[1.0, 2.0], 2, 1, 3, 1, 10, 0).unwrap_err().contains("k"));
        assert!(kmeans(&[1.0, f64::NAN], 2, 1, 1, 1, 10, 0).unwrap_err().contains("NaN"));
        assert!(kmeans(&[1.0], 2, 1, 1, 1, 10, 0).is_err());
    }

    #[test]
    fn two_empty_clusters_restart_at_two_points() {
        // two centres far from every point are empty after the first round
        let x = [0.0, 0.1, 0.2, 5.0, 9.0];
        let r = lloyd(&x, 5, 1, 3, 1, vec![0.1, 1000.0, 2000.0], 1);
        assert_ne!(r.centers[1], r.centers[2], "{:?}", r.centers);
    }
}
