//! Parity with flowutils 1.2's Gating-ML 2.0 hyperlog (the implementation FlowKit uses), forward and inverse, over
//! five parameter sets including a negative and a positive A. `reference_hyperlog.txt` is written by
//! `rust/tools/gen_hyperlog_reference.py`.

use sf_core::hyperlog::Hyperlog;

fn nums(s: &str) -> Vec<f64> {
    s.split_whitespace().map(|t| t.parse().unwrap_or_else(|_| panic!("bad number {t:?}"))).collect()
}

#[test]
fn hyperlog_matches_flowutils_both_ways() {
    let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/reference_hyperlog.txt")).expect("reference_hyperlog.txt (run rust/tools/gen_hyperlog_reference.py)");
    let (mut lines, mut values, mut worst) = (0, 0, 0.0f64);
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let parts: Vec<&str> = line.split(';').collect();
        let head: Vec<&str> = parts[0].split_whitespace().collect();
        let p: Vec<f64> = head[1..].iter().map(|v| v.parse().unwrap()).collect();
        let h = Hyperlog::new(p[0], p[1], p[2], p[3]).unwrap();
        let (input, want) = (nums(parts[1]), nums(parts[2]));
        assert_eq!(input.len(), want.len());
        for (x, w) in input.iter().zip(&want) {
            let got = if head[0] == "fwd" { h.scale(*x) } else { h.inverse(*x) };
            // forward: scale units (0..1 over the axis); inverse: relative to the data value
            let err = if head[0] == "fwd" { (got - w).abs() } else { (got - w).abs() / w.abs().max(1.0) };
            assert!(err < 1e-9, "{} {:?} at {x}: {got} vs flowutils {w}", head[0], p);
            worst = worst.max(err);
            values += 1;
        }
        lines += 1;
    }
    assert_eq!(lines, 10, "every reference line was read");
    assert_eq!(values, 5 * (14 + 12));
    assert!(worst < 1e-9, "worst difference {worst}");
}
