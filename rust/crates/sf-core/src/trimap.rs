//! TriMap: Amid E, Warmuth MK. TriMap: large-scale dimensionality reduction using triplets. arXiv:1910.00204 (2019,
//! revised 2022). The reference implementation (github.com/eamid/trimap) is Apache-2.0; it was read for its default
//! constants, and this is our own code.
//!
//! A triplet `(i, j, k)` says "i is nearer to j than to k". The map is placed so that as many triplets as possible
//! hold, each weighted by how clearly it holds in the data:
//!
//! * **Data.** Shifted to start at 0, divided by its largest value, then centred per column (as the reference does).
//! * **Scale.** `sigma_i` = mean distance from `i` to its 3rd, 4th and 5th nearest neighbour; the scaled squared
//!   distance is `d2_ij = |x_i - x_j|^2 / (sigma_i sigma_j)`.
//! * **Triplets.** For each event its `n_inliers` (12) nearest neighbours in scaled distance among its 62 nearest,
//!   each paired with `n_outliers` (4) events drawn uniformly from those not nearer than it; plus `n_random` (3)
//!   random pairs per event, ordered by which is nearer. Weight `d2_ik - d2_ij` (random triplets x 0.1), shifted so the
//!   smallest is 0 and passed through the tempered log `log_t(1 + w)`, t = 0.5.
//! * **Loss.** With `s(a, b) = 1 / (1 + |y_a - y_b|^2)`, each triplet costs `w s(i,k) / (s(i,j) + s(i,k))`.
//! * **Optimisation.** Starts at the first two principal components x 0.01; 400 full-batch steps of gradient
//!   descent with momentum (0.5, then 0.8 after step 250) and delta-bar-delta gains (+0.2 when the gradient changes
//!   sign, x0.8 otherwise, at least 0.01), learning rate 0.1, the gradient taken at the look-ahead point.
//!
//! Every random draw comes from one seeded generator, so a run repeats exactly.

use crate::linalg::sym_eig;
use crate::nndescent::knn_graph;
use crate::rng::Rng;

#[derive(Debug, Clone, Copy)]
pub struct TrimapParams {
    pub n_inliers: usize,
    pub n_outliers: usize,
    pub n_random: usize,
    pub lr: f64,
    pub n_iters: usize,
    pub weight_temp: f64,
    pub seed: u64,
}

impl Default for TrimapParams {
    fn default() -> Self {
        TrimapParams { n_inliers: 12, n_outliers: 4, n_random: 3, lr: 0.1, n_iters: 400, weight_temp: 0.5, seed: 42 }
    }
}

#[derive(Debug, Clone)]
pub struct Trimap {
    /// `n x 2`, row-major.
    pub embedding: Vec<f64>,
    pub triplets: usize,
    /// Share of triplets the final map gets the wrong way round.
    pub violated: f64,
    pub loss: f64,
}

fn tempered_log(x: f64, t: f64) -> f64 {
    if (t - 1.0).abs() < 1e-5 {
        x.ln()
    } else {
        (x.powf(1.0 - t) - 1.0) / (1.0 - t)
    }
}

fn sq(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(x, y)| (x - y) * (x - y)).sum()
}

/// The first two principal component scores of centred `x`, each component's sign fixed so that its largest
/// loading is positive.
pub fn pca2(x: &[f64], n: usize, d: usize) -> Result<Vec<f64>, String> {
    let mut cov = vec![0.0; d * d];
    for r in 0..n {
        let row = &x[r * d..(r + 1) * d];
        for a in 0..d {
            for b in a..d {
                cov[a * d + b] += row[a] * row[b];
            }
        }
    }
    for a in 0..d {
        for b in 0..a {
            cov[a * d + b] = cov[b * d + a];
        }
    }
    let (vals, vecs) = sym_eig(&cov, d).map_err(|e| format!("{e:?}"))?;
    // eigenvalues in any order: take the two largest (columns of `vecs` are eigenvectors)
    let mut order: Vec<usize> = (0..d).collect();
    order.sort_by(|&a, &b| vals[b].partial_cmp(&vals[a]).unwrap_or(std::cmp::Ordering::Equal));
    let mut out = vec![0.0; n * 2];
    for (c, &e) in order.iter().take(2).enumerate() {
        let mut v: Vec<f64> = (0..d).map(|a| vecs[a * d + e]).collect();
        let big = v.iter().cloned().fold(0.0f64, |m, x| if x.abs() > m.abs() { x } else { m });
        if big < 0.0 {
            v.iter_mut().for_each(|x| *x = -*x);
        }
        for r in 0..n {
            out[r * 2 + c] = x[r * d..(r + 1) * d].iter().zip(&v).map(|(a, b)| a * b).sum();
        }
    }
    Ok(out)
}

/// TriMap of `n` events of `d` values (row-major) into two dimensions.
pub fn trimap(data: &[f64], n: usize, d: usize, p: &TrimapParams) -> Result<Trimap, String> {
    if data.len() != n * d || d == 0 {
        return Err("TriMap input must be a non-empty n x d matrix".into());
    }
    if data.iter().any(|v| !v.is_finite()) {
        return Err("TriMap input contains non-finite values".into());
    }
    // the distances are scaled by the 4th to 6th nearest events, so there must be that many
    if p.n_inliers + 2 >= n || n < 7 {
        return Err(format!("TriMap needs more than {} events ({n} given)", (p.n_inliers + 2).max(6)));
    }
    // the reference's scaling: shift to 0, divide by the largest value, centre each column
    let mut x = data.to_vec();
    let lo = x.iter().cloned().fold(f64::INFINITY, f64::min);
    x.iter_mut().for_each(|v| *v -= lo);
    let hi = x.iter().cloned().fold(0.0f64, f64::max);
    if hi > 0.0 {
        x.iter_mut().for_each(|v| *v /= hi);
    }
    for c in 0..d {
        let m = (0..n).map(|r| x[r * d + c]).sum::<f64>() / n as f64;
        (0..n).for_each(|r| x[r * d + c] -= m);
    }
    let extra = (p.n_inliers + 50).min(n - 1);
    let nb = knn_graph(&x, n, d, extra)?;
    let row = |i: usize| &x[i * d..(i + 1) * d];
    let dist: Vec<f64> = (0..n * extra).map(|t| sq(row(t / extra), row(nb[t] as usize)).sqrt()).collect();
    let sig: Vec<f64> = (0..n).map(|i| ((dist[i * extra + 2] + dist[i * extra + 3] + dist[i * extra + 4]) / 3.0).max(1e-10)).collect();
    let scaled = |i: usize, j: usize, dij2: f64| dij2 / (sig[i] * sig[j]);
    let mut rng = Rng::new(p.seed);
    let mut trip: Vec<[u32; 3]> = Vec::with_capacity(n * (p.n_inliers * p.n_outliers + p.n_random));
    let mut w: Vec<f64> = Vec::with_capacity(trip.capacity());
    let mut order: Vec<(f64, u32)> = Vec::with_capacity(extra);
    for i in 0..n {
        order.clear();
        order.extend((0..extra).map(|t| (scaled(i, nb[i * extra + t] as usize, dist[i * extra + t].powi(2)), nb[i * extra + t])));
        order.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        for j in 0..p.n_inliers {
            let (dij, sim) = order[j];
            for _ in 0..p.n_outliers {
                // an outlier: any other event not among the j + 1 nearest (rejection sampling)
                let out = loop {
                    let o = rng.below(n);
                    if o != i && !order[..=j].iter().any(|e| e.1 as usize == o) {
                        break o;
                    }
                };
                let dik = scaled(i, out, sq(row(i), row(out)));
                trip.push([i as u32, sim, out as u32]);
                w.push(dik - dij);
            }
        }
        for _ in 0..p.n_random {
            let a = loop {
                let a = rng.below(n);
                if a != i {
                    break a;
                }
            };
            let b = loop {
                let b = rng.below(n);
                if b != i && b != a {
                    break b;
                }
            };
            let (da, db) = (scaled(i, a, sq(row(i), row(a))), scaled(i, b, sq(row(i), row(b))));
            let (near, far, gap) = if da <= db { (a, b, db - da) } else { (b, a, da - db) };
            trip.push([i as u32, near as u32, far as u32]);
            w.push(0.1 * gap);
        }
    }
    let wmin = w.iter().cloned().fold(f64::INFINITY, f64::min);
    for v in w.iter_mut() {
        *v = tempered_log(1.0 + (*v - wmin), p.weight_temp);
    }
    // start from PCA x 0.01
    let mut y: Vec<f64> = pca2(&x, n, d)?.into_iter().map(|v| 0.01 * v).collect();
    let mut vel = vec![0.0; n * 2];
    let mut gain = vec![1.0f64; n * 2];
    let mut grad = vec![0.0; n * 2];
    let mut look = vec![0.0; n * 2];
    let (mut loss, mut viol) = (0.0, 0usize);
    for it in 0..p.n_iters {
        crate::cancel::here();
        let gamma = if it > 250 { 0.8 } else { 0.5 };
        for t in 0..n * 2 {
            look[t] = y[t] + gamma * vel[t];
        }
        grad.iter_mut().for_each(|g| *g = 0.0);
        loss = 0.0;
        viol = 0;
        for (t, &[i, j, k]) in trip.iter().enumerate() {
            let (i, j, k) = (i as usize, j as usize, k as usize);
            let yij = [look[i * 2] - look[j * 2], look[i * 2 + 1] - look[j * 2 + 1]];
            let yik = [look[i * 2] - look[k * 2], look[i * 2 + 1] - look[k * 2 + 1]];
            // a = 1 + |y_ij|^2, b = 1 + |y_ik|^2; the triplet's cost w a / (a + b)
            let a = 1.0 + yij[0] * yij[0] + yij[1] * yij[1];
            let b = 1.0 + yik[0] * yik[0] + yik[1] * yik[1];
            if a > b {
                viol += 1;
            }
            loss += w[t] * a / (a + b);
            // d cost / d y_i = 2 w (b y_ij - a y_ik) / (a + b)^2; the factor 2 is left in the learning rate, as in the reference
            let s = w[t] / ((a + b) * (a + b));
            for c in 0..2 {
                let (gs, go) = (yij[c] * b * s, yik[c] * a * s);
                grad[i * 2 + c] += gs - go;
                grad[j * 2 + c] -= gs;
                grad[k * 2 + c] += go;
            }
        }
        for t in 0..n * 2 {
            gain[t] = if vel[t].signum() != grad[t].signum() { gain[t] + 0.2 } else { (gain[t] * 0.8).max(0.01) };
            vel[t] = gamma * vel[t] - p.lr * gain[t] * grad[t];
            y[t] += vel[t];
        }
    }
    if y.iter().any(|v| !v.is_finite()) {
        return Err("TriMap diverged (non-finite positions)".into());
    }
    Ok(Trimap { embedding: y, triplets: trip.len(), violated: viol as f64 / trip.len().max(1) as f64, loss: loss / trip.len().max(1) as f64 })
}

/// TriMap's global score (Amid & Warmuth 2019, section 4): how well a linear map from the embedding reconstructs the
/// centred data, against PCA's two components: `exp(-(e - e_pca) / e_pca)`, 1 = as good as PCA.
pub fn global_score(data: &[f64], n: usize, d: usize, y: &[f64]) -> Result<f64, String> {
    let mut x = data.to_vec();
    for c in 0..d {
        let m = (0..n).map(|r| x[r * d + c]).sum::<f64>() / n as f64;
        (0..n).for_each(|r| x[r * d + c] -= m);
    }
    let err = |emb: &[f64]| -> Result<f64, String> {
        // least squares of each data column on the centred embedding
        let mut e = emb.to_vec();
        for c in 0..2 {
            let m = (0..n).map(|r| e[r * 2 + c]).sum::<f64>() / n as f64;
            (0..n).for_each(|r| e[r * 2 + c] -= m);
        }
        let mut total = 0.0;
        for c in 0..d {
            let col: Vec<f64> = (0..n).map(|r| x[r * d + c]).collect();
            let coef = crate::linalg::lstsq(&e, n, 2, &col).map_err(|err| format!("{err:?}"))?;
            total += (0..n).map(|r| (col[r] - coef[0] * e[r * 2] - coef[1] * e[r * 2 + 1]).powi(2)).sum::<f64>();
        }
        Ok(total)
    };
    let pca = err(&pca2(&x, n, d)?)?;
    let mine = err(y)?;
    Ok(if pca > 0.0 { (-(mine - pca) / pca).exp() } else { 1.0 })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gauss(r: &mut Rng) -> f64 {
        let (u, v) = (r.next_f64().max(1e-300), r.next_f64());
        (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
    }

    #[test]
    fn trimap_separates_populations_and_keeps_the_global_layout() {
        // five populations in 6 dimensions, three of them in a line far from the other two
        let centres: [[f64; 6]; 5] = [[0.0; 6], [4.0, 0.0, 0.0, 0.0, 0.0, 0.0], [8.0, 0.0, 0.0, 0.0, 0.0, 0.0], [0.0, 20.0, 5.0, 0.0, 0.0, 0.0], [0.0, 20.0, -5.0, 0.0, 0.0, 0.0]];
        let mut r = Rng::new(9);
        let (mut x, mut truth) = (Vec::new(), Vec::new());
        for (l, c) in centres.iter().enumerate() {
            for _ in 0..200 {
                for v in c {
                    x.push(v + 0.5 * gauss(&mut r));
                }
                truth.push(l);
            }
        }
        let n = truth.len();
        let t = trimap(&x, n, 6, &TrimapParams::default()).unwrap();
        assert_eq!(t.triplets, n * (12 * 4 + 3));
        assert!(t.violated < 0.1, "violated {}", t.violated);
        let km = crate::kmeans::kmeans(&t.embedding, n, 2, 5, 5, 100, 1).unwrap();
        let ari = crate::cluster::adjusted_rand_index(&km.labels, &truth);
        assert!(ari > 0.95, "ARI {ari}");
        let gs = global_score(&x, n, 6, &t.embedding).unwrap();
        // a sanity bound: PCA is near perfect on blobs placed along straight lines, and TriMap spreads each blob out
        assert!(gs > 0.3, "global score {gs}");
        // the global order: populations 0-1-2 lie in a line, so 0 is nearer 1 than 2, and 3/4 are far from 0
        let centre = |l: usize| {
            let idx: Vec<usize> = (0..n).filter(|&i| truth[i] == l).collect();
            [idx.iter().map(|&i| t.embedding[i * 2]).sum::<f64>() / idx.len() as f64, idx.iter().map(|&i| t.embedding[i * 2 + 1]).sum::<f64>() / idx.len() as f64]
        };
        let dist = |a: usize, b: usize| ((centre(a)[0] - centre(b)[0]).powi(2) + (centre(a)[1] - centre(b)[1]).powi(2)).sqrt();
        assert!(dist(0, 1) < dist(0, 2) && dist(0, 2) < dist(0, 3), "{} {} {}", dist(0, 1), dist(0, 2), dist(0, 3));
        // seeded: the same map again
        assert_eq!(trimap(&x, n, 6, &TrimapParams::default()).unwrap().embedding, t.embedding);
        assert!(trimap(&x[..60], 10, 6, &TrimapParams::default()).is_err());
    }

    #[test]
    fn the_tempered_log_and_pca_behave() {
        assert!((tempered_log(1.0, 0.5)).abs() < 1e-15);
        assert!((tempered_log(4.0, 0.5) - 2.0).abs() < 1e-12, "(4^0.5 - 1) / 0.5 = 2");
        assert!((tempered_log(std::f64::consts::E, 1.0) - 1.0).abs() < 1e-12);
        // points on a line along (1, 1, 0): the first component is that line, the second carries nothing
        let x: Vec<f64> = (0..20).flat_map(|i| [i as f64 - 9.5, i as f64 - 9.5, 0.0]).collect();
        let p = pca2(&x, 20, 3).unwrap();
        assert!((p[19 * 2] - 9.5 * 2f64.sqrt()).abs() < 1e-9 && p.iter().skip(1).step_by(2).all(|v| v.abs() < 1e-9), "{p:?}");
    }
}
