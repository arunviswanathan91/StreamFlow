//! Diffusion pseudotime (plan G4), after Haghverdi, Büttner, Wolf, Buettner & Theis, "Diffusion pseudotime robustly
//! reconstructs lineage branching", Nature Methods 2016;13:845-848, written from the paper:
//!
//! 1. A kNN graph with a Gaussian kernel of local width: sigma_i is the distance to the k-th neighbour, and
//!    w_ij = sqrt(2 s_i s_j / (s_i^2 + s_j^2)) exp(-|x_i - x_j|^2 / (s_i^2 + s_j^2)) on the symmetrised graph
//!    (self included, w_ii = 1).
//! 2. Density normalisation (Coifman & Lafon): w~_ij = w_ij / (z_i z_j), z_i = sum_j w_ij; the transition matrix
//!    T = D^-1 W~ is handled through its symmetric form D^-1/2 W~ D^-1/2.
//! 3. The leading eigenpairs (lambda_l, psi_l) of T, l >= 1 (the stationary one left out), and the diffusion
//!    pseudotime between two cells: the distance between their rows of M = sum_l lambda_l / (1 - lambda_l) psi_l psi_l^T,
//!    i.e. the Euclidean distance after scaling eigenvector l by lambda_l / (1 - lambda_l).
//!
//! Pseudotime is that distance from the root cell, scaled to 0..1. Cells not connected to the root's part of the
//! graph get NaN: they are not on its trajectory.

use crate::linalg::sym_eig;
use crate::rng::Rng;

#[derive(Debug, Clone)]
pub struct Dpt {
    /// 0..1 from the root; NaN for cells outside the root's connected part of the graph.
    pub pseudotime: Vec<f64>,
    /// The eigenvalues used (l >= 1), largest first.
    pub eigenvalues: Vec<f64>,
    pub root: usize,
    /// Cells outside the root's part of the graph.
    pub unreached: usize,
}

/// One block Krylov run: the space spanned by `block`, A block, A^2 block, ... up to `size` vectors, each
/// orthogonalised twice against the rest, and the `m` leading Ritz pairs of A on it (Rayleigh-Ritz). A block of b
/// vectors finds eigenvalues of multiplicity up to b, which a single-vector Lanczos run cannot.
fn krylov_run(matvec: &dyn Fn(&[f64], &mut [f64]), n: usize, m: usize, size: usize, block: Vec<Vec<f64>>) -> Result<(Vec<f64>, Vec<Vec<f64>>), String> {
    let (mut q, mut aq): (Vec<Vec<f64>>, Vec<Vec<f64>>) = (Vec::new(), Vec::new());
    let mut cur = block;
    while q.len() < size && !cur.is_empty() {
        let mut next = Vec::new();
        for mut v in cur {
            if q.len() >= size {
                break;
            }
            for _ in 0..2 {
                for qi in &q {
                    let c: f64 = v.iter().zip(qi).map(|(x, y)| x * y).sum();
                    v.iter_mut().zip(qi).for_each(|(x, y)| *x -= c * y);
                }
            }
            let nv = v.iter().map(|x| x * x).sum::<f64>().sqrt();
            if nv < 1e-10 {
                continue;
            }
            v.iter_mut().for_each(|x| *x /= nv);
            let mut w = vec![0.0; n];
            matvec(&v, &mut w);
            next.push(w.clone());
            q.push(v);
            aq.push(w);
        }
        cur = next;
    }
    let s = q.len();
    let mut h = vec![0.0; s * s];
    for i in 0..s {
        for j in i..s {
            let x = 0.5 * (q[i].iter().zip(&aq[j]).map(|(a, b)| a * b).sum::<f64>() + q[j].iter().zip(&aq[i]).map(|(a, b)| a * b).sum::<f64>());
            h[i * s + j] = x;
            h[j * s + i] = x;
        }
    }
    let (vals, vecs) = sym_eig(&h, s).map_err(|e| format!("{e:?}"))?;
    let m = m.min(s);
    let out: Vec<Vec<f64>> = (0..m)
        .map(|c| {
            let mut r = vec![0.0; n];
            for (i, qi) in q.iter().enumerate() {
                let y = vecs[i * s + c];
                r.iter_mut().zip(qi).for_each(|(a, b)| *a += y * b);
            }
            r
        })
        .collect();
    Ok((vals[..m].to_vec(), out))
}

/// The `m` largest eigenpairs of a symmetric operator given by `matvec`: block Krylov with Rayleigh-Ritz, restarted
/// from the wanted Ritz vectors (plus two fresh seeded vectors) until each has a residual |A y - theta y| below 1e-9
/// (at most 20 runs). Returns (values descending, vectors as `m` unit rows of length `n`).
pub fn lanczos_top(matvec: &dyn Fn(&[f64], &mut [f64]), n: usize, m: usize, seed: u64) -> Result<(Vec<f64>, Vec<Vec<f64>>), String> {
    let size = n.min((8 * m).max(120));
    let mut rng = Rng::new(seed);
    let mut fresh = |k: usize| -> Vec<Vec<f64>> { (0..k).map(|_| (0..n).map(|_| rng.next_f64() - 0.5).collect()).collect() };
    let mut best = krylov_run(matvec, n, m, size, fresh(4))?;
    let mut w = vec![0.0; n];
    for _ in 0..20 {
        let worst = best
            .1
            .iter()
            .zip(&best.0)
            .map(|(y, th)| {
                matvec(y, &mut w);
                w.iter().zip(y).map(|(a, b)| (a - th * b).powi(2)).sum::<f64>().sqrt()
            })
            .fold(0.0, f64::max);
        if worst < 1e-9 {
            break;
        }
        let mut block = best.1.clone();
        block.extend(fresh(2));
        best = krylov_run(matvec, n, m, size, block)?;
    }
    Ok(best)
}

/// Diffusion pseudotime of `n` cells (`data` row-major, `d` columns) from cell `root`, with `k` neighbours and
/// `n_eig` diffusion components.
pub fn diffusion_pseudotime(data: &[f64], n: usize, d: usize, k: usize, n_eig: usize, root: usize) -> Result<Dpt, String> {
    if data.len() != n * d || n < k + 2 || root >= n {
        return Err(format!("{n} cells: too few for {k} neighbours, or the root is not one of them"));
    }
    let nb = crate::nndescent::knn_graph(data, n, d, k)?;
    let dist2 = |i: usize, j: usize| -> f64 { (0..d).map(|c| (data[i * d + c] - data[j * d + c]).powi(2)).sum() };
    let sigma: Vec<f64> = (0..n).map(|i| dist2(i, nb[i * k + k - 1] as usize).sqrt().max(1e-12)).collect();
    // the symmetrised graph with the kernel; w_ii = 1
    let mut adj: Vec<Vec<(usize, f64)>> = vec![Vec::new(); n];
    for i in 0..n {
        for &j in &nb[i * k..(i + 1) * k] {
            let j = j as usize;
            let (si, sj) = (sigma[i], sigma[j]);
            let s2 = si * si + sj * sj;
            let w = (2.0 * si * sj / s2).sqrt() * (-dist2(i, j) / s2).exp();
            adj[i].push((j, w));
            adj[j].push((i, w));
        }
    }
    for (i, row) in adj.iter_mut().enumerate() {
        row.sort_by_key(|e| e.0);
        row.dedup_by_key(|e| e.0);
        row.push((i, 1.0));
    }
    // the root's connected part
    let mut part = vec![false; n];
    let mut stack = vec![root];
    part[root] = true;
    while let Some(i) = stack.pop() {
        for &(j, _) in &adj[i] {
            if !part[j] {
                part[j] = true;
                stack.push(j);
            }
        }
    }
    let idx: Vec<usize> = (0..n).filter(|&i| part[i]).collect();
    let mut pos = vec![usize::MAX; n];
    for (p, &i) in idx.iter().enumerate() {
        pos[i] = p;
    }
    let m = idx.len();
    if m < k + 2 {
        return Err(format!("the root's part of the neighbour graph has only {m} cells"));
    }
    let z: Vec<f64> = idx.iter().map(|&i| adj[i].iter().map(|e| e.1).sum()).collect();
    let rows: Vec<Vec<(usize, f64)>> = idx.iter().enumerate().map(|(p, &i)| adj[i].iter().map(|&(j, w)| (pos[j], w / (z[p] * z[pos[j]]))).collect()).collect();
    let deg: Vec<f64> = rows.iter().map(|r| r.iter().map(|e| e.1).sum()).collect();
    let rs: Vec<f64> = deg.iter().map(|x| 1.0 / x.sqrt()).collect();
    let mv = |x: &[f64], y: &mut [f64]| {
        for (p, r) in rows.iter().enumerate() {
            y[p] = rs[p] * r.iter().map(|&(q, w)| w * rs[q] * x[q]).sum::<f64>();
        }
    };
    let n_eig = n_eig.min(m - 2);
    let (vals, vecs) = lanczos_top(&mv, m, n_eig + 1, 7)?;
    // l = 0 is the stationary component (lambda = 1); right eigenvectors of T are D^-1/2 v
    let mut coords: Vec<Vec<f64>> = Vec::new();
    let mut used = Vec::new();
    for l in 1..vals.len() {
        let lam = vals[l];
        if !(lam > 0.0 && lam < 1.0 - 1e-9) {
            continue;
        }
        let f = lam / (1.0 - lam);
        coords.push(vecs[l].iter().zip(&rs).map(|(v, r)| f * v * r).collect());
        used.push(lam);
    }
    if coords.is_empty() {
        return Err("no diffusion component below 1: the cells do not form a trajectory".into());
    }
    let pr = pos[root];
    let raw: Vec<f64> = (0..m).map(|p| coords.iter().map(|c| (c[p] - c[pr]).powi(2)).sum::<f64>().sqrt()).collect();
    let top = raw.iter().cloned().fold(0.0, f64::max).max(1e-300);
    let mut pseudotime = vec![f64::NAN; n];
    for (p, &i) in idx.iter().enumerate() {
        pseudotime[i] = raw[p] / top;
    }
    Ok(Dpt { pseudotime, eigenvalues: used, root, unreached: n - m })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn normal(r: &mut Rng) -> f64 {
        let (u, v) = (r.next_f64().max(1e-300), r.next_f64());
        (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
    }

    fn spearman(a: &[f64], b: &[f64]) -> f64 {
        let rank = |v: &[f64]| {
            let mut o: Vec<usize> = (0..v.len()).collect();
            o.sort_by(|&i, &j| v[i].total_cmp(&v[j]));
            let mut r = vec![0.0; v.len()];
            for (k, &i) in o.iter().enumerate() {
                r[i] = k as f64;
            }
            r
        };
        let (ra, rb) = (rank(a), rank(b));
        let n = a.len() as f64;
        let m = (n - 1.0) / 2.0;
        let cov: f64 = ra.iter().zip(&rb).map(|(x, y)| (x - m) * (y - m)).sum();
        let var: f64 = ra.iter().map(|x| (x - m).powi(2)).sum();
        cov / var
    }

    #[test]
    fn lanczos_finds_the_top_eigenpairs_of_a_known_matrix() {
        // a diagonal operator with known spectrum, rotated by nothing: eigenvalues 1, 0.9, 0.8, ...
        let n = 300;
        let diag: Vec<f64> = (0..n).map(|i| 1.0 - i as f64 / n as f64 * 3.0).collect();
        let mv = |x: &[f64], y: &mut [f64]| y.iter_mut().zip(x).zip(&diag).for_each(|((a, b), c)| *a = b * c);
        let (vals, vecs) = lanczos_top(&mv, n, 4, 1).unwrap();
        for (k, v) in vals.iter().enumerate() {
            assert!((v - diag[k]).abs() < 1e-8, "{vals:?}");
            assert!((vecs[k][k].abs() - 1.0).abs() < 1e-6);
        }
    }

    #[test]
    fn pseudotime_follows_a_curved_path_from_its_root() {
        let mut r = Rng::new(3);
        let n = 1500;
        let t: Vec<f64> = (0..n).map(|_| r.next_f64()).collect();
        let data: Vec<f64> = t.iter().flat_map(|&s| [3.0 * s, (3.0 * s).sin(), 2.0 * s * s]).map(|x| x + 0.03 * normal(&mut r)).collect();
        let root = (0..n).min_by(|&a, &b| t[a].total_cmp(&t[b])).unwrap();
        let dpt = diffusion_pseudotime(&data, n, 3, 15, 10, root).unwrap();
        assert_eq!(dpt.unreached, 0);
        assert_eq!(dpt.pseudotime[root], 0.0);
        let rho = spearman(&dpt.pseudotime, &t);
        assert!(rho > 0.98, "Spearman {rho}");
        assert!(dpt.eigenvalues.windows(2).all(|w| w[0] >= w[1]) && dpt.eigenvalues[0] < 1.0);
    }

    #[test]
    fn both_branches_of_a_fork_run_away_from_the_root_and_a_separate_island_is_unreached() {
        let mut r = Rng::new(5);
        let (mut data, mut t, mut island) = (Vec::new(), Vec::new(), Vec::new());
        for i in 0..2400 {
            let s = r.next_f64();
            // a stem 0..0.5 along x, then two branches going up and down
            let (x, y) = if s < 0.5 { (s, 0.0) } else if i % 2 == 0 { (s, s - 0.5) } else { (s, 0.5 - s) };
            data.extend([2.0 * x + 0.02 * normal(&mut r), 2.0 * y + 0.02 * normal(&mut r)]);
            t.push(s);
            island.push(false);
        }
        for _ in 0..100 {
            data.extend([20.0 + 0.05 * normal(&mut r), 20.0 + 0.05 * normal(&mut r)]);
            t.push(f64::NAN);
            island.push(true);
        }
        let n = t.len();
        let root = (0..2400).min_by(|&a, &b| t[a].total_cmp(&t[b])).unwrap();
        let dpt = diffusion_pseudotime(&data, n, 2, 15, 10, root).unwrap();
        assert_eq!(dpt.unreached, 100);
        assert!((0..n).filter(|&i| island[i]).all(|i| dpt.pseudotime[i].is_nan()));
        for branch in [0usize, 1] {
            let sel: Vec<usize> = (0..2400).filter(|&i| t[i] >= 0.5 && i % 2 == branch).collect();
            let a: Vec<f64> = sel.iter().map(|&i| dpt.pseudotime[i]).collect();
            let b: Vec<f64> = sel.iter().map(|&i| t[i]).collect();
            assert!(spearman(&a, &b) > 0.9, "branch {branch}: {}", spearman(&a, &b));
        }
    }
}
