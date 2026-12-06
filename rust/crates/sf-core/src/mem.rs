//! Marker Enrichment Modeling (MEM): a population's label of enriched and depleted markers.
//!
//! Diggins, Greenplate, Leelatian, Wogsland & Irish, "Characterizing cell subsets using marker enrichment
//! modeling", Nature Methods 14:275-278 (2017). For each population and marker, against the reference made of
//! every other cell:
//!
//! `MEM = |MAG_pop - MAG_ref| + IQR_ref / IQR_pop - 1`, negated when `MAG_pop < MAG_ref`,
//!
//! where MAG is the median and IQR the interquartile range (type-7 percentiles), both on the transformed scale
//! the populations were found on. IQRs below a floor are raised to it so a near-constant marker cannot dominate;
//! the floor here is 1/16 of the median (over markers) of the 1st-99th percentile range of all events. Finally all
//! scores are scaled together so the largest magnitude is 10.
//!
//! Written from the paper; no code of the published package was used.

use crate::stats::percentile;

#[derive(Debug, Clone, PartialEq)]
pub struct Mem {
    /// `k x d`, row-major: population `p`, marker `j` at `p * d + j`, on the -10..10 scale.
    pub scores: Vec<f64>,
    /// The IQR floor used.
    pub iqr_floor: f64,
    /// The factor raw scores were multiplied by to reach the -10..10 scale.
    pub scale: f64,
}

/// MEM scores for `k` populations. `data` is `n x d` row-major; `labels[i]` is the population of event `i`
/// (`None` = in no population: such events still belong to every population's reference).
pub fn mem_scores(data: &[f64], n: usize, d: usize, labels: &[Option<usize>], k: usize) -> Result<Mem, String> {
    if data.len() != n * d || labels.len() != n {
        return Err("MEM: data and labels do not match".into());
    }
    if k == 0 || d == 0 {
        return Err("MEM: no populations or no markers".into());
    }
    let col = |j: usize, keep: &dyn Fn(usize) -> bool| -> Vec<f64> { (0..n).filter(|&i| keep(i)).map(|i| data[i * d + j]).filter(|x| x.is_finite()).collect() };
    let ranges: Vec<f64> = (0..d)
        .map(|j| {
            let v = col(j, &|_| true);
            if v.is_empty() { 0.0 } else { percentile(&v, 99.0) - percentile(&v, 1.0) }
        })
        .collect();
    let mut r = ranges.clone();
    r.sort_by(f64::total_cmp);
    let mid = if d % 2 == 1 { r[d / 2] } else { 0.5 * (r[d / 2 - 1] + r[d / 2]) };
    let floor = (mid / 16.0).max(1e-12);
    let mut raw = vec![f64::NAN; k * d];
    for p in 0..k {
        let in_pop = |i: usize| labels[i] == Some(p);
        if !(0..n).any(in_pop) {
            continue;
        }
        for j in 0..d {
            let (a, b) = (col(j, &in_pop), col(j, &|i| labels[i] != Some(p)));
            if a.is_empty() || b.is_empty() {
                continue;
            }
            let iqr = |v: &[f64]| (percentile(v, 75.0) - percentile(v, 25.0)).max(floor);
            let diff = percentile(&a, 50.0) - percentile(&b, 50.0);
            let m = diff.abs() + iqr(&b) / iqr(&a) - 1.0;
            raw[p * d + j] = if diff < 0.0 { -m } else { m };
        }
    }
    let top = raw.iter().filter(|x| x.is_finite()).fold(0.0f64, |m, x| m.max(x.abs()));
    let scale = if top > 0.0 { 10.0 / top } else { 1.0 };
    Ok(Mem { scores: raw.iter().map(|x| x * scale).collect(), iqr_floor: floor, scale })
}

/// The MEM label of one population: markers with |score| at least `min`, strongest first, e.g. `CD4+9 CD8-6`.
pub fn mem_label(scores: &[f64], names: &[String], min: f64) -> String {
    let mut v: Vec<(f64, &String)> = scores.iter().copied().zip(names).filter(|(s, _)| s.is_finite() && s.abs() >= min).collect();
    v.sort_by(|a, b| b.0.abs().total_cmp(&a.0.abs()).then(b.0.total_cmp(&a.0)));
    v.iter().map(|(s, n)| format!("{n}{}{}", if *s >= 0.0 { "+" } else { "-" }, s.abs().round() as i64)).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mem_by_hand() {
        // two populations, one marker: pop 0 at 1,2,3,4 ; pop 1 at 5,6,7,8 ; one unlabelled event at 9
        let data = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0];
        let labels = [Some(0), Some(0), Some(0), Some(0), Some(1), Some(1), Some(1), Some(1), None];
        let m = mem_scores(&data, 9, 1, &labels, 2).unwrap();
        // ranges: p99-p1 of all; floor = range/16 (one marker)
        // pop 0: median 2.5 vs ref {5..9} median 7 -> diff -4.5; IQR pop 1.5, ref (8-6)=2 -> 4.5 + 2/1.5 - 1
        let raw0: f64 = -(4.5 + 2.0 / 1.5 - 1.0);
        // pop 1: median 6.5 vs ref {1..4,9} median 3 -> 3.5; IQR pop 1.5, ref 2 -> 3.5 + 2/1.5 - 1
        let raw1: f64 = 3.5 + 2.0 / 1.5 - 1.0;
        let s = 10.0 / raw0.abs().max(raw1.abs());
        assert!(m.iqr_floor < 1.5, "floor not active here: {}", m.iqr_floor);
        assert!((m.scores[0] - raw0 * s).abs() < 1e-12 && (m.scores[1] - raw1 * s).abs() < 1e-12, "{:?}", m.scores);
        assert!((m.scores[0] + 10.0).abs() < 1e-12);
        assert_eq!(mem_label(&m.scores, &["CD4".to_string()], 2.0), "CD4-10");
    }
}
