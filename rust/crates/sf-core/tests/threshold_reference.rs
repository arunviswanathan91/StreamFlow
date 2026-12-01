//! Parity with scikit-image 0.26's `threshold_{otsu,yen,triangle,li,isodata}`, which the old engine used for
//! positivity thresholds. `reference_threshold.txt` is written by `rust/tools/gen_threshold_reference.py`.
//!
//! Histogram methods may land one bin away on a near-tie (scikit-image keeps the counts in float32); Li works on
//! the values and must agree to rounding.

use sf_core::threshold::{threshold, ThresholdMethod};

fn nums(s: &str) -> Vec<f64> {
    s.split_whitespace().map(|t| t.parse().unwrap_or_else(|_| panic!("bad number {t:?}"))).collect()
}

#[test]
fn the_five_methods_reproduce_scikit_image() {
    let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/reference_threshold.txt")).expect("reference_threshold.txt (run rust/tools/gen_threshold_reference.py)");
    let (mut cases, mut exact, mut one_bin) = (0, 0, 0);
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let parts: Vec<&str> = line.split(';').collect();
        let name = parts[0].trim();
        let want = nums(parts[1]);
        let width: f64 = parts[2].trim().parse().unwrap();
        let values = nums(parts[3]);
        for (m, w) in ThresholdMethod::ALL.iter().zip(&want) {
            let got = threshold(&values, *m).unwrap();
            let diff = (got - w).abs();
            if *m == ThresholdMethod::Li {
                assert!(diff <= 1e-9 * w.abs().max(1.0), "{name} {m:?}: {got} vs scikit-image {w}");
            } else {
                assert!(diff <= width * 1.000001, "{name} {m:?}: {got} vs scikit-image {w} (bin width {width})");
            }
            if diff <= 1e-9 * w.abs().max(1.0) {
                exact += 1;
            } else {
                one_bin += 1;
            }
        }
        cases += 1;
    }
    assert_eq!(cases, 8, "every reference case was read");
    // a one-bin difference is a float32 near-tie in scikit-image, not a different method: it must be rare
    assert!(one_bin <= 2, "{one_bin} of {} results were a bin away (exact: {exact})", exact + one_bin);
}
