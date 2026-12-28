//! Which sample each cell of a barcoded, pooled tube came from (Zunder et al., Nat Protoc 2015): every sample was
//! stained with its own combination of the barcode channels before pooling.
//!
//! 1. each barcode channel is put on 0-1 by its own background and stained level;
//! 2. a cell's channels are ranked; the gap between the lowest stained and the highest unstained one is its
//!    separation. When every sample carries the same number of stains (a doublet-filtering scheme) the gap is taken
//!    after that many channels, else at the largest gap;
//! 3. the stained set is looked up in the key: a set that is no sample's is not assigned, which removes most doublets
//!    of a doublet-filtering scheme;
//! 4. each channel's levels are measured again on the cells assigned, and 2-3 repeated;
//! 5. a cell is kept when its separation reaches the cut and it lies near its sample's centre (Mahalanobis).
//!
//! Written from the paper.

use crate::{linalg, stats};

#[derive(Debug, Clone, PartialEq)]
pub struct Debarcoded {
    /// Sample per event; `None` when no sample could be given.
    pub sample: Vec<Option<usize>>,
    /// The sample the stains point to before the cuts of step 5.
    pub meant: Vec<Option<usize>>,
    /// Gap between stained and unstained channels, 0-1.
    pub separation: Vec<f64>,
    /// Squared Mahalanobis distance to the centre of the sample meant (NaN without one).
    pub distance: Vec<f64>,
}

impl Debarcoded {
    /// Share of the events meant for `sample` that reach a separation of `cut`.
    pub fn reached(&self, sample: usize, cut: f64) -> f64 {
        let of: Vec<f64> = self.meant.iter().zip(&self.separation).filter(|(m, _)| **m == Some(sample)).map(|(_, s)| *s).collect();
        if of.is_empty() { 0.0 } else { of.iter().filter(|s| **s >= cut).count() as f64 / of.len() as f64 }
    }
}

/// `x`: events x `d` barcode channels on a variance-stabilised (arcsinh or logicle) axis. `key[s][c]`: sample `s`
/// carries channel `c`. `cut`: smallest separation kept (the paper reads it from the yield curve; about 0.3).
/// `far`: largest squared Mahalanobis distance kept (30 in the paper's software).
pub fn debarcode(x: &[f64], d: usize, key: &[Vec<bool>], cut: f64, far: f64) -> Result<Debarcoded, String> {
    if d < 2 || x.is_empty() || x.len() % d != 0 || x.iter().any(|v| !v.is_finite()) {
        return Err("two or more barcode channels with finite values are needed".into());
    }
    if key.len() < 2 || key.iter().any(|k| k.len() != d) {
        return Err("the key needs two or more samples, each saying which channels it carries".into());
    }
    for (i, k) in key.iter().enumerate() {
        if let Some(j) = key[..i].iter().position(|o| o == k) {
            return Err(format!("samples {} and {} have the same barcode", j + 1, i + 1));
        }
    }
    if let Some(c) = (0..d).find(|&c| key.iter().all(|k| k[c]) || key.iter().all(|k| !k[c])) {
        return Err(format!("barcode channel {} is the same in every sample, so it tells nothing", c + 1));
    }
    let n = x.len() / d;
    let stains: Vec<usize> = key.iter().map(|k| k.iter().filter(|v| **v).count()).collect();
    let same = stains.iter().all(|s| *s == stains[0]).then_some(stains[0]);
    // start: background and stained level from the ends of each channel
    let mut level: Vec<(f64, f64)> = (0..d).map(|c| {
        let v: Vec<f64> = (0..n).map(|i| x[i * d + c]).collect();
        (stats::percentile(&v, 5.0), stats::percentile(&v, 95.0))
    }).collect();
    let (mut meant, mut separation) = (vec![None; n], vec![0.0; n]);
    for round in 0..3 {
        if let Some(c) = level.iter().position(|l| !(l.1 > l.0)) {
            return Err(format!("barcode channel {} shows no stained cells", c + 1));
        }
        for i in 0..n {
            let mut v: Vec<(f64, usize)> = (0..d).map(|c| ((x[i * d + c] - level[c].0) / (level[c].1 - level[c].0), c)).collect();
            v.sort_by(|a, b| b.0.total_cmp(&a.0));
            let after = match same {
                Some(s) => s,
                None => (1..d).max_by(|&a, &b| (v[a - 1].0 - v[a].0).total_cmp(&(v[b - 1].0 - v[b].0))).unwrap_or(1),
            };
            separation[i] = (v[after - 1].0 - v[after].0).clamp(0.0, 1.0);
            let mut on = vec![false; d];
            v[..after].iter().for_each(|e| on[e.1] = true);
            meant[i] = key.iter().position(|k| *k == on);
        }
        if round == 2 {
            break;
        }
        for c in 0..d {
            // from cells whose sample is clear
            let of = |stained: bool| -> Vec<f64> { (0..n).filter(|&i| separation[i] >= 0.2 && meant[i].is_some_and(|s: usize| key[s][c] == stained)).map(|i| x[i * d + c]).collect() };
            let (lo, hi) = (of(false), of(true));
            if lo.len() >= 20 && hi.len() >= 20 {
                level[c] = (stats::median(&lo), stats::median(&hi));
            }
        }
    }
    let mut distance = vec![f64::NAN; n];
    for s in 0..key.len() {
        let rows: Vec<usize> = (0..n).filter(|&i| meant[i] == Some(s)).collect();
        let clear: Vec<usize> = rows.iter().copied().filter(|&i| separation[i] >= cut).collect();
        // too few to know their spread: judged by the separation alone
        if clear.len() < 5 * d {
            continue;
        }
        let mid: Vec<f64> = (0..d).map(|c| clear.iter().map(|&i| x[i * d + c]).sum::<f64>() / clear.len() as f64).collect();
        let mut cov = vec![0.0; d * d];
        for &i in &clear {
            for a in 0..d {
                for b in 0..d {
                    cov[a * d + b] += (x[i * d + a] - mid[a]) * (x[i * d + b] - mid[b]) / (clear.len() - 1) as f64;
                }
            }
        }
        let Ok(inv) = linalg::invert(&cov, d) else { continue };
        for &i in &rows {
            let z: Vec<f64> = (0..d).map(|c| x[i * d + c] - mid[c]).collect();
            distance[i] = (0..d).map(|a| z[a] * (0..d).map(|b| inv[a * d + b] * z[b]).sum::<f64>()).sum();
        }
    }
    let sample = (0..n).map(|i| meant[i].filter(|_| separation[i] >= cut && !(distance[i] > far))).collect();
    Ok(Debarcoded { sample, meant, separation, distance })
}

/// Every way to stain `take` of `of` channels: the doublet-filtering key (20 samples for 3 of 6).
pub fn choose(of: usize, take: usize) -> Vec<Vec<bool>> {
    (0u64..1 << of.min(20)).rev().map(|m| (0..of).map(|c| m >> (of - 1 - c) & 1 == 1).collect::<Vec<bool>>()).filter(|k| k.iter().filter(|v| **v).count() == take).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    /// `each` cells per sample and one doublet per ten cells; returns values and the true sample (None = doublet of two).
    fn pool(key: &[Vec<bool>], each: usize) -> (Vec<f64>, Vec<Option<usize>>) {
        let d = key[0].len();
        let mut r = Rng::new(5);
        let mut z = move || (-2.0 * (1.0 - r.next_f64()).ln()).sqrt() * (std::f64::consts::TAU * r.next_f64()).cos();
        let (mut x, mut t) = (vec![], vec![]);
        for i in 0..key.len() * each {
            let (s, two) = (i % key.len(), i % 11 == 0);
            let o = (s + 1 + i / key.len() % (key.len() - 1)) % key.len();
            for c in 0..d {
                let on = key[s][c] || (two && key[o][c]);
                // channels of different brightness
                x.push(if on { 4.0 + 0.4 * c as f64 + 0.35 * z() } else { 0.6 + 0.3 * z() });
            }
            t.push(if two { None } else { Some(s) });
        }
        (x, t)
    }

    #[test]
    fn twenty_samples_on_six_channels_come_apart_and_doublets_are_left_out() {
        let key = choose(6, 3);
        assert_eq!(key.len(), 20);
        assert_eq!(key[0], vec![true, true, true, false, false, false]);
        let (x, t) = pool(&key, 500);
        let r = debarcode(&x, 6, &key, 0.3, 30.0).unwrap();
        let single: Vec<usize> = (0..t.len()).filter(|&i| t[i].is_some()).collect();
        let right = single.iter().filter(|&&i| r.sample[i] == t[i]).count() as f64 / single.len() as f64;
        let wrong = single.iter().filter(|&&i| r.sample[i].is_some() && r.sample[i] != t[i]).count();
        assert!(right > 0.97 && wrong == 0, "{right} right, {wrong} wrong");
        let doublets = t.len() - single.len();
        let slipped = (0..t.len()).filter(|&i| t[i].is_none() && r.sample[i].is_some()).count();
        assert!((slipped as f64) < 0.1 * doublets as f64, "{slipped} of {doublets} doublets");
        assert!(r.reached(0, 0.1) >= r.reached(0, 0.5) && r.reached(0, 1.1) == 0.0);
    }

    #[test]
    fn a_key_of_unequal_barcodes_uses_the_largest_gap() {
        let key = vec![vec![true, false, false], vec![true, true, false], vec![false, true, true]];
        let (x, t) = pool(&key, 2000);
        let r = debarcode(&x, 3, &key, 0.3, 30.0).unwrap();
        let ok = (0..t.len()).filter(|&i| t[i].is_some()).filter(|&i| r.sample[i] == t[i]).count() as f64 / t.iter().flatten().count() as f64;
        assert!(ok > 0.95, "{ok}");
    }

    #[test]
    fn a_key_that_cannot_work_is_refused() {
        let x = vec![0.0; 40];
        assert!(debarcode(&x, 2, &[vec![true, false], vec![true, false]], 0.3, 30.0).unwrap_err().contains("same barcode"));
        assert!(debarcode(&x, 2, &[vec![true, false], vec![true, true]], 0.3, 30.0).unwrap_err().contains("tells nothing"));
        assert!(debarcode(&x, 2, &[vec![true, false], vec![false, true]], 0.3, 30.0).unwrap_err().contains("no stained"));
    }
}
