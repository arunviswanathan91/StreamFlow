//! Values at the ends of what the numerics must take: huge and tiny samples, neighbouring numbers, damaged input.
//! Each test failed (a wrong number, a hang or a crash) before 2026-12-27.

use sf_core::rng::Rng;
use sf_core::*;

#[test]
fn weighted_joint_autofluorescence_leaves_a_pure_dye_alone() {
    let m = [1.0, 0.5, 0.1, 0.0, 0.0, 0.2, 0.8, 1.0];
    let y: Vec<f64> = m[..4].iter().map(|v| v * 1e4).collect();
    let af = [0.4, 0.9, 0.5, 0.1];
    let r = spectral_cell::unmix_af_joint(&y, 1, 4, &m, 2, &af, 1, Some(&[1.0, 100.0, 1.0, 100.0])).unwrap();
    for (got, want) in r.abundances.iter().zip([1e4, 0.0, 0.0]) {
        assert!((got - want).abs() < 1e-6, "{:?}", r.abundances);
    }
}

#[test]
fn a_noisy_detector_does_not_choose_the_autofluorescence_spectrum() {
    // the cell carries the first spectrum; the last detector is pure noise, and its weight says so
    let dye = [1.0, 0.5, 0.0, 0.0, 0.0];
    let af = [0.0, 0.2, 1.0, 0.3, 0.0, 0.0, 0.2, 0.3, 1.0, 0.8];
    let mut y: Vec<f64> = (0..5).map(|j| 1000.0 * dye[j] + 100.0 * af[j]).collect();
    y[4] += 500.0;
    let r = spectral_cell::unmix_af_joint(&y, 1, 5, &dye, 1, &af, 2, Some(&[1.0, 1.0, 1.0, 1.0, 1e6])).unwrap();
    assert_eq!(r.af_index, vec![0]);
    assert!((r.abundances[0] - 1000.0).abs() < 1.0 && (r.abundances[1] - 100.0).abs() < 1.0, "{:?}", r.abundances);
}

#[test]
fn nnls_is_the_same_fit_at_every_scale() {
    let mut rng = Rng::new(7);
    for case in 0..2000 {
        let n = 2 + case % 4;
        let m = n + case % 3;
        let a: Vec<f64> = (0..m * n).map(|_| (rng.next_f64() * 4.0).round() / 4.0).collect();
        let b: Vec<f64> = (0..m).map(|_| (rng.next_f64() * 8.0).round() - 3.0).collect();
        let Ok(x) = linalg::nnls(&a, m, n, &b) else { continue };
        assert!(x.iter().all(|v| v.is_finite() && *v >= 0.0));
        // no variable left out would improve the fit
        let g = |j: usize| -> f64 { (0..m).map(|i| a[i * n + j] * (b[i] - (0..n).map(|q| a[i * n + q] * x[q]).sum::<f64>())).sum() };
        assert!((0..n).all(|j| g(j) < 1e-9), "case {case}");
        for s in [1e-15, 1e9] {
            let z = linalg::nnls(&a, m, n, &b.iter().map(|v| v * s).collect::<Vec<_>>()).unwrap();
            assert!(x.iter().zip(&z).all(|(p, q)| (p * s - q).abs() <= 1e-9 * s * (1.0 + p.abs())), "case {case} at {s}: {x:?} {z:?}");
        }
    }
    assert!(linalg::nnls(&[1.0, 0.0, 0.0, 1.0], 2, 2, &[f64::NAN, 1.0]).unwrap()[0].is_nan());
    assert!(linalg::invert(&[1.0, f64::NAN, 0.0, 1.0], 2).is_err());
}

#[test]
fn mann_whitney_is_exact_for_very_unequal_samples() {
    for n in [20usize, 400, 1000, 2000, 5000] {
        let x: Vec<f64> = (0..8).map(|i| i as f64).collect();
        let y: Vec<f64> = (0..n).map(|i| 100.0 + i as f64).collect();
        let want = (1..=8).fold(2.0, |p, i| p * i as f64 / (n + i) as f64); // 2 / choose(n + 8, 8)
        let p = htest::mann_whitney_u(&x, &y).unwrap().p;
        assert!((p / want - 1.0).abs() < 1e-9, "8 v {n}: {p:e}, want {want:e}");
    }
}

#[test]
fn a_forest_divides_neighbouring_numbers() {
    let a = f64::from_bits(1f64.to_bits() + 1);
    let b = f64::from_bits(a.to_bits() + 1);
    let f = classify::Forest::fit(&[a, a, a, b, b, b], 6, 1, &[0, 0, 0, 1, 1, 1], 2, 20, 1);
    assert_eq!((f.predict(&[a]), f.predict(&[b])), (0, 1));
}

#[test]
fn quantiles_and_tails_keep_their_digits() {
    for (p, z) in [(1e-13, -7.348796102800), (1e-16, -8.222082216130), (1e-20, -9.262340089798)] {
        assert!((distrib::norm_ppf(p) - z).abs() < 1e-8, "{p:e}: {}", distrib::norm_ppf(p));
    }
    // the t distribution with very many degrees of freedom is the normal
    assert!((distrib::t_sf(1.0, 1e16) - 0.158655253931457).abs() < 1e-12);
    // on both sides of a million, where the way of computing changes (SciPy)
    for (df, want) in [(0.999e6, 0.022750267060772236), (1.001e6, 0.022750266790816886)] {
        assert!((distrib::t_sf(2.0, df) / want - 1.0).abs() < 1e-9, "{df}: {}", distrib::t_sf(2.0, df));
    }
    // close to the middle: t = (p - 1/2) / density at 0
    let t = distrib::t_ppf(0.5 + 1e-10, 5.0);
    assert!((t / (1e-10 / 0.379606689822494) - 1.0).abs() < 1e-5, "{t:e}");
    assert_eq!(distrib::chi2_sf(f64::INFINITY, 2.0), 0.0);
    assert!(distrib::beta_inv(0.5, 0.0, 1.0).is_nan());
}

#[test]
fn a_damaged_time_channel_is_refused_at_once() {
    let mut t: Vec<f64> = (0..5000).map(|i| i as f64 * 0.01).collect();
    t.push(1e12);
    assert!(flowai::flow_rate(&t, 1.0, &Default::default()).unwrap_err().contains("damaged"));
}

#[test]
fn opposite_changes_that_touch_stay_two_regions() {
    let mut rng = Rng::new(4);
    let (mut xy, mut second) = (Vec::new(), Vec::new());
    for i in 0..4000 {
        xy.extend([rng.next_f64() + (i % 2) as f64, rng.next_f64()]);
        second.push(i % 2 == 1);
    }
    let t = trex::trex(&xy, &second, 30, 0.2, 50).unwrap();
    assert_eq!(t.regions.len(), 2);
    assert!(t.regions.iter().any(|r| r.expanded && r.mean_change > 95.0) && t.regions.iter().any(|r| !r.expanded && r.mean_change < 5.0));
}

#[test]
fn hdbscan_takes_identical_events() {
    let mut d = Vec::new();
    for at in [0.0, 9.0, 30.0] {
        (0..40).for_each(|_| d.extend([at, at]));
    }
    let h = hdbscan::hdbscan(&d, 120, 2, &Default::default()).unwrap();
    assert!(h.labels[0].is_some() && h.labels[0] != h.labels[40] && h.labels[40] != h.labels[80]);
    assert!(h.labels.chunks(40).all(|c| c.iter().all(|l| *l == c[0])));
}

#[test]
fn patterns_match_long_text_and_negated_classes() {
    let is = |p: &str, t: &str| miniregex::Regex::new(p, true).unwrap().is_match(t);
    assert!(is("^a*$", &"a".repeat(100_000)) && !is("^a*b$", &"a".repeat(1000)));
    is("^(ab)*$", &"ab".repeat(50_000)); // must return, not exhaust the stack
    assert!(is("^[\\D]+$", "FITC") && !is("^[\\D]+$", "F1") && !is("[\\W]", "abc") && is("[\\S]", "x"));
    assert!(is("^\\\\\\D$", "\\x") && !is("^\\\\\\D$", "\\1"));
    assert!(is("^a?a+b$", "aaab") && is("^[a-c]*c$", "abcc"));
    assert!(miniregex::Regex::new("[a-\\d]", false).is_err());
}

#[test]
fn a_flat_dose_response_has_no_ec50() {
    let x = [0.0, 1.0, 10.0, 100.0, 1000.0, 10000.0];
    assert!(dose::fit_dose_response(&x, &[1.0, 2.0, 5.0, 9.0, 10.0, 10.0], dose::DoseModel::Ll4, 1.0).is_err());
    assert!(dose::predict(dose::DoseModel::Ll4, &[0.0, 0.0, 2.0, 1.0], 0.0) == 1.0);
}

#[test]
fn xml_character_references_are_digits() {
    assert!(xml::parse("<a b='&#+65;'/>").is_err());
    assert_eq!(xml::parse("<a b='&#65;&#0;'/>").unwrap().attr("b"), Some("A\u{FFFD}"));
    assert_eq!(xml::parse("<!DOCTYPE a [<!-- it's > ] --><!ENTITY x \"]>\">]><a/>").unwrap().name, "a");
}

#[test]
fn virtual_fmo_and_extremes_ignore_missing_values() {
    let mut rng = Rng::new(3);
    let mut t: Vec<f64> = (0..2000).map(|_| 100.0 * distrib::norm_ppf(rng.next_f64() * 0.998 + 0.001)).collect();
    let s = vec![(0..2000).map(|_| 1000.0 * rng.next_f64()).collect::<Vec<f64>>()];
    let clean = vfmo::virtual_fmo(&t[1..], &[s[0][1..].to_vec()], &[0.1], 99.0).unwrap();
    t[0] = f64::NAN;
    assert_eq!(vfmo::virtual_fmo(&t, &s, &[0.1], 99.0).unwrap().threshold, clean.threshold);
    assert_eq!(stats::max(&[f64::NEG_INFINITY]), f64::NEG_INFINITY);
    assert_eq!((stats::min(&[f64::NAN, 2.0, 1.0]), stats::max(&[f64::NAN, 2.0, 1.0])), (1.0, 2.0));
}
