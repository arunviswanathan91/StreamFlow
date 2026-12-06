//! Differential abundance in hyperspheres (the approach of Lun, Richard & Marioni 2017, "Testing for differential
//! abundance in mass cytometry data", Nature Methods 14:707; written from the paper, not from the cydar package):
//! instead of clusters, count each sample's cells inside a hypersphere around many sampled cells, test every
//! hypersphere's counts between conditions with a count model, and control the false discovery rate over the
//! marker space rather than over the (heavily overlapping) hyperspheres: the spatial FDR, a weighted
//! Benjamini-Hochberg in which each hypersphere is weighted by the reciprocal of the local density of hyperspheres,
//! so a crowded region of the space does not dominate the error rate.

use crate::rng::Rng;

/// Indices of `m` distinct events chosen as hypersphere centres (seeded; all events when `m >= n`).
pub fn choose_centres(n: usize, m: usize, seed: u64) -> Vec<usize> {
    if m >= n {
        return (0..n).collect();
    }
    Rng::new(seed).choose_sorted(n, m)
}

/// Per centre, per sample: the events of that sample within `radius` (Euclidean) of the centre event.
/// `x` is `n x d`, `sample_of[i]` the sample (0..n_samples) of event `i`.
pub fn hypersphere_counts(x: &[f64], n: usize, d: usize, sample_of: &[usize], n_samples: usize, centres: &[usize], radius: f64) -> Vec<Vec<f64>> {
    let r2 = radius * radius;
    centres
        .iter()
        .map(|&c| {
            let cx = &x[c * d..(c + 1) * d];
            let mut counts = vec![0.0; n_samples];
            for i in 0..n {
                let mut s = 0.0;
                for (a, b) in x[i * d..(i + 1) * d].iter().zip(cx) {
                    s += (a - b) * (a - b);
                    if s > r2 {
                        break;
                    }
                }
                if s <= r2 {
                    counts[sample_of[i]] += 1.0;
                }
            }
            counts
        })
        .collect()
}

/// Spatial FDR q-values. Each hypersphere's weight is `1 / density`, with density `sum_j (1 - (d_ij/h)^3)^3` over the
/// other tested centres within `h` (a tricube kernel), and `h` the median over centres of the distance to their
/// `k`-th nearest centre (`k = min(50, m - 1)`). The weighted Benjamini-Hochberg: with hyperspheres ordered by p,
/// `q_(i) = min_{j >= i} p_(j) * W / W_(j)`, `W` the total weight and `W_(j)` the weight of the first `j`.
/// `coords` is `m x d` (the centres' coordinates), `p` one p-value per centre (NaN = not tested, q NaN).
pub fn spatial_fdr(coords: &[f64], d: usize, p: &[f64]) -> Vec<f64> {
    let tested: Vec<usize> = (0..p.len()).filter(|&i| p[i].is_finite()).collect();
    let m = tested.len();
    let mut q = vec![f64::NAN; p.len()];
    if m == 0 {
        return q;
    }
    let dist = |a: usize, b: usize| -> f64 { coords[a * d..(a + 1) * d].iter().zip(&coords[b * d..(b + 1) * d]).map(|(x, y)| (x - y) * (x - y)).sum::<f64>().sqrt() };
    let weights: Vec<f64> = if m < 3 {
        vec![1.0; m]
    } else {
        let k = 50.min(m - 1);
        let mut kth: Vec<f64> = tested
            .iter()
            .map(|&a| {
                let mut ds: Vec<f64> = tested.iter().filter(|&&b| b != a).map(|&b| dist(a, b)).collect();
                ds.select_nth_unstable_by(k - 1, f64::total_cmp);
                ds[k - 1]
            })
            .collect();
        let h = crate::stats::median(&kth);
        kth.clear();
        tested
            .iter()
            .map(|&a| {
                let dens: f64 = if h > 0.0 {
                    tested.iter().map(|&b| dist(a, b) / h).filter(|&u| u < 1.0).map(|u| (1.0 - u * u * u).powi(3)).sum()
                } else {
                    1.0
                };
                1.0 / dens.max(1e-12)
            })
            .collect()
    };
    let total: f64 = weights.iter().sum();
    let mut order: Vec<usize> = (0..m).collect();
    order.sort_by(|&a, &b| p[tested[a]].total_cmp(&p[tested[b]]));
    let mut cum = 0.0;
    let mut raw = vec![0.0; m];
    for (rank, &o) in order.iter().enumerate() {
        cum += weights[o];
        raw[rank] = (p[tested[o]] * total / cum).min(1.0);
    }
    for rank in (0..m.saturating_sub(1)).rev() {
        raw[rank] = raw[rank].min(raw[rank + 1]);
    }
    for (rank, &o) in order.iter().enumerate() {
        q[tested[o]] = raw[rank];
    }
    q
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_and_equal_weights_reduce_to_benjamini_hochberg() {
        // three events of two samples on a line; radius 1.5 around the middle one holds all three
        let x = [0.0, 1.0, 2.0];
        let c = hypersphere_counts(&x, 3, 1, &[0, 1, 1], 2, &[1, 0], 1.5);
        assert_eq!(c, vec![vec![1.0, 2.0], vec![1.0, 1.0]]);
        // centres evenly spread on a circle (no edges): the same density everywhere, so the spatial FDR is plain BH
        let coords: Vec<f64> = (0..200).flat_map(|i| { let t = i as f64 / 200.0 * std::f64::consts::TAU; [t.cos(), t.sin()] }).collect();
        let p: Vec<f64> = (0..200).map(|i| ((i * 37) % 200) as f64 / 200.0 + 1e-4).collect();
        let q = spatial_fdr(&coords, 2, &p);
        let bh = crate::ptest::p_adjust(&p, crate::ptest::Adjust::BH);
        for i in 0..200 {
            assert!((q[i] - bh[i]).abs() < 1e-9, "{i}: {} vs {}", q[i], bh[i]);
        }
    }

    #[test]
    fn a_crowded_region_does_not_dominate_the_error_rate() {
        // 300 centres crowded at 0 (all null, p uniform) and 30 spread out with small p: weighted by 1/density the
        // spread-out ones carry as much weight as the crowd, so they are found with a smaller q than plain BH gives
        let mut coords = Vec::new();
        let mut p = Vec::new();
        for i in 0..300 {
            coords.push(0.001 * i as f64);
            p.push((i as f64 + 0.5) / 300.0);
        }
        for i in 0..30 {
            coords.push(10.0 + 3.0 * i as f64);
            p.push(0.004);
        }
        let q = spatial_fdr(&coords, 1, &p);
        let bh = crate::ptest::p_adjust(&p, crate::ptest::Adjust::BH);
        assert!(q[310] < bh[310] && q[310] < 0.05, "spatial {} vs BH {}", q[310], bh[310]);
        assert!(q.iter().all(|v| (0.0..=1.0).contains(v)));
    }
}
