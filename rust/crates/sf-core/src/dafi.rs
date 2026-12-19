//! DAFi: directed automated filtering and identification (Lee, Chang, Burel, ..., Qian, "DAFi: a directed recursive
//! data filtering and clustering approach for improving and interpreting data clustering identification of cell
//! populations from polychromatic flow cytometry data", *Cytometry A* 93:597-610, 2018). A hand-drawn gate is turned
//! into a data-driven one: the parent population's events are clustered on all the chosen channels at once, and the
//! clusters whose CENTRES fall inside the user's gate are kept whole. Events of a kept cluster just outside the
//! drawn outline come in; events of a cluster centred outside it, though inside the outline, go out.
//!
//! Ported from DAFi-gating's C program (`C/DAFi-gating_omp.c`: `recursive_optimize`, the clustering-mode filtering
//! of `main`), MIT-licensed, with its notice: "Authors: Yu "Max" Qian, Ivan Chang and Bob Sinkovits. Copyright:
//! Author and J. Craig Venter Institute" (repository licence: MIT License; full text in the repository's
//! `license.txt`: permission is hereby granted, free of charge, to any person obtaining a copy of this software and
//! associated documentation files, to deal in the Software without restriction, including without limitation the
//! rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, subject
//! to the copyright notice and this permission notice being included in all copies or substantial portions of the
//! Software; THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND).
//!
//! As in the C program the events are on a common 0-1 scale per channel (DAFi: transformed values / 4095; here the
//! channel's plotted axis, bottom to top), clustered by Lloyd's k-means with at most 100 iterations (DAFi's `TERMS`),
//! and a cluster is kept when its centre lies inside the gate (DAFi tests a rectangle; here the gate's own shape).
//! Differences, each reported by the caller: the centres start by seeded k-means++ ([`crate::kmeans`]) rather than
//! DAFi's random draw of each coordinate from a different event; above `fit_events` events the centres are found on
//! a seeded sample and every event joins its nearest centre; `k` is capped so that clusters average at least
//! [`MIN_PER_CLUSTER`] fitted events.

use crate::kmeans::kmeans;

/// The fewest fitted events per cluster on average (caps `k`).
pub const MIN_PER_CLUSTER: usize = 10;

#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    /// Clusters (DAFi's default for a re-clustering pass: 200).
    pub k: usize,
    /// Lloyd iterations at most (DAFi: 100).
    pub max_iter: usize,
    /// Centres are found on a seeded sample of at most this many events.
    pub fit_events: usize,
    pub seed: u64,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings { k: 200, max_iter: 100, fit_events: 50_000, seed: 2 }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Refined {
    pub k_requested: usize,
    pub k_used: usize,
    pub fitted_events: usize,
    /// `k_used x d` centres on the 0-1 scale.
    pub centres: Vec<f64>,
    /// Events of every cluster (all events, not only the fitted ones).
    pub sizes: Vec<usize>,
    /// Whether each cluster's centre is inside the gate.
    pub kept_clusters: Vec<bool>,
    /// The cluster of every event.
    pub labels: Vec<usize>,
    /// Whether each event is in a kept cluster.
    pub kept: Vec<bool>,
}

/// Cluster `n x d` events (each column on a 0-1 scale) and keep the clusters whose centre `inside` accepts.
pub fn refine(x: &[f64], n: usize, d: usize, s: &Settings, inside: &dyn Fn(&[f64]) -> bool) -> Result<Refined, String> {
    if d == 0 || x.len() != n * d {
        return Err(format!("DAFi needs an n x d matrix ({} values for {n} x {d})", x.len()));
    }
    if s.k == 0 {
        return Err("DAFi needs at least one cluster".into());
    }
    if n < 2 {
        return Err(format!("{n} events are too few to cluster"));
    }
    let fit_rows: Vec<usize> = if n > s.fit_events.max(100) { crate::rng::Rng::new(s.seed).choose_sorted(n, s.fit_events.max(100)) } else { (0..n).collect() };
    let fx: Vec<f64> = fit_rows.iter().flat_map(|&r| x[r * d..(r + 1) * d].iter().copied()).collect();
    let k_used = s.k.min((fit_rows.len() / MIN_PER_CLUSTER).max(1));
    let km = kmeans(&fx, fit_rows.len(), d, k_used, 1, s.max_iter.max(1), s.seed)?;
    let centres = km.centers;
    // every event to its nearest centre (the fitted ones get the same answer k-means gave them)
    let labels: Vec<usize> = if fit_rows.len() == n {
        km.labels
    } else {
        let chunk = 8192;
        let chunks = n.div_ceil(chunk);
        let threads = std::thread::available_parallelism().map_or(1, |t| t.get()).min(16).min(chunks).max(1);
        let next = std::sync::atomic::AtomicUsize::new(0);
        let mut out: Vec<Option<Vec<usize>>> = vec![None; chunks];
        let nearest = |row: &[f64]| {
            let mut best = (0usize, f64::INFINITY);
            for c in 0..k_used {
                let dd: f64 = row.iter().zip(&centres[c * d..(c + 1) * d]).map(|(a, b)| (a - b) * (a - b)).sum();
                if dd < best.1 {
                    best = (c, dd);
                }
            }
            best.0
        };
        std::thread::scope(|sc| {
            let hs: Vec<_> = (0..threads)
                .map(|_| {
                    sc.spawn(|| {
                        let mut mine = Vec::new();
                        loop {
                            let c = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            if c >= chunks {
                                break;
                            }
                            let (a, b) = (c * chunk, ((c + 1) * chunk).min(n));
                            mine.push((c, (a..b).map(|i| nearest(&x[i * d..(i + 1) * d])).collect::<Vec<usize>>()));
                        }
                        mine
                    })
                })
                .collect();
            for h in hs {
                for (c, v) in h.join().expect("a DAFi worker panicked") {
                    out[c] = Some(v);
                }
            }
        });
        out.into_iter().flat_map(|o| o.expect("every chunk ran")).collect()
    };
    let mut sizes = vec![0usize; k_used];
    labels.iter().for_each(|&l| sizes[l] += 1);
    let kept_clusters: Vec<bool> = (0..k_used).map(|c| sizes[c] > 0 && inside(&centres[c * d..(c + 1) * d])).collect();
    let kept = labels.iter().map(|&l| kept_clusters[l]).collect();
    Ok(Refined { k_requested: s.k, k_used, fitted_events: fit_rows.len(), centres, sizes, kept_clusters, labels, kept })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    #[test]
    fn a_loose_gate_is_tightened_to_the_population_it_was_drawn_on() {
        // a compact population at (0.3, 0.3) and a diffuse background; the hand gate is a box that also takes in a
        // corner of the background; DAFi keeps the population and drops the background clusters whose centres
        // fall outside the box
        let mut r = Rng::new(4);
        let mut x = Vec::new();
        for _ in 0..2000 {
            x.push(0.3 + 0.03 * (r.next_f64() - 0.5));
            x.push(0.3 + 0.03 * (r.next_f64() - 0.5));
        }
        for _ in 0..3000 {
            x.push(r.next_f64());
            x.push(r.next_f64());
        }
        let boxed = |p: &[f64]| (0.2..0.4).contains(&p[0]) && (0.2..0.4).contains(&p[1]);
        let s = Settings { k: 50, ..Settings::default() };
        let out = refine(&x, 5000, 2, &s, &boxed).unwrap();
        assert_eq!(out.k_used, 50);
        let pop_kept = out.kept[..2000].iter().filter(|&&k| k).count();
        let bg_kept = out.kept[2000..].iter().filter(|&&k| k).count();
        let bg_in_box = (2000..5000).filter(|&i| boxed(&x[2 * i..2 * i + 2])).count();
        assert_eq!(pop_kept, 2000, "the population is kept whole");
        assert!(bg_kept < bg_in_box + 60, "background kept {bg_kept}, in the box {bg_in_box}");
        // reproducible
        assert_eq!(out, refine(&x, 5000, 2, &s, &boxed).unwrap());
        // k is capped by the events, and the cap is reported
        let few = refine(&x[..200], 100, 2, &s, &boxed).unwrap();
        assert_eq!((few.k_requested, few.k_used), (50, 10));
        // a fitted sample: every event still gets a cluster
        let sampled = refine(&x, 5000, 2, &Settings { fit_events: 1000, ..s.clone() }, &boxed).unwrap();
        assert_eq!(sampled.fitted_events, 1000);
        assert_eq!(sampled.labels.len(), 5000);
        assert_eq!(sampled.sizes.iter().sum::<usize>(), 5000);
    }
}
