//! `beadqc::bead_groups` beside FlowCal 1.3.1 on the FL1 channel of its own two example bead files (MIT licence;
//! `reference_beads.txt` holds the gated beads as value:count, one file a line). FlowCal draws each event into a group
//! at random, so its medians are given as the lowest and highest over 20 of its seeds.

use sf_core::beadqc::{bead_groups, mef_fit};

const LO: [[f64; 8]; 2] = [
    [135.7727142105184, 191.09529749704404, 266.5515731416115, 495.8068241684656, 1064.985635350429, 2617.9946215854, 6915.821094890896, 9057.977759425661],
    [58.29415347136074, 68.53895838650082, 101.81517217181819, 199.88548118735105, 414.17845143644047, 1084.316958237171, 2738.4196342643613, 5523.158417307099],
];
const HI: [[f64; 8]; 2] = [
    [136.99942677165546, 192.8218520789196, 268.95987855750434, 495.8068241684656, 1064.985635350429, 2617.9946215854, 6915.821094890896, 9057.977759425661],
    [59.888543349164614, 69.78305848598663, 102.73507681793025, 199.88548118735105, 414.17845143644047, 1084.316958237171, 2738.4196342643613, 5523.158417307099],
];

#[test]
fn the_bead_groups_are_flowcals() {
    let text = include_str!("reference_beads.txt");
    for (f, line) in text.lines().enumerate() {
        let v: Vec<f64> = line.split(' ').flat_map(|p| { let (v, c) = p.split_once(':').unwrap(); std::iter::repeat_n(v.parse::<f64>().unwrap(), c.parse().unwrap()) }).collect();
        for seed in 0..5 {
            let g = bead_groups(&v, 8, (1.0, 9910.45856248861), seed).unwrap();
            let m: Vec<f64> = g.peaks.iter().map(|p| p.median).collect();
            for i in 0..8 {
                // one channel step of the file (0.9 %) of room
                assert!(m[i] >= LO[f][i] * 0.991 && m[i] <= HI[f][i] * 1.0091, "file {f}, group {i}: {} for {} to {}", m[i], LO[f][i], HI[f][i]);
            }
            assert_eq!(g.used, [true, true, true, true, true, true, true, f == 1], "file {f}");
            if f == 0 {
                let mef: Vec<f64> = [0.0, 771.0, 2106.0, 6262.0, 15183.0, 45292.0, 136258.0, 291042.0].iter().zip(&g.used).map(|(v, u)| if *u { *v } else { f64::NAN }).collect();
                assert!((mef_fit(&m, &mef).unwrap().slope - 1.0836).abs() < 0.01);
            }
        }
    }
    assert!(bead_groups(&[1.0; 50], 8, (1.0, 9910.0), 1).is_err());
}
