//! EmbedSOM, written clean-room from the papers (the published implementation is GPL and was not read):
//! Kratochvíl M, Koladiya A, Vondrášek J. Generalized EmbedSOM on quadtree-structured self-organizing maps.
//! F1000Research 8:2120 (2019), doi:10.12688/f1000research.21642 (Algorithm 1), and Kratochvíl et al., EmbedSOM:
//! fast embedding guided by self-organizing map, bioRxiv 496869 (2019).
//!
//! A self-organizing map gives landmarks twice over: each node's codebook vector `L_i` in the data and its grid
//! position `l_i` on the map. Every event `X` is then placed by its `k` nearest landmarks:
//!
//! * distances `c` to the `k` nearest nodes, their mean `mu` and standard deviation `sigma`;
//! * each node's score `S = exp(b (mu - c) / sigma) * (1 - exp((c - c_k) / (m c_k)))`, which falls to 0 at the
//!   `k`-th node (the paper's line 6, read with the second factor outside the exponential and `sigma` as a standard
//!   deviation; the paper's extracted text leaves both open);
//! * for every pair of the nearest nodes, where `X` projects onto the segment between them in the data,
//!   `d = <X - L_i, L_j - L_i> / |L_j - L_i|^2`, and the pair's weight
//!   `s = (1 + |l_j - l_i|^2)^(-a) exp(-(d - 1/2)^2) S_i S_j`;
//! * the event's place `x` solves `min sum s (<x - l_i, h> / |h| - d |h|)^2` with `h = l_j - l_i`: it sits at the
//!   same relative position along each map segment as along the data segment, a 2 x 2 linear system.
//!
//! Defaults are the paper's: `m = 10`, `b = e^-1`, `a = 1`; `k` = 20 nodes (the paper suggests about the number of
//! landmarks for small maps; 20 of a 10 x 10 map keeps it local). An event whose system is singular (all its pairs
//! weightless) is placed at the score-weighted mean of its nodes' grid positions, and counted.

use crate::cluster::Som;

#[derive(Debug, Clone, Copy)]
pub struct EmbedSomParams {
    pub k: usize,
    pub m: f64,
    pub b: f64,
    pub a: f64,
}

impl Default for EmbedSomParams {
    fn default() -> Self {
        EmbedSomParams { k: 20, m: 10.0, b: (-1.0f64).exp(), a: 1.0 }
    }
}

#[derive(Debug, Clone)]
pub struct EmbedSom {
    /// `n x 2`, row-major, in grid units (node `(x, y)` sits at `(x, y)`).
    pub embedding: Vec<f64>,
    /// Events placed at the weighted mean of their nodes because their linear system was singular.
    pub singular: usize,
    pub som: Som,
    pub k: usize,
}

/// Place every row of `data` by the landmarks `high` (`nodes x d`) and their map positions `low` (`nodes x 2`).
pub fn project(high: &[f64], low: &[f64], nodes: usize, d: usize, data: &[f64], n: usize, p: &EmbedSomParams) -> Result<(Vec<f64>, usize), String> {
    if high.len() != nodes * d || low.len() != nodes * 2 || data.len() != n * d {
        return Err("EmbedSOM: landmark and data shapes do not match".into());
    }
    if nodes < 3 {
        return Err("EmbedSOM needs at least 3 landmarks".into());
    }
    let k = p.k.clamp(3, nodes);
    let mut out = vec![0.0; n * 2];
    let threads = std::thread::available_parallelism().map_or(1, |t| t.get()).clamp(1, 16);
    let chunk = n.div_ceil(threads).max(1);
    let mut singular = vec![0usize; threads];
    std::thread::scope(|s| {
        for ((t, slab), sing) in out.chunks_mut(chunk * 2).enumerate().zip(singular.iter_mut()) {
            s.spawn(move || {
                let mut c: Vec<(f64, usize)> = Vec::with_capacity(nodes);
                for (r, place) in slab.chunks_mut(2).enumerate() {
                    let i = t * chunk + r;
                    let xr = &data[i * d..(i + 1) * d];
                    c.clear();
                    c.extend((0..nodes).map(|v| (high[v * d..(v + 1) * d].iter().zip(xr).map(|(a, b)| (a - b) * (a - b)).sum::<f64>().sqrt(), v)));
                    c.select_nth_unstable_by(k - 1, |a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
                    c[..k].sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
                    let near = &c[..k];
                    let mu = near.iter().map(|e| e.0).sum::<f64>() / k as f64;
                    let sigma = (near.iter().map(|e| (e.0 - mu).powi(2)).sum::<f64>() / k as f64).sqrt();
                    let ck = near[k - 1].0;
                    let score: Vec<f64> = near
                        .iter()
                        .map(|e| {
                            let z = if sigma > 0.0 { (mu - e.0) / sigma } else { 0.0 };
                            let cut = if ck > 0.0 { 1.0 - ((e.0 - ck) / (p.m * ck)).exp() } else { 1.0 };
                            (p.b * z).exp() * cut.max(0.0)
                        })
                        .collect();
                    // the normal equations M x = v of the weighted least squares
                    let (mut m11, mut m12, mut m22, mut v1, mut v2) = (0.0, 0.0, 0.0, 0.0, 0.0);
                    for a in 0..k - 1 {
                        for b in a + 1..k - 1 {
                            let (ia, ib) = (near[a].1, near[b].1);
                            let (la, lb) = (&high[ia * d..(ia + 1) * d], &high[ib * d..(ib + 1) * d]);
                            let seg: f64 = la.iter().zip(lb).map(|(u, v)| (v - u) * (v - u)).sum();
                            if seg <= 0.0 {
                                continue;
                            }
                            let dd = xr.iter().zip(la).zip(lb).map(|((x, u), v)| (x - u) * (v - u)).sum::<f64>() / seg;
                            let h = [low[ib * 2] - low[ia * 2], low[ib * 2 + 1] - low[ia * 2 + 1]];
                            let hh = h[0] * h[0] + h[1] * h[1];
                            if hh <= 0.0 {
                                continue;
                            }
                            let y = dd + (h[0] * low[ia * 2] + h[1] * low[ia * 2 + 1]) / hh;
                            let s = (1.0 + hh).powf(-p.a) * (-(dd - 0.5).powi(2)).exp() * score[a] * score[b];
                            m11 += s * h[0] * h[0] / hh;
                            m12 += s * h[0] * h[1] / hh;
                            m22 += s * h[1] * h[1] / hh;
                            v1 += s * y * h[0];
                            v2 += s * y * h[1];
                        }
                    }
                    let det = m11 * m22 - m12 * m12;
                    let scale = (m11 + m22).abs().max(1e-300);
                    if det.abs() > 1e-12 * scale * scale {
                        place[0] = (v1 * m22 - v2 * m12) / det;
                        place[1] = (m11 * v2 - m12 * v1) / det;
                    } else {
                        // nodes all equally far away have no score: they count alike
                        let score = if score.iter().sum::<f64>() > 0.0 { score } else { vec![1.0; k] };
                        let tot: f64 = score.iter().sum::<f64>();
                        place[0] = near.iter().zip(&score).map(|(e, s)| s * low[e.1 * 2]).sum::<f64>() / tot;
                        place[1] = near.iter().zip(&score).map(|(e, s)| s * low[e.1 * 2 + 1]).sum::<f64>() / tot;
                        *sing += 1;
                    }
                }
            });
        }
    });
    Ok((out, singular.iter().sum()))
}

/// Train a `xdim x ydim` SOM (seeded, `rlen` passes, as for FlowSOM) and place every event by it.
pub fn embedsom(data: &[f64], n: usize, d: usize, xdim: usize, ydim: usize, rlen: usize, seed: u64, p: &EmbedSomParams) -> Result<EmbedSom, String> {
    if data.iter().any(|v| !v.is_finite()) {
        return Err("EmbedSOM input contains non-finite values".into());
    }
    let som = Som::train(data, n, d, xdim, ydim, rlen, seed)?;
    let nodes = xdim * ydim;
    let low: Vec<f64> = (0..nodes).flat_map(|v| [(v % xdim) as f64, (v / xdim) as f64]).collect();
    let (embedding, singular) = project(&som.codebook, &low, nodes, d, data, n, p)?;
    Ok(EmbedSom { embedding, singular, k: p.k.clamp(3, nodes), som })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    fn gauss(r: &mut Rng) -> f64 {
        let (u, v) = (r.next_f64().max(1e-300), r.next_f64());
        (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
    }

    #[test]
    fn a_landmark_lands_on_its_place_and_a_point_between_two_lands_between() {
        // a 3 x 3 map whose landmarks sit on the same grid in the data: the projection is the identity
        let low: Vec<f64> = (0..9).flat_map(|v| [(v % 3) as f64, (v / 3) as f64]).collect();
        let high: Vec<f64> = low.iter().map(|v| v * 10.0).collect();
        let pts = [10.0, 10.0, 5.0, 10.0, 12.0, 7.0];
        let (y, singular) = project(&high, &low, 9, 2, &pts, 3, &EmbedSomParams { k: 9, ..Default::default() }).unwrap();
        assert_eq!(singular, 0);
        for (q, want) in [(0, [1.0, 1.0]), (1, [0.5, 1.0]), (2, [1.2, 0.7])] {
            assert!((y[q * 2] - want[0]).abs() < 0.05 && (y[q * 2 + 1] - want[1]).abs() < 0.05, "point {q}: {:?}, wanted {want:?}", &y[q * 2..q * 2 + 2]);
        }
    }

    #[test]
    fn embedsom_keeps_separated_populations_apart() {
        let centres = [[0.0, 0.0, 0.0, 0.0], [6.0, 0.0, 0.0, 0.0], [0.0, 6.0, 0.0, 0.0], [0.0, 0.0, 6.0, 6.0]];
        let mut r = Rng::new(4);
        let (mut x, mut truth) = (Vec::new(), Vec::new());
        for (l, c) in centres.iter().enumerate() {
            for _ in 0..400 {
                for v in c {
                    x.push(v + 0.6 * gauss(&mut r));
                }
                truth.push(l);
            }
        }
        let n = truth.len();
        let e = embedsom(&x, n, 4, 10, 10, 10, 7, &EmbedSomParams::default()).unwrap();
        assert!(e.embedding.iter().all(|v| v.is_finite() && *v > -2.0 && *v < 11.0), "events stay on (or next to) the 10 x 10 map");
        let km = crate::kmeans::kmeans(&e.embedding, n, 2, 4, 5, 100, 1).unwrap();
        let ari = crate::cluster::adjusted_rand_index(&km.labels, &truth);
        assert!(ari > 0.95, "ARI {ari}, singular {}", e.singular);
        let knn = crate::embedmetrics::knn_preservation(&x, 4, &e.embedding, 2, n, 10).unwrap();
        assert!(knn > 0.2, "neighbours kept {knn}");
        assert_eq!(embedsom(&x, n, 4, 10, 10, 10, 7, &EmbedSomParams::default()).unwrap().embedding, e.embedding, "seeded");
    }

    #[test]
    fn an_event_equally_far_from_its_nodes_lands_between_them() {
        let nodes = [0.0, 0.0, 2.0, 0.0, 0.0, 2.0, 2.0, 2.0];
        let (y, singular) = project(&nodes, &nodes, 4, 2, &[1.0, 1.0], 1, &EmbedSomParams { k: 4, ..Default::default() }).unwrap();
        assert_eq!((y, singular), (vec![1.0, 1.0], 1));
    }
}
