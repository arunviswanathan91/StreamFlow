//! flowLearn-style threshold transfer (Lux et al., Bioinformatics 2018, doi:10.1093/bioinformatics/bty082), written
//! from the paper alone: flowLearn's code is under a non-commercial academic licence and was never downloaded or
//! read.
//!
//! The method, per channel of a parent population:
//! 1. each sample's density on a common grid of 512 points (Gaussian kernel, Silverman's rule-of-thumb bandwidth);
//! 2. pairwise L1 distances between the densities, and k-medoids on them picks the prototype samples;
//! 3. a user gates the prototypes (1-D thresholds);
//! 4. every other sample's density is aligned to its nearest prototype's by derivative dynamic time warping
//!    (DDTW; Keogh and Pazzani 2001), and each prototype threshold moves to the grid point it is matched with.
//!
//! Choices that are ours: the densities are not smoothed by a cubic spline after the kernel estimate (the paper
//! does; a Gaussian kernel estimate on 512 points is already smooth, and the derivative estimate of DDTW averages
//! neighbours); the kernel estimate is computed on a fine binning of the events (exact for the grid's resolution);
//! a threshold matched to several grid points takes their mean; k-medoids is PAM (build, then swap) with ties to
//! the lower index, so it needs no seed.

/// A regular grid of `m` points from `lo` to `hi`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Grid {
    pub lo: f64,
    pub hi: f64,
    pub m: usize,
}

impl Grid {
    pub fn step(&self) -> f64 {
        (self.hi - self.lo) / (self.m - 1) as f64
    }
    pub fn at(&self, i: f64) -> f64 {
        self.lo + i * self.step()
    }
    /// Continuous grid index of a value.
    pub fn index(&self, v: f64) -> f64 {
        (v - self.lo) / self.step()
    }
}

/// Silverman's rule of thumb, `0.9 min(sd, IQR / 1.34) n^-1/5` (R's bw.nrd0).
pub fn silverman(v: &[f64]) -> f64 {
    let n = v.len() as f64;
    let mut s = v.to_vec();
    s.sort_by(f64::total_cmp);
    let m = s.iter().sum::<f64>() / n;
    let sd = (s.iter().map(|x| (x - m).powi(2)).sum::<f64>() / (n - 1.0).max(1.0)).sqrt();
    let iqr = crate::stats::percentile(&s, 75.0) - crate::stats::percentile(&s, 25.0);
    let lo = if iqr > 0.0 { sd.min(iqr / 1.34) } else { sd };
    let lo = if lo > 0.0 { lo } else if sd > 0.0 { sd } else { s[0].abs().max(1.0) * 0.1 };
    0.9 * lo * n.powf(-0.2)
}

/// Gaussian kernel density of `v` on `grid` (values outside the grid count, their kernels reach in), normalised to
/// integrate to 1 over the grid. Events are binned 8 to a grid step first.
pub fn kde(v: &[f64], grid: &Grid) -> Result<Vec<f64>, String> {
    let finite: Vec<f64> = v.iter().copied().filter(|x| x.is_finite()).collect();
    let v = &finite[..];
    if v.len() < 2 {
        return Err("a density needs at least 2 events".into());
    }
    if !(grid.hi > grid.lo) || grid.m < 8 {
        return Err("the density grid is empty".into());
    }
    let bw = silverman(v);
    let fine = 8;
    let nb = (grid.m - 1) * fine + 1;
    let h = grid.step() / fine as f64;
    // bins reach 4 bandwidths beyond the grid so events just outside still add their tails
    // (a kernel wider than four grids is flat over the grid anyway)
    let pad = (((4.0 * bw) / h).ceil() as usize).min(4 * nb);
    let mut bins = vec![0.0; nb + 2 * pad];
    for &x in v.iter().filter(|x| x.is_finite()) {
        let b = ((x - grid.lo) / h).round() + pad as f64;
        if b >= 0.0 && (b as usize) < bins.len() {
            bins[b as usize] += 1.0;
        }
    }
    let reach = pad as isize;
    let kern: Vec<f64> = (-reach..=reach).map(|t| (-0.5 * (t as f64 * h / bw).powi(2)).exp()).collect();
    let mut out = vec![0.0; grid.m];
    for (g, o) in out.iter_mut().enumerate() {
        let centre = (g * fine + pad) as isize;
        let mut s = 0.0;
        for (t, w) in kern.iter().enumerate() {
            let b = centre + t as isize - reach;
            if b >= 0 && (b as usize) < bins.len() {
                s += w * bins[b as usize];
            }
        }
        *o = s;
    }
    let area: f64 = out.iter().sum::<f64>() * grid.step();
    if !(area > 0.0) {
        return Err("no events fall on the density grid".into());
    }
    Ok(out.into_iter().map(|x| x / area).collect())
}

/// L1 distance between two densities on the same grid.
pub fn l1(a: &[f64], b: &[f64], step: f64) -> f64 {
    a.iter().zip(b).map(|(x, y)| (x - y).abs()).sum::<f64>() * step
}

/// PAM k-medoids on a full `n x n` distance matrix: the medoids (ascending) and each item's medoid.
pub fn k_medoids(dist: &[f64], n: usize, k: usize) -> Result<(Vec<usize>, Vec<usize>), String> {
    if dist.len() != n * n || n == 0 {
        return Err("k-medoids needs a full distance matrix".into());
    }
    let k = k.clamp(1, n);
    let cost = |med: &[usize]| -> f64 { (0..n).map(|i| med.iter().map(|&m| dist[i * n + m]).fold(f64::INFINITY, f64::min)).sum() };
    // build: the item with the least total distance, then greedily the one that lowers the cost most
    let mut med: Vec<usize> = vec![(0..n).min_by(|&a, &b| (0..n).map(|i| dist[i * n + a]).sum::<f64>().total_cmp(&(0..n).map(|i| dist[i * n + b]).sum::<f64>())).unwrap()];
    while med.len() < k {
        let best = (0..n).filter(|c| !med.contains(c)).min_by(|&a, &b| {
            let mut ma = med.clone();
            ma.push(a);
            let mut mb = med.clone();
            mb.push(b);
            cost(&ma).total_cmp(&cost(&mb))
        });
        match best {
            Some(c) => med.push(c),
            None => break,
        }
    }
    // swap until no swap lowers the cost
    loop {
        let base = cost(&med);
        let mut best: Option<(f64, usize, usize)> = None;
        for mi in 0..med.len() {
            for c in 0..n {
                if med.contains(&c) {
                    continue;
                }
                let mut t = med.clone();
                t[mi] = c;
                let ct = cost(&t);
                if ct < base - 1e-12 && best.map_or(true, |b| ct < b.0) {
                    best = Some((ct, mi, c));
                }
            }
        }
        match best {
            Some((_, mi, c)) => med[mi] = c,
            None => break,
        }
    }
    med.sort_unstable();
    let assign = (0..n).map(|i| (0..med.len()).min_by(|&a, &b| dist[i * n + med[a]].total_cmp(&dist[i * n + med[b]])).unwrap()).collect();
    Ok((med, assign))
}

/// Keogh and Pazzani's derivative estimate: the mean of the slope to the left and the slope across the point.
pub fn derivative(q: &[f64]) -> Vec<f64> {
    let n = q.len();
    let mut d = vec![0.0; n];
    for i in 1..n.saturating_sub(1) {
        d[i] = ((q[i] - q[i - 1]) + (q[i + 1] - q[i - 1]) / 2.0) / 2.0;
    }
    if n > 2 {
        d[0] = d[1];
        d[n - 1] = d[n - 2];
    }
    d
}

/// The DDTW warping path between a prototype density and a target density (same length): pairs
/// `(prototype index, target index)` from (0, 0) to (n-1, n-1).
pub fn ddtw_path(proto: &[f64], target: &[f64]) -> Result<Vec<(usize, usize)>, String> {
    let n = proto.len();
    if n != target.len() || n < 3 {
        return Err("the two densities must be on the same grid".into());
    }
    if proto.iter().chain(target).any(|v| !v.is_finite()) {
        return Err("a density holds a value that is not a finite number".into());
    }
    let (dp, dt) = (derivative(proto), derivative(target));
    let mut c = vec![f64::INFINITY; n * n];
    for i in 0..n {
        for j in 0..n {
            let cost = (dp[i] - dt[j]).powi(2);
            let prev = if i == 0 && j == 0 {
                0.0
            } else {
                let a = if i > 0 { c[(i - 1) * n + j] } else { f64::INFINITY };
                let b = if j > 0 { c[i * n + j - 1] } else { f64::INFINITY };
                let d = if i > 0 && j > 0 { c[(i - 1) * n + j - 1] } else { f64::INFINITY };
                a.min(b).min(d)
            };
            c[i * n + j] = cost + prev;
        }
    }
    let (mut i, mut j) = (n - 1, n - 1);
    let mut path = vec![(i, j)];
    while i > 0 || j > 0 {
        let diag = if i > 0 && j > 0 { c[(i - 1) * n + j - 1] } else { f64::INFINITY };
        let up = if i > 0 { c[(i - 1) * n + j] } else { f64::INFINITY };
        let left = if j > 0 { c[i * n + j - 1] } else { f64::INFINITY };
        if diag <= up && diag <= left {
            i -= 1;
            j -= 1;
        } else if up <= left {
            i -= 1;
        } else {
            j -= 1;
        }
        path.push((i, j));
    }
    path.reverse();
    Ok(path)
}

/// Where a prototype grid position (continuous index) lands on the target: the mean target index matched to each
/// of the two neighbouring prototype grid points, interpolated between them.
pub fn map_index(path: &[(usize, usize)], t: f64, n: usize) -> f64 {
    let t = t.clamp(0.0, (n - 1) as f64);
    let mean_at = |p: usize| -> f64 {
        let v: Vec<f64> = path.iter().filter(|(a, _)| *a == p).map(|(_, b)| *b as f64).collect();
        v.iter().sum::<f64>() / v.len().max(1) as f64
    };
    let (f, c) = (t.floor() as usize, t.ceil() as usize);
    if f == c {
        return mean_at(f);
    }
    let w = t - f as f64;
    (1.0 - w) * mean_at(f) + w * mean_at(c)
}

/// Move a threshold (in the grid's units) from a prototype density to a target density by DDTW.
pub fn transfer(proto: &[f64], target: &[f64], grid: &Grid, threshold: f64) -> Result<f64, String> {
    let path = ddtw_path(proto, target)?;
    Ok(grid.at(map_index(&path, grid.index(threshold), grid.m)))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MinStd(f64);
    impl MinStd {
        fn uniform(&mut self) -> f64 {
            self.0 = (16807.0 * self.0) % 2147483647.0;
            self.0 / 2147483647.0
        }
        fn gauss(&mut self) -> f64 {
            let (u, v) = (self.uniform(), self.uniform());
            (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
        }
    }

    /// A negative and a positive population (40% positive), shifted by `shift` and with the positives at `pos`.
    fn sample(seed: f64, shift: f64, pos: f64, n: usize, frac_pos: f64) -> Vec<f64> {
        let mut r = MinStd(seed);
        (0..n).map(|i| if (i as f64) < frac_pos * n as f64 { pos + shift + 0.3 * r.gauss() } else { 1.0 + shift + 0.35 * r.gauss() }).collect()
    }

    #[test]
    fn kde_integrates_to_one_and_peaks_at_the_mode() {
        let v = sample(3.0, 0.0, 3.0, 4000, 0.0);
        let g = Grid { lo: -1.0, hi: 4.0, m: 512 };
        let d = kde(&v, &g).unwrap();
        assert!((d.iter().sum::<f64>() * g.step() - 1.0).abs() < 1e-12);
        let top = (0..512).max_by(|&a, &b| d[a].total_cmp(&d[b])).unwrap();
        assert!((g.at(top as f64) - 1.0).abs() < 0.05, "{}", g.at(top as f64));
        // Silverman's rule against R's bw.nrd0 formula on a fixed vector
        let x = [1.0, 2.0, 3.0, 4.0, 10.0];
        let sd = (x.iter().map(|a| (a - 4.0f64).powi(2)).sum::<f64>() / 4.0).sqrt();
        let want = 0.9 * sd.min(2.0 / 1.34) * 5f64.powf(-0.2);
        assert!((silverman(&x) - want).abs() < 1e-12);
    }

    /// Synthetic truth: the valley threshold of a prototype moved to samples whose whole distribution is shifted
    /// by a known amount, and to ones whose positive population is smaller.
    #[test]
    fn a_threshold_follows_a_known_shift() {
        let g = Grid { lo: -1.0, hi: 5.0, m: 512 };
        let proto = kde(&sample(7.0, 0.0, 3.0, 6000, 0.4), &g).unwrap();
        let t_proto = 2.0; // the valley between 1 and 3
        for (seed, shift) in [(11.0, 0.4), (13.0, -0.3), (17.0, 0.0), (19.0, 0.7)] {
            let target = kde(&sample(seed, shift, 3.0, 6000, 0.4), &g).unwrap();
            let t = transfer(&proto, &target, &g, t_proto).unwrap();
            assert!((t - (t_proto + shift)).abs() < 0.12, "shift {shift}: moved to {t}");
        }
        // a sample with a smaller positive population: the valley stays between the peaks
        let target = kde(&sample(23.0, 0.2, 3.0, 6000, 0.1), &g).unwrap();
        let t = transfer(&proto, &target, &g, t_proto).unwrap();
        assert!(t > 1.6 && t < 2.8, "{t}");
    }

    #[test]
    fn k_medoids_picks_one_prototype_per_group() {
        // two groups of densities: unshifted and shifted by 1
        let g = Grid { lo: -1.0, hi: 6.0, m: 256 };
        let dens: Vec<Vec<f64>> = (0..6).map(|s| kde(&sample(31.0 + s as f64, if s < 3 { 0.0 } else { 1.0 }, 3.0, 3000, 0.4), &g).unwrap()).collect();
        let n = dens.len();
        let dist: Vec<f64> = (0..n * n).map(|t| l1(&dens[t / n], &dens[t % n], g.step())).collect();
        let (med, assign) = k_medoids(&dist, n, 2).unwrap();
        assert_eq!(med.len(), 2);
        assert!(med[0] < 3 && med[1] >= 3, "{med:?}");
        assert_eq!(assign, vec![0, 0, 0, 1, 1, 1]);
        let (one, _) = k_medoids(&dist, n, 1).unwrap();
        assert_eq!(one.len(), 1);
    }

    #[test]
    fn identical_densities_keep_the_threshold() {
        let g = Grid { lo: -1.0, hi: 5.0, m: 512 };
        let d = kde(&sample(5.0, 0.0, 3.0, 3000, 0.3), &g).unwrap();
        let t = transfer(&d, &d, &g, 2.1).unwrap();
        assert!((t - 2.1).abs() < 1e-9, "{t}");
        assert!(ddtw_path(&d, &d[..10]).is_err());
    }
}
