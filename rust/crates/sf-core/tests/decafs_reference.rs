//! DeCAFS against the authors' R package, version 3.3.5: the settings found by its `bestParameters` with 15 lags, and the
//! changes with the penalty 2 ln n (test-scores-2026-12-29/decafs/dc_ref.R).
use sf_core::decafs::{Params, changes, estimate};

fn compare(text: &str) -> (usize, usize) {
    let lines: Vec<&str> = text.lines().collect();
    let numbers = |l: &str| l.split_whitespace().skip(1).map(|v| v.parse::<f64>().unwrap()).collect::<Vec<_>>();
    let mut differ = 0;
    for (case, l) in lines.chunks(3).enumerate() {
        let (y, set) = (numbers(l[0]), numbers(l[1]));
        let theirs: Vec<usize> = numbers(l[2]).iter().map(|&v| v as usize).collect();
        let ours = estimate(&y, 15).unwrap();
        for (a, b) in [(ours.sd_eta, set[0]), (ours.sd_nu, set[1]), (ours.phi, set[2])] {
            assert!((a - b).abs() < 1e-7, "case {case}: {ours:?} {set:?}");
        }
        let found = changes(&y, &Params { sd_eta: set[0], sd_nu: set[1], phi: set[2] }, set[3]);
        if found != theirs {
            println!("case {case}, {set:?}: ours {found:?}, theirs {theirs:?}");
            differ += 1;
        }
    }
    (lines.len() / 3, differ)
}

#[test]
fn settings_and_changes_are_the_packages() {
    assert_eq!(compare(include_str!("reference_decafs.txt")), (16, 0));
}

#[test]
fn a_longer_list_when_given() {
    if let Ok(p) = std::env::var("DECAFS_LONG") {
        let (n, differ) = compare(&std::fs::read_to_string(p).unwrap());
        println!("{differ} of {n} differ");
    }
}
