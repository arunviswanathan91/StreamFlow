//! T-REX (Tracking Responders EXpanding): Barone SM, Paul AG, Muehling LM, et al. Unsupervised machine learning
//! reveals key immune cell subsets in COVID-19, rhinovirus infection, and cancer therapy. eLife 10:e64653 (2021),
//! doi:10.7554/eLife.64653. The authors' R code (github.com/cytolab/T-REX) is MIT-licensed; it was read for its
//! defaults, and this is our own code.
//!
//! Two samples (or two groups) are subsampled to the same number of events and mapped together. On the map, every
//! event's `k` nearest events (k = 60, the event itself included, as in the reference) are looked up and the share of
//! them that come from the second sample is its **percent change** (0 = all from the first, 50 = even, 100 = all
//! from the second). Events are binned `[0,5]`, `(5,15]`, `(15,85)`, `[85,95)`, `[95,100]` on the rounded value;
//! the outer bins are regions of great change. Reported for the pair:
//!
//! * **degree of change**: the % of events in the two outer bins;
//! * **direction of change**: (events in `[95,100]` - events in `[0,5]`) / (their sum), -1 to 1 (1 = all change is
//!   expansion in the second sample);
//! * **regions** (hotspots): the outer-bin events joined into groups by single linkage at distance `eps` on the map
//!   (the reference's DBSCAN with minPts = 1), each with its size and mean percent change.

#[derive(Debug, Clone)]
pub struct Region {
    /// Indices of its events.
    pub events: Vec<usize>,
    pub mean_change: f64,
    /// True when it lies in the `[95,100]` bin (expanded in the second sample).
    pub expanded: bool,
}

#[derive(Debug, Clone)]
pub struct Trex {
    pub percent: Vec<f64>,
    /// Bin of each event: 0 `[0,5]`, 1 `(5,15]`, 2 `(15,85)`, 3 `[85,95)`, 4 `[95,100]`.
    pub bin: Vec<u8>,
    pub degree: f64,
    pub direction: f64,
    /// Regions of at least `min_region` events, largest first.
    pub regions: Vec<Region>,
    /// Outer-bin events in smaller groups.
    pub scattered: usize,
}

pub const BIN_LABELS: [&str; 5] = ["[0,5]", "(5,15]", "(15,85)", "[85,95)", "[95,100]"];

fn bin_of(p: f64) -> u8 {
    // halves to the even number, as R rounds: 5.5 and 94.5 then fall in mirrored bins when the samples are swapped
    let r = p.round_ties_even();
    if r <= 5.0 {
        0
    } else if r <= 15.0 {
        1
    } else if r < 85.0 {
        2
    } else if r < 95.0 {
        3
    } else {
        4
    }
}

/// `xy` is the map (`n x 2`), `second[i]` whether event `i` comes from the second sample. The two must be equally
/// many (subsample first).
pub fn trex(xy: &[f64], second: &[bool], k: usize, eps: f64, min_region: usize) -> Result<Trex, String> {
    let n = second.len();
    if xy.len() != n * 2 || n == 0 {
        return Err("T-REX needs a map position for every event".into());
    }
    let nb = second.iter().filter(|&&b| b).count();
    if nb * 2 != n {
        return Err(format!("T-REX compares equally many events from each side ({} and {})", n - nb, nb));
    }
    if k < 2 || k > n {
        return Err(format!("k = {k} must be between 2 and the {n} events"));
    }
    if xy.iter().any(|v| !v.is_finite()) || !(eps > 0.0) {
        return Err("T-REX needs finite map positions and eps above 0".into());
    }
    // the k nearest on the map, the event itself included (k - 1 others)
    let others = crate::graphcluster::knn(xy, n, 2, k - 1)?;
    let percent: Vec<f64> = (0..n).map(|i| 100.0 * (second[i] as usize + others[i * (k - 1)..(i + 1) * (k - 1)].iter().filter(|&&j| second[j as usize]).count()) as f64 / k as f64).collect();
    let bin: Vec<u8> = percent.iter().map(|&p| bin_of(p)).collect();
    let (low, high) = (bin.iter().filter(|&&b| b == 0).count(), bin.iter().filter(|&&b| b == 4).count());
    let degree = 100.0 * (low + high) as f64 / n as f64;
    let direction = if low + high > 0 { (high as f64 - low as f64) / (high + low) as f64 } else { 0.0 };
    // single linkage at eps among the outer-bin events, the shrinking (bin 0) and the growing (bin 4) apart, so two
    // opposite changes that touch stay two regions: a grid of eps cells finds the neighbours
    let pts: Vec<usize> = (0..n).filter(|&i| bin[i] == 0 || bin[i] == 4).collect();
    let mut parent: Vec<usize> = (0..pts.len()).collect();
    fn root(p: &mut [usize], mut i: usize) -> usize {
        while p[i] != i {
            p[i] = p[p[i]];
            i = p[i];
        }
        i
    }
    let cell = |i: usize| ((xy[i * 2] / eps).floor() as i64, (xy[i * 2 + 1] / eps).floor() as i64);
    let mut grid: std::collections::HashMap<(i64, i64), Vec<usize>> = std::collections::HashMap::new();
    for (q, &i) in pts.iter().enumerate() {
        grid.entry(cell(i)).or_default().push(q);
    }
    for (q, &i) in pts.iter().enumerate() {
        let (cx, cy) = cell(i);
        for dx in -1..=1 {
            for dy in -1..=1 {
                if let Some(list) = grid.get(&(cx + dx, cy + dy)) {
                    for &r in list {
                        let j = pts[r];
                        if r > q && bin[i] == bin[j] && (xy[i * 2] - xy[j * 2]).powi(2) + (xy[i * 2 + 1] - xy[j * 2 + 1]).powi(2) <= eps * eps {
                            let (a, b) = (root(&mut parent, q), root(&mut parent, r));
                            if a != b {
                                parent[a.max(b)] = a.min(b);
                            }
                        }
                    }
                }
            }
        }
    }
    let mut groups: std::collections::BTreeMap<usize, Vec<usize>> = std::collections::BTreeMap::new();
    for q in 0..pts.len() {
        let r = root(&mut parent, q);
        groups.entry(r).or_default().push(pts[q]);
    }
    let mut regions = Vec::new();
    let mut scattered = 0;
    for (_, events) in groups {
        if events.len() < min_region {
            scattered += events.len();
            continue;
        }
        let mean_change = events.iter().map(|&i| percent[i]).sum::<f64>() / events.len() as f64;
        regions.push(Region { expanded: mean_change >= 50.0, mean_change, events });
    }
    regions.sort_by(|a, b| b.events.len().cmp(&a.events.len()).then(a.events[0].cmp(&b.events[0])));
    Ok(Trex { percent, bin, degree, direction, regions, scattered })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    #[test]
    fn an_island_only_the_second_sample_has_is_a_region_of_expansion() {
        // both samples: 900 events on a shared disc; the second also has 100 on an island the first lacks, the first
        // 100 more on the disc instead
        let mut r = Rng::new(3);
        let (mut xy, mut second) = (Vec::new(), Vec::new());
        for s in [false, true] {
            for e in 0..1000 {
                let island = s && e >= 900;
                let (cx, cy, rad) = if island { (20.0, 0.0, 1.0) } else { (0.0, 0.0, 5.0) };
                let (a, d) = (r.next_f64() * std::f64::consts::TAU, rad * r.next_f64().sqrt());
                xy.extend([cx + d * a.cos(), cy + d * a.sin()]);
                second.push(s);
            }
        }
        let t = trex(&xy, &second, 60, 0.5, 10).unwrap();
        // every island event is surrounded by its own kind
        assert!((1900..2000).all(|i| t.percent[i] == 100.0 && t.bin[i] == 4));
        assert_eq!(t.regions.len(), 1, "{:?}", t.regions.iter().map(|r| r.events.len()).collect::<Vec<_>>());
        assert!(t.regions[0].expanded && t.regions[0].events.len() >= 100 && t.regions[0].events.len() < 130);
        // the shared disc is mixed: few events there reach the outer bins
        let disc_outer = (0..1900).filter(|&i| t.bin[i] != 2).count();
        assert!(disc_outer < 400, "{disc_outer}");
        assert!(t.direction > 0.5 && t.degree >= 5.0 && t.degree < 15.0, "degree {} direction {}", t.degree, t.direction);
        assert_eq!(bin_of(5.4), 0);
        assert_eq!(bin_of(94.6), 4);
        assert_eq!(bin_of(85.0), 3);
        assert!(trex(&xy[..10], &second[..5], 2, 0.5, 1).is_err(), "unequal sides");
    }

    #[test]
    fn swapping_the_samples_mirrors_the_bins() {
        for k in 1..=1000 {
            for c in 0..=k {
                let of = |c: usize| bin_of(100.0 * c as f64 / k as f64);
                assert_eq!(of(c), 4 - of(k - c), "{c} of {k}");
            }
        }
    }
}
