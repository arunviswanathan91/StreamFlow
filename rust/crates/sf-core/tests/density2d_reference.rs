//! The densest-share gate against FlowCal 1.3.1's `density2d` on 3,000 events of its own example file (E. coli, FSC and
//! SSC), event by event (`test-scores-2026-12-29/flowcal/dens.py`).
use sf_core::wand::densest;

#[test]
fn the_same_events_are_kept() {
    let t: Vec<&str> = include_str!("reference_density2d.txt").lines().collect();
    let (x, y): (Vec<f64>, Vec<f64>) = t[0].split(' ').map(|p| p.split_once(',').unwrap()).map(|(a, b)| (a.parse::<f64>().unwrap(), b.parse::<f64>().unwrap())).unzip();
    for (line, bins, sigma, keep) in [(1, 1024, 10.0, 0.65), (2, 256, 5.0, 0.85)] {
        let d = densest(&x, &y, [0.0, 1024.0, 0.0, 1024.0], keep, bins, sigma).unwrap();
        let theirs: Vec<bool> = t[line].bytes().map(|b| b == b'1').collect();
        let differ = d.inside.iter().zip(&theirs).filter(|(a, b)| a != b).count();
        assert_eq!(differ, 0, "{bins} bins: {} kept, FlowCal {}", d.inside.iter().filter(|b| **b).count(), theirs.iter().filter(|b| **b).count());
        assert_eq!(d.pieces.iter().sum::<usize>(), theirs.iter().filter(|b| **b).count());
    }
}
