//! flowPeaks (Ge and Sealfon, Bioinformatics 2012, doi:10.1093/bioinformatics/bts300), written clean-room from the
//! paper (the R package is Artistic-1.0 with C++ that needs the GPL'd GSL, and none of it was read):
//!
//! 1. k-means with a large K, chosen per channel by the Freedman-Diaconis bin rule and taken as the median
//!    (Eqs. 1-2: `K_j = (max_j - min_j) / (2 IQR_j n^(-1/3))`, `K = ceil(median K_j)`), seeded by k-means++.
//! 2. A Gaussian finite mixture from those clusters: weight = share of events, mean = cluster mean, covariance
//!    smoothed towards a uniform one, `S~_k = lambda_k h S_k + (1 - lambda_k) h0 S_0` with `lambda_k = n_k / (K + n_k)`
//!    and `S_0 = diag(((max_j - min_j) / K^(1/d))^2)`; h = 1.5, h0 = 1 (the paper's defaults).
//! 3. A hill climb on that density from every k-means centre (Algorithm A1: step along the gradient, step size
//!    capped by the cluster's smallest smoothed SD, doubled after two successes, halved after a failure, jumping
//!    to a new cluster's centre when that is higher), so centres that climb to the same peak are one cluster.
//! 4. Peaks are merged (Algorithm A2) when they lie within twice the sum of their clusters' nearest-centre
//!    distances and the density between them is close to the straight line joining them:
//!    `tol = max_t |f(z_t) - f^(z_t)| / f^(z_t) * sqrt(((n_L(x) + n_L(y)) / 2) / (n / K)) <= tol0`.
//!    Merging the closest mergeable pair until none is left gives the connected components of the "mergeable" graph,
//!    which is how it is computed here.
//!
//! Choices that are ours, not the paper's: Lloyd's k-means only (the paper adds a Hartigan-Wong pass);
//! `tol0 = 0.1` (the paper gives no default); K is capped (`Params::k_max`, and at most n / 10) so a long tail
//! cannot ask for thousands of centres; the optional outlier step of section 2.5 (off by default in the paper) is
//! not done. Every event belongs to the merged cluster of its k-means cluster.

use crate::kmeans::kmeans;

#[derive(Debug, Clone)]
pub struct Params {
    /// Covariance inflation of a cluster's own covariance (paper default 1.5).
    pub h: f64,
    /// Weight of the uniform covariance (paper default 1).
    pub h0: f64,
    /// Merge peaks whose tolerance is at most this (0.1).
    pub tol: f64,
    /// Fix K instead of the Freedman-Diaconis rule.
    pub k: Option<usize>,
    /// The most k-means clusters used (the rule's K above this is capped and said).
    pub k_max: usize,
    pub seed: u64,
}

impl Default for Params {
    fn default() -> Self {
        Params { h: 1.5, h0: 1.0, tol: 0.1, k: None, k_max: 400, seed: 1 }
    }
}

#[derive(Debug, Clone)]
pub struct FlowPeaks {
    /// Final cluster of every event, numbered by size (0 = largest).
    pub labels: Vec<usize>,
    pub n_clusters: usize,
    /// K from the Freedman-Diaconis rule, and the K used (after the cap and dropping empty clusters).
    pub k_rule: usize,
    pub k_used: usize,
    /// Number of distinct density peaks the centres climbed to, before merging.
    pub peaks: usize,
    /// k-means centres (`k_used x d`) and the final cluster of each: the model that places new events.
    pub centres: Vec<f64>,
    pub group: Vec<usize>,
}

/// Freedman-Diaconis K (Eqs. 1-2): the median over channels of range / (2 IQR n^-1/3), rounded up. Channels with no
/// spread are left out; with none left, 1.
pub fn k_freedman_diaconis(x: &[f64], n: usize, d: usize) -> usize {
    let mut ks = Vec::new();
    for j in 0..d {
        let mut v: Vec<f64> = (0..n).map(|i| x[i * d + j]).collect();
        v.sort_by(f64::total_cmp);
        let q = |p: f64| crate::stats::percentile(&v, p);
        let iqr = q(75.0) - q(25.0);
        let range = v[n - 1] - v[0];
        if iqr > 0.0 && range > 0.0 {
            ks.push(range / (2.0 * iqr * (n as f64).powf(-1.0 / 3.0)));
        }
    }
    if ks.is_empty() {
        return 1;
    }
    ks.sort_by(f64::total_cmp);
    let m = ks.len();
    let med = if m % 2 == 1 { ks[m / 2] } else { 0.5 * (ks[m / 2 - 1] + ks[m / 2]) };
    med.ceil().max(1.0) as usize
}

/// Lower-triangular Cholesky factor of a symmetric `d x d` matrix, `None` if it is not positive definite.
pub(crate) fn cholesky(a: &[f64], d: usize) -> Option<Vec<f64>> {
    let mut l = vec![0.0; d * d];
    for i in 0..d {
        for j in 0..=i {
            let mut s = a[i * d + j];
            for k in 0..j {
                s -= l[i * d + k] * l[j * d + k];
            }
            if i == j {
                if !(s > 0.0) || !s.is_finite() {
                    return None;
                }
                l[i * d + i] = s.sqrt();
            } else {
                l[i * d + j] = s / l[j * d + j];
            }
        }
    }
    Some(l)
}

/// Inverse of `L L^T` from its Cholesky factor.
pub(crate) fn chol_inverse(l: &[f64], d: usize) -> Vec<f64> {
    // invert L (lower triangular), then inv = L^-T L^-1
    let mut li = vec![0.0; d * d];
    for i in 0..d {
        li[i * d + i] = 1.0 / l[i * d + i];
        for j in 0..i {
            let mut s = 0.0;
            for k in j..i {
                s -= l[i * d + k] * li[k * d + j];
            }
            li[i * d + j] = s / l[i * d + i];
        }
    }
    let mut inv = vec![0.0; d * d];
    for i in 0..d {
        for j in 0..=i {
            let s: f64 = (i.max(j)..d).map(|k| li[k * d + i] * li[k * d + j]).sum();
            inv[i * d + j] = s;
            inv[j * d + i] = s;
        }
    }
    inv
}

/// The smoothed Gaussian mixture density, evaluated in logs.
struct Density {
    d: usize,
    mu: Vec<f64>,
    prec: Vec<f64>,
    /// log(w_k) - d/2 log(2 pi) - 1/2 log det S~_k
    logc: Vec<f64>,
}

impl Density {
    fn k(&self) -> usize {
        self.logc.len()
    }
    /// log f(x), and the gradient of log f when asked (the direction of f's own gradient).
    fn eval(&self, x: &[f64], grad: Option<&mut Vec<f64>>) -> f64 {
        let (d, k) = (self.d, self.k());
        let mut lp = vec![0.0; k];
        let mut diff = vec![0.0; d];
        let mut pd = vec![0.0; k * d];
        for c in 0..k {
            for j in 0..d {
                diff[j] = x[j] - self.mu[c * d + j];
            }
            let p = &self.prec[c * d * d..(c + 1) * d * d];
            let mut q = 0.0;
            for a in 0..d {
                let s: f64 = (0..d).map(|b| p[a * d + b] * diff[b]).sum();
                pd[c * d + a] = s;
                q += diff[a] * s;
            }
            lp[c] = self.logc[c] - 0.5 * q;
        }
        let m = lp.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
        let s: f64 = lp.iter().map(|v| (v - m).exp()).sum();
        let lf = m + s.ln();
        if let Some(g) = grad {
            g.clear();
            g.resize(d, 0.0);
            for c in 0..k {
                let r = (lp[c] - lf).exp();
                if r > 0.0 {
                    for a in 0..d {
                        g[a] -= r * pd[c * d + a];
                    }
                }
            }
        }
        lf
    }
}

fn dist(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(x, y)| (x - y) * (x - y)).sum::<f64>().sqrt()
}

fn nearest(centres: &[f64], d: usize, x: &[f64]) -> usize {
    let k = centres.len() / d;
    (0..k).min_by(|&a, &b| dist(&centres[a * d..(a + 1) * d], x).total_cmp(&dist(&centres[b * d..(b + 1) * d], x))).unwrap_or(0)
}

/// Cluster `x` (`n x d`, row-major, the clustering scale) by flowPeaks.
pub fn flowpeaks(x: &[f64], n: usize, d: usize, p: &Params) -> Result<FlowPeaks, String> {
    if d == 0 || x.len() != n * d {
        return Err(format!("flowPeaks: data length {} is not {n} x {d}", x.len()));
    }
    if n < 20 {
        return Err(format!("flowPeaks needs at least 20 events, not {n}"));
    }
    if x.iter().any(|v| !v.is_finite()) {
        return Err("flowPeaks: the data hold NaN or infinite values".into());
    }
    if !(p.h > 0.0) || !(p.h0 > 0.0) || !(p.tol >= 0.0) {
        return Err("flowPeaks: h and h0 must be positive and tol not negative".into());
    }
    let k_rule = p.k.unwrap_or_else(|| k_freedman_diaconis(x, n, d));
    let k_try = k_rule.clamp(1, p.k_max.max(1).min((n / 10).max(1)));
    let km = kmeans(x, n, d, k_try, 1, 100, p.seed)?;
    // drop empty clusters (k-means restarts them, but a duplicate point can still leave one empty)
    let mut count = vec![0usize; k_try];
    for &l in &km.labels {
        count[l] += 1;
    }
    let keep: Vec<usize> = (0..k_try).filter(|&c| count[c] > 0).collect();
    let mut remap = vec![usize::MAX; k_try];
    for (new, &old) in keep.iter().enumerate() {
        remap[old] = new;
    }
    let k = keep.len();
    let lab: Vec<usize> = km.labels.iter().map(|&l| remap[l]).collect();
    let nk: Vec<f64> = keep.iter().map(|&c| count[c] as f64).collect();
    let mut mu = vec![0.0; k * d];
    for i in 0..n {
        for j in 0..d {
            mu[lab[i] * d + j] += x[i * d + j];
        }
    }
    for c in 0..k {
        for j in 0..d {
            mu[c * d + j] /= nk[c];
        }
    }
    let mut cov = vec![0.0; k * d * d];
    for i in 0..n {
        let c = lab[i];
        for a in 0..d {
            let da = x[i * d + a] - mu[c * d + a];
            for b in 0..=a {
                cov[c * d * d + a * d + b] += da * (x[i * d + b] - mu[c * d + b]);
            }
        }
    }
    // the uniform covariance over the data range
    let range: Vec<f64> = (0..d)
        .map(|j| {
            let (lo, hi) = (0..n).fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), i| (lo.min(x[i * d + j]), hi.max(x[i * d + j])));
            (hi - lo).max(1e-9)
        })
        .collect();
    let kd = (k as f64).powf(1.0 / d as f64);
    let s0: Vec<f64> = range.iter().map(|r| (r / kd).powi(2)).collect();
    let ln2pi = (2.0 * std::f64::consts::PI).ln();
    let (mut prec, mut logc, mut beta_max) = (vec![0.0; k * d * d], vec![0.0; k], vec![0.0; k]);
    for c in 0..k {
        let lam = nk[c] / (k as f64 + nk[c]);
        let denom = (nk[c] - 1.0).max(1.0);
        let mut s = vec![0.0; d * d];
        for a in 0..d {
            for b in 0..=a {
                let v = if nk[c] > 1.0 { cov[c * d * d + a * d + b] / denom } else { 0.0 };
                let sm = lam * p.h * v + if a == b { (1.0 - lam) * p.h0 * s0[a] } else { 0.0 };
                s[a * d + b] = sm;
                s[b * d + a] = sm;
            }
        }
        let l = cholesky(&s, d).ok_or_else(|| format!("flowPeaks: the smoothed covariance of k-means cluster {} is not positive definite", c + 1))?;
        let logdet: f64 = 2.0 * (0..d).map(|a| l[a * d + a].ln()).sum::<f64>();
        prec[c * d * d..(c + 1) * d * d].copy_from_slice(&chol_inverse(&l, d));
        logc[c] = (nk[c] / n as f64).ln() - 0.5 * d as f64 * ln2pi - 0.5 * logdet;
        beta_max[c] = (0..d).map(|a| s[a * d + a].sqrt()).fold(f64::INFINITY, f64::min);
    }
    let dens = Density { d, mu: mu.clone(), prec, logc };
    // nearest-neighbour centre distance S_k
    let s_nn: Vec<f64> = (0..k).map(|c| (0..k).filter(|&o| o != c).map(|o| dist(&mu[c * d..(c + 1) * d], &mu[o * d..(o + 1) * d])).fold(f64::INFINITY, f64::min)).collect();

    // ---- Algorithm A1: climb from every centre ----
    let mut peak_at = vec![0.0; k * d];
    let mut g = Vec::with_capacity(d);
    for c in 0..k {
        let mut xn: Vec<f64> = mu[c * d..(c + 1) * d].to_vec();
        let mut kn = c;
        let mut beta = beta_max[c] / 10.0;
        let beta_min = beta_max[c] * 1e-4;
        let mut nsuc = 0;
        let mut fx = dens.eval(&xn, Some(&mut g));
        for _ in 0..2000 {
            let gn = g.iter().map(|v| v * v).sum::<f64>().sqrt();
            if beta < beta_min || gn * beta_max[kn] < 1e-9 {
                break;
            }
            let y: Vec<f64> = (0..d).map(|a| xn[a] + beta * g[a] / gn).collect();
            let mut gy = Vec::with_capacity(d);
            let fy = dens.eval(&y, Some(&mut gy));
            if fy > fx {
                nsuc += 1;
                if nsuc >= 2 {
                    beta = (2.0 * beta).min(beta_max[kn]);
                }
                let k1 = nearest(&mu, d, &y);
                xn = y;
                fx = fy;
                g = gy;
                if k1 != kn {
                    kn = k1;
                    beta = beta_max[k1] / 10.0;
                    let centre = &mu[k1 * d..(k1 + 1) * d];
                    let mut gc = Vec::with_capacity(d);
                    let fc = dens.eval(centre, Some(&mut gc));
                    if fc > fx {
                        xn = centre.to_vec();
                        fx = fc;
                        g = gc;
                    }
                }
            } else {
                beta /= 2.0;
                nsuc = 0;
            }
        }
        peak_at[c * d..(c + 1) * d].copy_from_slice(&xn);
    }
    // centres that reached the same peak (within a small share of the step scale) share it
    let mut peak_of = vec![usize::MAX; k];
    let mut peaks: Vec<Vec<f64>> = Vec::new();
    let mut peak_cluster: Vec<usize> = Vec::new();
    let mut peak_n: Vec<f64> = Vec::new();
    for c in 0..k {
        let pc = &peak_at[c * d..(c + 1) * d];
        let found = (0..peaks.len()).find(|&q| dist(&peaks[q], pc) < 0.05 * beta_max[c].min(beta_max[peak_cluster[q]]));
        match found {
            Some(q) => peak_of[c] = q,
            None => {
                peak_of[c] = peaks.len();
                let lc = nearest(&mu, d, pc);
                peaks.push(pc.to_vec());
                peak_cluster.push(lc);
                peak_n.push(nk[lc]);
            }
        }
    }
    let np = peaks.len();
    // ---- Algorithm A2: merge peaks joined by a nearly straight density ----
    let mut parent: Vec<usize> = (0..np).collect();
    fn find(p: &mut Vec<usize>, a: usize) -> usize {
        let mut r = a;
        while p[r] != r {
            r = p[r];
        }
        let mut a = a;
        while p[a] != r {
            let nx = p[a];
            p[a] = r;
            a = nx;
        }
        r
    }
    let lf_peak: Vec<f64> = peaks.iter().map(|pk| dens.eval(pk, None)).collect();
    let per = n as f64 / k as f64;
    let steps = 64;
    for a in 0..np {
        for b in a + 1..np {
            let dd = dist(&peaks[a], &peaks[b]);
            if dd > 2.0 * (s_nn[peak_cluster[a]] + s_nn[peak_cluster[b]]) {
                continue;
            }
            let size = (((peak_n[a] + peak_n[b]) / 2.0) / per).sqrt();
            let mut worst = 0.0f64;
            let mut z = vec![0.0; d];
            for s in 1..steps {
                let t = s as f64 / steps as f64;
                for j in 0..d {
                    z[j] = peaks[a][j] + t * (peaks[b][j] - peaks[a][j]);
                }
                let lz = dens.eval(&z, None);
                // log of the straight line between the two peak heights
                let (u, v) = ((1.0 - t).ln() + lf_peak[a], t.ln() + lf_peak[b]);
                let m = u.max(v);
                let lline = m + ((u - m).exp() + (v - m).exp()).ln();
                worst = worst.max(((lz - lline).exp() - 1.0).abs());
            }
            if worst * size <= p.tol {
                let (ra, rb) = (find(&mut parent, a), find(&mut parent, b));
                if ra != rb {
                    parent[ra.max(rb)] = ra.min(rb);
                }
            }
        }
    }
    let roots: Vec<usize> = (0..np).map(|q| find(&mut parent, q)).collect();
    let mut root_ids: Vec<usize> = roots.clone();
    root_ids.sort_unstable();
    root_ids.dedup();
    let group_raw: Vec<usize> = (0..k).map(|c| root_ids.binary_search(&roots[peak_of[c]]).unwrap()).collect();
    // number the final clusters by size, largest first
    let ng = root_ids.len();
    let mut size = vec![0usize; ng];
    for &l in &lab {
        size[group_raw[l]] += 1;
    }
    let mut order: Vec<usize> = (0..ng).collect();
    order.sort_by(|a, b| size[*b].cmp(&size[*a]).then(a.cmp(b)));
    let mut rank = vec![0usize; ng];
    for (r, &g0) in order.iter().enumerate() {
        rank[g0] = r;
    }
    let group: Vec<usize> = group_raw.iter().map(|&g0| rank[g0]).collect();
    let labels = lab.iter().map(|&l| group[l]).collect();
    Ok(FlowPeaks { labels, n_clusters: ng, k_rule, k_used: k, peaks: np, centres: mu, group })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    fn gauss(r: &mut Rng) -> f64 {
        let (u, v) = (r.next_f64().max(1e-300), r.next_f64());
        (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
    }

    /// Well-separated Gaussian blobs with known membership.
    fn blobs(centres: &[(f64, f64)], sizes: &[usize], sd: f64, seed: u64) -> (Vec<f64>, Vec<usize>) {
        let mut r = Rng::new(seed);
        let (mut x, mut t) = (Vec::new(), Vec::new());
        for (c, (&(cx, cy), &m)) in centres.iter().zip(sizes).enumerate() {
            for _ in 0..m {
                x.push(cx + sd * gauss(&mut r));
                x.push(cy + sd * gauss(&mut r));
                t.push(c);
            }
        }
        (x, t)
    }

    /// Park-Miller minimal standard generator and Box-Muller: the same numbers as the R script that ran the
    /// flowPeaks package for the reference values below (outside the repo; only its printed numbers are here).
    pub(crate) struct MinStd(f64);
    impl MinStd {
        pub(crate) fn uniform(&mut self) -> f64 {
            self.0 = (16807.0 * self.0) % 2147483647.0;
            self.0 / 2147483647.0
        }
        pub(crate) fn gauss(&mut self) -> f64 {
            let (u, v) = (self.uniform(), self.uniform());
            (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
        }
    }

    fn minstd_blobs(centres: &[(f64, f64)], sizes: &[usize], sd: f64, seed: u64) -> (Vec<f64>, Vec<usize>) {
        let mut r = MinStd(seed as f64);
        let (mut x, mut t) = (Vec::new(), Vec::new());
        for (c, (&(cx, cy), &m)) in centres.iter().zip(sizes).enumerate() {
            for _ in 0..m {
                x.push(cx + sd * r.gauss());
                x.push(cy + sd * r.gauss());
                t.push(c);
            }
        }
        (x, t)
    }

    /// Reference: the flowPeaks R package (1.x, Bioconductor 3.24, default settings) on the same data gave
    /// K (k-means clusters), the number of clusters and the ARI against the truth printed in each row.
    #[test]
    fn agrees_with_the_flowpeaks_package_on_reference_data() {
        let mut elong = MinStd(9.0);
        let mut ex = Vec::new();
        for _ in 0..4000 {
            let a = 6.0 * elong.gauss();
            let b = 0.6 * elong.gauss();
            ex.extend([a, b]);
        }
        for _ in 0..1000 {
            let a = 0.6 * elong.gauss();
            let b = 10.0 + 0.6 * elong.gauss();
            ex.extend([a, b]);
        }
        let et: Vec<usize> = (0..5000).map(|i| usize::from(i >= 4000)).collect();
        let cases: Vec<(&str, (Vec<f64>, Vec<usize>), usize, usize, f64)> = vec![
            ("blobs4", minstd_blobs(&[(0.0, 0.0), (8.0, 0.0), (0.0, 8.0), (8.0, 8.0)], &[3000, 1500, 600, 200], 1.0, 4), 46, 4, 0.9998),
            ("close2", minstd_blobs(&[(0.0, 0.0), (3.2, 0.0)], &[2000, 2000], 1.0, 7), 35, 2, 0.7876),
            ("touching3", minstd_blobs(&[(0.0, 0.0), (4.0, 0.0), (2.0, 3.5)], &[2500, 1200, 800], 1.0, 11), 37, 3, 0.8561),
            ("elongated", (ex, et), 83, 2, 1.0),
        ];
        for (name, (x, truth), k_ref, c_ref, ari_ref) in cases {
            let n = truth.len();
            assert_eq!(k_freedman_diaconis(&x, n, 2), k_ref, "{name}: Freedman-Diaconis K");
            let r = flowpeaks(&x, n, 2, &Params::default()).unwrap();
            assert_eq!(r.n_clusters, c_ref, "{name}: clusters (peaks {}, K {})", r.peaks, r.k_used);
            let ari = crate::cluster::adjusted_rand_index(&truth, &r.labels);
            assert!((ari - ari_ref).abs() < 0.05, "{name}: ARI {ari} against the package's {ari_ref}");
        }
    }

    #[test]
    fn freedman_diaconis_k_is_the_median_of_the_channels() {
        // uniform on [0, 1]: IQR 0.5, range 1, so K_j = 1 / (2 * 0.5 * n^-1/3) = n^1/3
        let n = 1000;
        let x: Vec<f64> = (0..n).flat_map(|i| [i as f64 / (n - 1) as f64, 2.0 * i as f64 / (n - 1) as f64]).collect();
        let k = k_freedman_diaconis(&x, n, 2);
        assert!((k as f64 - 10.0).abs() <= 1.0, "{k}");
    }

    #[test]
    fn recovers_separated_blobs_of_unequal_size_from_many_kmeans_clusters() {
        let (x, truth) = blobs(&[(0.0, 0.0), (8.0, 0.0), (0.0, 8.0), (8.0, 8.0)], &[3000, 1500, 600, 200], 1.0, 4);
        let n = truth.len();
        let r = flowpeaks(&x, n, 2, &Params::default()).unwrap();
        assert!(r.k_used > 10, "many k-means clusters: {}", r.k_used);
        assert_eq!(r.n_clusters, 4, "peaks {} k {}", r.peaks, r.k_used);
        let ari = crate::cluster::adjusted_rand_index(&truth, &r.labels);
        assert!(ari > 0.97, "ARI {ari}");
        // seeded: the same answer twice
        assert_eq!(flowpeaks(&x, n, 2, &Params::default()).unwrap().labels, r.labels);
    }

    #[test]
    fn a_long_elongated_cluster_stays_one_cluster() {
        // a stretched blob (not round): k-means cuts it in many pieces, the density has one ridge
        let mut r = Rng::new(9);
        let mut x = Vec::new();
        for _ in 0..4000 {
            let t = gauss(&mut r);
            x.push(6.0 * t);
            x.push(0.6 * gauss(&mut r));
        }
        for _ in 0..1000 {
            x.push(gauss(&mut r) * 0.6);
            x.push(10.0 + gauss(&mut r) * 0.6);
        }
        let res = flowpeaks(&x, 5000, 2, &Params::default()).unwrap();
        assert_eq!(res.n_clusters, 2, "peaks {} k {}", res.peaks, res.k_used);
        let big = res.labels[..4000].iter().filter(|&&l| l == res.labels[0]).count();
        assert!(big > 3950, "{big}");
    }

    #[test]
    fn refuses_bad_input() {
        assert!(flowpeaks(&[0.0; 10], 5, 2, &Params::default()).is_err());
        assert!(flowpeaks(&[f64::NAN; 200], 100, 2, &Params::default()).is_err());
    }

    #[test]
    fn cholesky_inverse_is_the_inverse() {
        let a = [4.0, 1.0, 0.5, 1.0, 3.0, 0.2, 0.5, 0.2, 2.0];
        let l = cholesky(&a, 3).unwrap();
        let inv = chol_inverse(&l, 3);
        for i in 0..3 {
            for j in 0..3 {
                let s: f64 = (0..3).map(|k| a[i * 3 + k] * inv[k * 3 + j]).sum();
                assert!((s - if i == j { 1.0 } else { 0.0 }).abs() < 1e-12);
            }
        }
    }
}
