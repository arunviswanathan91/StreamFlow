//! Automatic positive/negative thresholds for one marker: the five methods the old engine offered through
//! scikit-image (`skimage.filters.threshold_{otsu,yen,triangle,li,isodata}`, version 0.26), written from that
//! source so the numbers agree. Histogram methods use 256 bins over the data's own range (numpy's edges, see
//! [`crate::signal::histogram`]) and return a bin CENTRE, as scikit-image does. Li works on the values.
//!
//! An event is positive when its value is ABOVE the threshold (scikit-image's `image > t`).
//!
//! scikit-image keeps the histogram counts in float32; this keeps them in f64. On a near-tie between two bins
//! the two may therefore pick neighbouring bins (one bin width apart); the reference test allows that and no
//! more.

use crate::signal::histogram;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ThresholdMethod {
    Otsu,
    Yen,
    Triangle,
    Li,
    Isodata,
}

impl ThresholdMethod {
    pub const ALL: [ThresholdMethod; 5] = [ThresholdMethod::Otsu, ThresholdMethod::Yen, ThresholdMethod::Triangle, ThresholdMethod::Li, ThresholdMethod::Isodata];

    pub fn label(self) -> &'static str {
        match self {
            ThresholdMethod::Otsu => "Otsu",
            ThresholdMethod::Yen => "Yen",
            ThresholdMethod::Triangle => "Triangle",
            ThresholdMethod::Li => "Li",
            ThresholdMethod::Isodata => "Isodata",
        }
    }

    /// When to choose it (the old engine's descriptions).
    pub fn hint(self) -> &'static str {
        match self {
            ThresholdMethod::Otsu => "two populations of similar spread (the usual default)",
            ThresholdMethod::Yen => "better when the positive population is small",
            ThresholdMethod::Triangle => "one dominant negative peak with a long positive tail",
            ThresholdMethod::Li => "minimum cross entropy; for heavily overlapping peaks",
            ThresholdMethod::Isodata => "iterative intermeans (Ridler-Calvard); close to Otsu, less sensitive to peak shape",
        }
    }
}

const BINS: usize = 256;

/// Threshold the finite values by `method`. Errors when there is no finite value; a constant marker returns that
/// constant (as scikit-image does).
pub fn threshold(values: &[f64], method: ThresholdMethod) -> Result<f64, String> {
    let v: Vec<f64> = values.iter().copied().filter(|x| x.is_finite()).collect();
    if v.is_empty() {
        return Err("there are no events with a value on this marker".into());
    }
    if v.iter().all(|&x| x == v[0]) {
        return Ok(v[0]);
    }
    Ok(match method {
        ThresholdMethod::Li => li(&v),
        ThresholdMethod::Triangle => {
            let (counts, centres) = hist(&v);
            triangle(&counts, &centres, v[0])
        }
        m => {
            // scikit-image trims empty end bins only for a histogram passed in; computed from the data the first
            // and last bins hold the minimum and maximum, so there is nothing to trim
            let (counts, centres) = hist(&v);
            if centres.len() == 1 {
                return Ok(centres[0]);
            }
            match m {
                ThresholdMethod::Otsu => otsu(&counts, &centres),
                ThresholdMethod::Yen => yen(&counts, &centres),
                _ => isodata(&counts, &centres)?,
            }
        }
    })
}

/// 256-bin histogram over the values' range and the bin centres (`skimage.exposure.histogram` on floats).
fn hist(v: &[f64]) -> (Vec<f64>, Vec<f64>) {
    let (counts, edges) = histogram(v, BINS, None);
    let centres = edges.windows(2).map(|e| (e[0] + e[1]) / 2.0).collect();
    (counts, centres)
}

fn cumsum(x: impl Iterator<Item = f64>) -> Vec<f64> {
    let mut s = 0.0;
    x.map(|v| {
        s += v;
        s
    })
    .collect()
}

/// First index of the maximum, NaN never winning (numpy's argmax returns the first NaN; none arise here except
/// where scikit-image's own result would be undefined too).
fn argmax(x: &[f64]) -> usize {
    let mut best = 0;
    for (i, &v) in x.iter().enumerate() {
        if v > x[best] || (x[best].is_nan() && !v.is_nan()) {
            best = i;
        }
    }
    best
}

fn otsu(counts: &[f64], centres: &[f64]) -> f64 {
    let n = counts.len();
    let w1 = cumsum(counts.iter().copied());
    let w2: Vec<f64> = {
        let mut r = cumsum(counts.iter().rev().copied());
        r.reverse();
        r
    };
    let cm = cumsum(counts.iter().zip(centres).map(|(c, x)| c * x));
    let mean1: Vec<f64> = cm.iter().zip(&w1).map(|(s, w)| s / w).collect();
    let mean2: Vec<f64> = {
        let rs = cumsum(counts.iter().zip(centres).rev().map(|(c, x)| c * x));
        // (cumsum(reversed) / weight2[::-1])[::-1]
        let mut m: Vec<f64> = rs.iter().zip(w2.iter().rev()).map(|(s, w)| s / w).collect();
        m.reverse();
        m
    };
    let var: Vec<f64> = (0..n - 1).map(|i| w1[i] * w2[i + 1] * (mean1[i] - mean2[i + 1]).powi(2)).collect();
    centres[argmax(&var)]
}

fn yen(counts: &[f64], centres: &[f64]) -> f64 {
    let total: f64 = counts.iter().sum();
    let pmf: Vec<f64> = counts.iter().map(|c| c / total).collect();
    let p1 = cumsum(pmf.iter().copied());
    let p1_sq = cumsum(pmf.iter().map(|p| p * p));
    let p2_sq: Vec<f64> = {
        let mut r = cumsum(pmf.iter().rev().map(|p| p * p));
        r.reverse();
        r
    };
    let n = counts.len();
    let crit: Vec<f64> = (0..n - 1).map(|i| ((1.0 / (p1_sq[i] * p2_sq[i + 1])) * (p1[i] * (1.0 - p1[i])).powi(2)).ln()).collect();
    centres[argmax(&crit)]
}

fn isodata(counts: &[f64], centres: &[f64]) -> Result<f64, String> {
    let n = counts.len();
    let csuml = cumsum(counts.iter().copied());
    let total = csuml[n - 1];
    let csum_i = cumsum(counts.iter().zip(centres).map(|(c, x)| c * x));
    let width = centres[1] - centres[0];
    for i in 0..n - 1 {
        let lower = csum_i[i] / csuml[i];
        let higher = (csum_i[n - 1] - csum_i[i]) / (total - csuml[i]);
        let d = (lower + higher) / 2.0 - centres[i];
        if d >= 0.0 && d < width {
            return Ok(centres[i]);
        }
    }
    Err("Isodata found no stable threshold on this marker".into())
}

fn triangle(counts: &[f64], centres: &[f64], first_value: f64) -> f64 {
    let nbins = counts.len();
    let mut peak = argmax(counts);
    let peak_height = counts[peak];
    let nz: Vec<usize> = (0..nbins).filter(|&i| counts[i] != 0.0).collect();
    let (mut low, high) = (nz[0], nz[nz.len() - 1]);
    if low == high {
        return first_value;
    }
    let flip = (peak as i64 - low as i64) < (high as i64 - peak as i64);
    let h: Vec<f64> = if flip { counts.iter().rev().copied().collect() } else { counts.to_vec() };
    if flip {
        low = nbins - high - 1;
        peak = nbins - peak - 1;
    }
    let width = (peak - low) as f64;
    let norm = (peak_height * peak_height + width * width).sqrt();
    let (ph, w) = (peak_height / norm, width / norm);
    let len: Vec<f64> = (0..peak - low).map(|x| ph * x as f64 - w * h[x + low]).collect();
    // numpy argmax of an empty array raises; scikit-image cannot reach it (peak > low whenever low != high and
    // the flip puts the longer side first), but guard anyway
    let mut level = if len.is_empty() { low } else { argmax(&len) + low };
    if flip {
        level = nbins - level - 1;
    }
    centres[level]
}

fn li(v: &[f64]) -> f64 {
    let min = v.iter().copied().fold(f64::INFINITY, f64::min);
    let img: Vec<f64> = v.iter().map(|x| x - min).collect();
    // tolerance = half the smallest gap between distinct values
    let mut u = img.clone();
    u.sort_by(f64::total_cmp);
    u.dedup();
    let tol = u.windows(2).map(|w| w[1] - w[0]).fold(f64::INFINITY, f64::min) / 2.0;
    let mut t_next = img.iter().sum::<f64>() / img.len() as f64;
    // two values a rounding error apart would ask for a precision the mean cannot reach
    let tol = tol.max(u.last().copied().unwrap_or(0.0) * 1e-12);
    let mut t_curr = -2.0 * tol;
    let mut rounds = 0;
    while (t_next - t_curr).abs() > tol && rounds < 10_000 {
        rounds += 1;
        t_curr = t_next;
        let (mut sf, mut nf, mut sb, mut nb) = (0.0, 0usize, 0.0, 0usize);
        for &x in &img {
            if x > t_curr {
                sf += x;
                nf += 1;
            } else {
                sb += x;
                nb += 1;
            }
        }
        let mean_fore = sf / nf as f64;
        let mean_back = sb / nb as f64;
        if mean_back == 0.0 {
            break;
        }
        t_next = (mean_back - mean_fore) / (mean_back.ln() - mean_fore.ln());
    }
    t_next + min
}

/// Share (0..=1) of the finite values strictly above `t`.
pub fn fraction_above(values: &[f64], t: f64) -> f64 {
    let (mut n, mut above) = (0usize, 0usize);
    for &v in values {
        if v.is_finite() {
            n += 1;
            if v > t {
                above += 1;
            }
        }
    }
    if n == 0 {
        f64::NAN
    } else {
        above as f64 / n as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bimodal(n_neg: usize, n_pos: usize) -> Vec<f64> {
        // deterministic: evenly spaced quantiles of two triangular-ish bumps
        let mut v = Vec::new();
        for i in 0..n_neg {
            let u = (i as f64 + 0.5) / n_neg as f64;
            v.push(1.0 + 0.6 * (u - 0.5) + 0.3 * (6.0 * u).sin() * 0.1);
        }
        for i in 0..n_pos {
            let u = (i as f64 + 0.5) / n_pos as f64;
            v.push(5.0 + 0.8 * (u - 0.5));
        }
        v
    }

    #[test]
    fn the_between_class_methods_split_two_separated_populations_in_the_gap() {
        // Yen and Triangle are not between-class criteria: on these flat, box-shaped populations both put the cut
        // inside the negative one, exactly as scikit-image does (tests/threshold_reference.rs pins all five)
        let v = bimodal(3000, 700);
        for m in [ThresholdMethod::Otsu, ThresholdMethod::Li, ThresholdMethod::Isodata] {
            let t = threshold(&v, m).unwrap();
            // at or above every negative, below every positive (Otsu returns the centre of the last negative bin)
            assert!((fraction_above(&v, t) - 700.0 / 3700.0).abs() < 1e-9 && t < 4.6, "{m:?} at {t}");
        }
    }

    #[test]
    fn constant_and_empty_markers_are_handled_not_guessed() {
        for m in ThresholdMethod::ALL {
            assert_eq!(threshold(&[2.5, 2.5, f64::NAN, 2.5], m).unwrap(), 2.5);
            assert!(threshold(&[f64::NAN], m).is_err());
        }
    }

    #[test]
    fn positive_means_strictly_above() {
        assert_eq!(fraction_above(&[1.0, 2.0, 3.0, f64::NAN], 2.0), 1.0 / 3.0);
        assert!(fraction_above(&[], 1.0).is_nan());
    }
}
