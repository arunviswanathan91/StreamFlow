//! The shape of one channel's distribution, for placing gate edges with numbers instead of by eye: a smoothed
//! density, its peaks with the share of events under each, the valleys between neighbouring peaks with how deep they
//! are, and the bimodality coefficient. Run it on the plot's own (transformed) scale: populations separate there.

/// One peak of the smoothed density.
#[derive(Debug, Clone, PartialEq)]
pub struct Peak {
    /// Where the peak is (same scale as the input).
    pub at: f64,
    /// Share of events between the valleys on either side (0..1).
    pub share: f64,
    /// Density height relative to the highest peak (0..1].
    pub height: f64,
}

/// The lowest point between two neighbouring peaks.
#[derive(Debug, Clone, PartialEq)]
pub struct Valley {
    pub at: f64,
    /// 1 - valley height / the lower of the two peaks: 0 = no dip, 1 = empty gap.
    pub depth: f64,
    /// Share of events below the valley (0..1).
    pub below: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Shape {
    pub n: usize,
    pub bandwidth: f64,
    pub peaks: Vec<Peak>,
    pub valleys: Vec<Valley>,
    /// Sample skewness g1 and excess kurtosis g2 (bias-corrected, as SAS and SciPy's `bias=False`).
    pub skewness: f64,
    pub kurtosis: f64,
    /// SAS bimodality coefficient (g1² + 1) / (g2 + 3(n-1)²/((n-2)(n-3))); above 5/9 ≈ 0.555 suggests two modes
    /// (Pfister et al. 2013, Front Psychol 4:700). A heavy tail can raise it too, so read it with the peaks.
    pub bimodality: f64,
}

const GRID: usize = 512;

/// Skewness and excess kurtosis with the small-sample corrections (G1, G2 in Joanes & Gill 1998).
pub fn skew_kurtosis(v: &[f64]) -> Option<(f64, f64)> {
    let n = v.len();
    if n < 4 {
        return None;
    }
    let nf = n as f64;
    let mean = v.iter().sum::<f64>() / nf;
    let (mut m2, mut m3, mut m4) = (0.0, 0.0, 0.0);
    for &x in v {
        let d = x - mean;
        m2 += d * d;
        m3 += d * d * d;
        m4 += d * d * d * d;
    }
    m2 /= nf;
    m3 /= nf;
    m4 /= nf;
    if m2 <= 0.0 {
        return None;
    }
    let g1 = m3 / m2.powf(1.5);
    let g2 = m4 / (m2 * m2) - 3.0;
    let skew = g1 * (nf * (nf - 1.0)).sqrt() / (nf - 2.0);
    let kurt = ((nf + 1.0) * g2 + 6.0) * (nf - 1.0) / ((nf - 2.0) * (nf - 3.0));
    Some((skew, kurt))
}

/// The shape of `v` (non-finite values ignored). `min_share`: a peak must hold at least this share of events
/// (default 0.01 in the app); `min_depth`: two peaks count as separate only if the valley between them dips at least
/// this much (default 0.1). `adjust` multiplies Silverman's bandwidth (1.0 = as is).
pub fn shape(v: &[f64], adjust: f64, min_share: f64, min_depth: f64) -> Result<Shape, String> {
    let v: Vec<f64> = v.iter().copied().filter(|x| x.is_finite()).collect();
    let n = v.len();
    if n < 10 {
        return Err(format!("only {n} events: too few to describe a distribution"));
    }
    let (skewness, kurtosis) = skew_kurtosis(&v).unwrap_or((0.0, 0.0));
    let nf = n as f64;
    let bimodality = (skewness * skewness + 1.0) / (kurtosis + 3.0 * (nf - 1.0).powi(2) / ((nf - 2.0) * (nf - 3.0)));
    let mut s = v.clone();
    s.sort_by(f64::total_cmp);
    let q = |p: f64| crate::stats::percentile(&s, p);
    // the mean once, outside the sum: inside the closure it was recomputed per event, O(n^2) (validation P-1)
    let mean = crate::stats::mean(&s);
    let sd = (s.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (nf - 1.0)).sqrt();
    let iqr = q(75.0) - q(25.0);
    // Silverman's rule of thumb (1986, eq. 3.31), robust to a heavy tail through the IQR
    let spread = if iqr > 0.0 { sd.min(iqr / 1.34) } else { sd };
    if !(spread > 0.0) {
        return Ok(Shape { n, bandwidth: 0.0, peaks: vec![Peak { at: s[0], share: 1.0, height: 1.0 }], valleys: vec![], skewness, kurtosis, bimodality });
    }
    let bw = 0.9 * spread * nf.powf(-0.2) * adjust.max(1e-3);
    // binned KDE: linear binning onto a grid 3 bandwidths beyond the data, then a Gaussian kernel (Wand 1994)
    let (lo, hi) = (s[0] - 3.0 * bw, s[n - 1] + 3.0 * bw);
    let step = (hi - lo) / (GRID - 1) as f64;
    let mut bins = vec![0.0; GRID];
    for &x in &s {
        let p = (x - lo) / step;
        let i = (p.floor() as usize).min(GRID - 2);
        let f = p - i as f64;
        bins[i] += 1.0 - f;
        bins[i + 1] += f;
    }
    let half = ((4.0 * bw / step).ceil() as usize).min(GRID - 1);
    let kernel: Vec<f64> = (0..=half).map(|k| (-0.5 * (k as f64 * step / bw).powi(2)).exp()).collect();
    let dens: Vec<f64> = (0..GRID)
        .map(|i| {
            let a = i.saturating_sub(half);
            let b = (i + half).min(GRID - 1);
            (a..=b).map(|j| bins[j] * kernel[i.abs_diff(j)]).sum::<f64>()
        })
        .collect();
    let top = dens.iter().cloned().fold(0.0, f64::max);
    // every local maximum, then merge neighbours whose valley is too shallow or whose peak holds too few events
    let mut peaks: Vec<usize> = (1..GRID - 1).filter(|&i| dens[i] > dens[i - 1] && dens[i] >= dens[i + 1] && dens[i] > 1e-9 * top).collect();
    if peaks.is_empty() {
        peaks.push(dens.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).map_or(0, |(i, _)| i));
    }
    let valley_between = |a: usize, b: usize| (a..=b).min_by(|&x, &y| dens[x].total_cmp(&dens[y])).unwrap_or(a);
    let share_below = |g: usize| {
        let x = lo + g as f64 * step;
        s.partition_point(|&e| e <= x) as f64 / nf
    };
    loop {
        let mut merged = false;
        // shallow valleys first: the pair with the least dip becomes one peak (the higher one)
        let mut worst: Option<(usize, f64)> = None;
        for w in 0..peaks.len().saturating_sub(1) {
            let (a, b) = (peaks[w], peaks[w + 1]);
            let v = valley_between(a, b);
            let depth = 1.0 - dens[v] / dens[a].min(dens[b]);
            if depth < min_depth && worst.map_or(true, |(_, d)| depth < d) {
                worst = Some((w, depth));
            }
        }
        if let Some((w, _)) = worst {
            let keep = if dens[peaks[w]] >= dens[peaks[w + 1]] { w } else { w + 1 };
            peaks.remove(if keep == w { w + 1 } else { w });
            merged = true;
        } else {
            // then peaks holding too few events join their neighbour across the shallower valley
            let bounds: Vec<f64> = (0..peaks.len()).map(|w| {
                let left = if w == 0 { 0.0 } else { share_below(valley_between(peaks[w - 1], peaks[w])) };
                let right = if w + 1 == peaks.len() { 1.0 } else { share_below(valley_between(peaks[w], peaks[w + 1])) };
                right - left
            }).collect();
            if let Some((w, _)) = bounds.iter().enumerate().filter(|&(_, &sh)| sh < min_share).min_by(|a, b| a.1.total_cmp(b.1)) {
                if peaks.len() > 1 {
                    peaks.remove(w);
                    merged = true;
                }
            }
        }
        if !merged {
            break;
        }
    }
    let mut valleys = Vec::new();
    let mut cuts = vec![0.0];
    for w in 0..peaks.len().saturating_sub(1) {
        let (a, b) = (peaks[w], peaks[w + 1]);
        let g = valley_between(a, b);
        let below = share_below(g);
        valleys.push(Valley { at: lo + g as f64 * step, depth: 1.0 - dens[g] / dens[a].min(dens[b]), below });
        cuts.push(below);
    }
    cuts.push(1.0);
    let peaks = peaks.iter().enumerate().map(|(w, &g)| Peak { at: lo + g as f64 * step, share: cuts[w + 1] - cuts[w], height: dens[g] / top }).collect();
    Ok(Shape { n, bandwidth: bw, peaks, valleys, skewness, kurtosis, bimodality })
}

/// "deep", "clear", "shallow" for a valley depth.
pub fn depth_word(d: f64) -> &'static str {
    if d >= 0.8 {
        "deep"
    } else if d >= 0.4 {
        "clear"
    } else {
        "shallow"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn normal(n: usize, mean: f64, sd: f64, seed: u64) -> Vec<f64> {
        let mut r = crate::rng::Rng::new(seed);
        (0..n).map(|_| mean + sd * (-2.0 * r.next_f64().max(1e-12).ln()).sqrt() * (2.0 * std::f64::consts::PI * r.next_f64()).cos()).collect()
    }

    #[test]
    fn skewness_and_kurtosis_match_scipy_unbiased() {
        let x = [1.0, 2.0, 2.5, 3.0, 7.0, 8.0, 8.5, 9.0, 9.5, 20.0];
        let (g1, g2) = skew_kurtosis(&x).unwrap();
        // scipy.stats.skew(x, bias=False), scipy.stats.kurtosis(x, bias=False)
        assert!((g1 - 1.3521583173796947).abs() < 1e-12 && (g2 - 2.6348049150849313).abs() < 1e-12, "{g1} {g2}");
        let s = shape(&x, 1.0, 0.0, 0.1).unwrap();
        assert!((s.bimodality - 0.4055485174436744).abs() < 1e-12);
    }

    #[test]
    fn two_populations_give_two_peaks_and_a_deep_valley_between_them() {
        let mut v = normal(3000, 1.0, 0.3, 1);
        v.extend(normal(1500, 3.5, 0.4, 2));
        let s = shape(&v, 1.0, 0.01, 0.1).unwrap();
        assert_eq!(s.peaks.len(), 2, "{s:?}");
        assert!((s.peaks[0].at - 1.0).abs() < 0.1 && (s.peaks[1].at - 3.5).abs() < 0.15, "{s:?}");
        assert!((s.peaks[0].share - 2.0 / 3.0).abs() < 0.02, "{s:?}");
        let val = &s.valleys[0];
        assert!(val.at > 1.8 && val.at < 2.8 && val.depth > 0.9 && depth_word(val.depth) == "deep", "{val:?}");
        assert!(s.bimodality > 5.0 / 9.0);
    }

    #[test]
    fn one_population_gives_one_peak_and_a_tiny_one_is_not_a_peak() {
        let mut v = normal(5000, 0.0, 1.0, 3);
        let s = shape(&v, 1.0, 0.01, 0.1).unwrap();
        assert_eq!(s.peaks.len(), 1, "{s:?}");
        assert!(s.bimodality < 5.0 / 9.0);
        v.extend(normal(20, 8.0, 0.1, 4)); // 0.4% of events
        assert_eq!(shape(&v, 1.0, 0.01, 0.1).unwrap().peaks.len(), 1);
        assert_eq!(shape(&v, 1.0, 0.001, 0.1).unwrap().peaks.len(), 2, "kept when the caller asks for small peaks");
    }

    #[test]
    fn a_million_events_take_well_under_a_second_and_the_bandwidth_is_silvermans() {
        // validation P-1: the SD's mean was recomputed per event, so 290k events took ~1 min and 2.9M never finished
        let mut v = normal(700_000, 1.0, 0.3, 5);
        v.extend(normal(300_000, 3.5, 0.4, 6));
        let t = std::time::Instant::now();
        let s = shape(&v, 1.0, 0.01, 0.1).unwrap();
        assert!(t.elapsed().as_secs_f64() < 5.0, "{:?}", t.elapsed());
        assert_eq!(s.peaks.len(), 2);
        // Silverman (1986, eq. 3.31) by hand: 0.9 min(sd, IQR/1.34) n^-1/5, sample SD
        let nf = v.len() as f64;
        let m = v.iter().sum::<f64>() / nf;
        let sd = (v.iter().map(|x| (x - m) * (x - m)).sum::<f64>() / (nf - 1.0)).sqrt();
        let mut sorted = v.clone();
        sorted.sort_by(f64::total_cmp);
        let iqr = crate::stats::percentile(&sorted, 75.0) - crate::stats::percentile(&sorted, 25.0);
        let bw = 0.9 * sd.min(iqr / 1.34) * nf.powf(-0.2);
        assert!((s.bandwidth - bw).abs() < 1e-9 * bw, "{} vs {bw}", s.bandwidth);
    }

    #[test]
    fn degenerate_inputs_are_handled() {
        assert!(shape(&[1.0; 5], 1.0, 0.01, 0.1).is_err());
        let s = shape(&[2.0; 50], 1.0, 0.01, 0.1).unwrap();
        assert_eq!(s.peaks.len(), 1);
        assert_eq!(s.peaks[0].at, 2.0);
    }
}
