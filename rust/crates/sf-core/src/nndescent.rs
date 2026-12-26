//! Approximate k nearest neighbours by NN-Descent (Dong, Moses & Li 2011, "Efficient k-nearest neighbor graph
//! construction for generic similarity measures", WWW '11), for kNN graphs too large to build exactly (plan B10).
//!
//! Every point starts with `k` random neighbours. Each round, a neighbour of a neighbour is likely to be a neighbour:
//! for every point, the neighbours it gained in the last round (sampled, at most `rho * k`, plus as many reverse
//! neighbours) are compared with each other and with its older neighbours ("local join"), and each pair's distance
//! is offered to both lists. It stops when fewer than `delta * n * k` lists changed in a round. Comparing only new
//! with new and new with old is what makes it fast: a pair already compared is not compared again.
//!
//! Deterministic: the random start and the samples come from a seeded generator, the local joins run in parallel
//! but their proposals are applied in point order.

use crate::rng::Rng;

/// Above this many points [`knn_graph`] uses NN-Descent; at or below, the exact search.
pub const EXACT_UP_TO: usize = 5000;
const RHO: f64 = 1.0;
const DELTA: f64 = 0.001;
const MAX_ROUNDS: usize = 20;

fn dist2(data: &[f64], d: usize, i: usize, j: usize) -> f64 {
    let (a, b) = (&data[i * d..(i + 1) * d], &data[j * d..(j + 1) * d]);
    a.iter().zip(b).map(|(x, y)| (x - y) * (x - y)).sum()
}

/// One point's neighbour list: `(squared distance, index, new)`, kept sorted, nearest first.
#[derive(Clone)]
struct List(Vec<(f64, u32, bool)>);

impl List {
    /// Offer `j` at `d2`; true when the list changed.
    fn offer(&mut self, k: usize, d2: f64, j: u32) -> bool {
        let v = &mut self.0;
        if v.len() == k && (d2, j) >= (v[k - 1].0, v[k - 1].1) {
            return false;
        }
        if v.iter().any(|e| e.1 == j) {
            return false;
        }
        let at = v.partition_point(|e| (e.0, e.1) < (d2, j));
        v.insert(at, (d2, j, true));
        v.truncate(k);
        true
    }
}

/// Approximate `k` nearest neighbours of every row (Euclidean), self excluded, nearest first: `n x k` indices.
pub fn nn_descent(data: &[f64], n: usize, d: usize, k: usize, seed: u64) -> Result<Vec<u32>, String> {
    if data.len() != n * d || d == 0 {
        return Err("kNN input must be a non-empty n x d matrix".into());
    }
    if k == 0 || k >= n {
        return Err(format!("k={k} must be between 1 and n-1 (n={n})"));
    }
    if data.iter().any(|v| !v.is_finite()) {
        return Err("kNN input contains non-finite values".into());
    }
    let mut rng = Rng::new(seed);
    let mut lists: Vec<List> = (0..n)
        .map(|i| {
            let mut l = List(Vec::with_capacity(k + 1));
            while l.0.len() < k {
                let j = rng.below(n);
                if j != i {
                    l.offer(k, dist2(data, d, i, j), j as u32);
                }
            }
            l
        })
        .collect();
    let sample = ((RHO * k as f64).ceil() as usize).max(1);
    let threads = std::thread::available_parallelism().map_or(1, |p| p.get()).min(16).max(1);
    for _round in 0..MAX_ROUNDS {
        crate::cancel::here();
        // candidates: sampled new neighbours (marked old once taken) and the old ones, then their reverses
        let mut new_c: Vec<Vec<u32>> = vec![Vec::new(); n];
        let mut old_c: Vec<Vec<u32>> = vec![Vec::new(); n];
        for (i, l) in lists.iter_mut().enumerate() {
            let fresh: Vec<usize> = (0..l.0.len()).filter(|&e| l.0[e].2).collect();
            let take: Vec<usize> = if fresh.len() <= sample {
                fresh
            } else {
                // a seeded partial shuffle picks `sample` of them
                let mut f = fresh;
                for s in 0..sample {
                    let r = s + rng.below(f.len() - s);
                    f.swap(s, r);
                }
                f.truncate(sample);
                f
            };
            for &e in &take {
                l.0[e].2 = false;
                new_c[i].push(l.0[e].1);
            }
            for e in &l.0 {
                if e.2 {
                    continue; // new but not sampled this round: waits for the next
                }
                if !new_c[i].contains(&e.1) {
                    old_c[i].push(e.1);
                }
            }
        }
        let (mut new_r, mut old_r): (Vec<Vec<u32>>, Vec<Vec<u32>>) = (vec![Vec::new(); n], vec![Vec::new(); n]);
        for i in 0..n {
            for &j in &new_c[i] {
                new_r[j as usize].push(i as u32);
            }
            for &j in &old_c[i] {
                old_r[j as usize].push(i as u32);
            }
        }
        for i in 0..n {
            for (cand, rev) in [(&mut new_c[i], &mut new_r[i]), (&mut old_c[i], &mut old_r[i])] {
                if rev.len() > sample {
                    for s in 0..sample {
                        let r = s + rng.below(rev.len() - s);
                        rev.swap(s, r);
                    }
                    rev.truncate(sample);
                }
                for &j in rev.iter() {
                    if !cand.contains(&j) {
                        cand.push(j);
                    }
                }
            }
        }
        // local joins in parallel; proposals applied in point order. A pair is proposed only when it would enter at
        // least one of the two lists as they stood at the start of the round (each list's current worst distance).
        let worst: Vec<f64> = lists.iter().map(|l| if l.0.len() == k { l.0[k - 1].0 } else { f64::INFINITY }).collect();
        let worst = &worst;
        let chunk = n.div_ceil(threads);
        let (new_c, old_c) = (&new_c, &old_c);
        let proposals: Vec<Vec<(u32, u32, f64)>> = std::thread::scope(|s| {
            let handles: Vec<_> = (0..threads)
                .map(|t| {
                    s.spawn(move || {
                        let mut out = Vec::new();
                        for v in t * chunk..((t + 1) * chunk).min(n) {
                            let (nv, ov) = (&new_c[v], &old_c[v]);
                            for (a, &p) in nv.iter().enumerate() {
                                for &q in nv[a + 1..].iter().chain(ov.iter()) {
                                    if p != q {
                                        let d2 = dist2(data, d, p as usize, q as usize);
                                        if d2 < worst[p as usize] || d2 < worst[q as usize] {
                                            out.push((p, q, d2));
                                        }
                                    }
                                }
                            }
                        }
                        out
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().expect("a part of the nearest-neighbour search stopped")).collect()
        });
        let mut changed = 0usize;
        for part in &proposals {
            for &(p, q, d2) in part {
                changed += lists[p as usize].offer(k, d2, q) as usize;
                changed += lists[q as usize].offer(k, d2, p) as usize;
            }
        }
        if (changed as f64) < DELTA * (n * k) as f64 {
            break;
        }
    }
    Ok(lists.into_iter().flat_map(|l| l.0.into_iter().map(|e| e.1)).collect())
}

/// The kNN graph for clustering and maps: exact up to [`EXACT_UP_TO`] points, NN-Descent (seeded) above.
pub fn knn_graph(data: &[f64], n: usize, d: usize, k: usize) -> Result<Vec<u32>, String> {
    if n <= EXACT_UP_TO {
        crate::graphcluster::knn(data, n, d, k)
    } else {
        nn_descent(data, n, d, k, 42)
    }
}

/// How [`knn_graph`] finds neighbours for `n` points, in words for a methods text.
pub fn knn_method(n: usize) -> &'static str {
    if n <= EXACT_UP_TO {
        "exact nearest neighbours"
    } else {
        "approximate nearest neighbours (NN-Descent, Dong et al. 2011)"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nn_descent_finds_nearly_every_true_neighbour_and_repeats_itself() {
        let mut r = Rng::new(3);
        let mut g = move || {
            let (u, v) = (r.next_f64().max(1e-300), r.next_f64());
            (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
        };
        // 6000 events, 12 markers, 6 populations of different spread
        let (n, d, k) = (6000, 12, 15);
        let x: Vec<f64> = (0..n * d).map(|q| { let (i, j) = (q / d, q % d); let c = i % 6; (if j % 6 == c { 6.0 } else { 0.0 }) + (0.5 + 0.2 * c as f64) * g() }).collect();
        let exact = crate::graphcluster::knn(&x, n, d, k).unwrap();
        let approx = nn_descent(&x, n, d, k, 42).unwrap();
        let hits: usize = (0..n).map(|i| {
            let e: std::collections::HashSet<u32> = exact[i * k..(i + 1) * k].iter().copied().collect();
            approx[i * k..(i + 1) * k].iter().filter(|j| e.contains(j)).count()
        }).sum();
        let recall = hits as f64 / (n * k) as f64;
        eprintln!("NN-Descent recall {recall:.4}");
        assert!(recall >= 0.9, "recall {recall}");
        assert!((0..n).all(|i| !approx[i * k..(i + 1) * k].contains(&(i as u32))), "self excluded");
        assert!((0..n).all(|i| { let mut v = approx[i * k..(i + 1) * k].to_vec(); v.sort_unstable(); v.dedup(); v.len() == k }), "no repeats");
        assert_eq!(nn_descent(&x, n, d, k, 42).unwrap(), approx, "seeded");
        // the dispatcher: exact at or below the threshold
        let small: Vec<f64> = x[..300 * d].to_vec();
        assert_eq!(knn_graph(&small, 300, d, 5).unwrap(), crate::graphcluster::knn(&small, 300, d, 5).unwrap());
        assert!(nn_descent(&x, n, d, n, 1).is_err());
    }

    /// Timing against the exact search (run by hand: cargo test --release -- --ignored nn_descent_speed --nocapture).
    #[test]
    #[ignore]
    fn nn_descent_speed() {
        let mut r = Rng::new(4);
        for n in [30_000, 100_000] {
        let (d, k) = (12, 15);
        let x: Vec<f64> = (0..n * d).map(|q| (if q % d == (q / d) % 6 { 6.0 } else { 0.0 }) + r.next_f64()).collect();
        let t = std::time::Instant::now();
        let e = crate::graphcluster::knn(&x, n, d, k).unwrap();
        let te = t.elapsed();
        let t = std::time::Instant::now();
        let a = nn_descent(&x, n, d, k, 42).unwrap();
        let ta = t.elapsed();
        let hits: usize = (0..n).map(|i| a[i * k..(i + 1) * k].iter().filter(|j| e[i * k..(i + 1) * k].contains(j)).count()).sum();
        eprintln!("n {n}: exact {te:?}, NN-Descent {ta:?}, recall {:.4}", hits as f64 / (n * k) as f64);
        }
    }
}
