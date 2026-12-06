//! Parity of `sf_core::panel` with NumPy 2.4 / SciPy 1.18: predicted signatures (numpy.interp + trapezoid),
//! signature diagnostics (numpy.linalg svd / cond / inv / slogdet / eigvalsh), the predicted spread of OLS and
//! WLS unmixing (numpy.linalg.pinv) and the Hungarian method (scipy.optimize.linear_sum_assignment).
//! `reference_panel.txt` is written by `rust/tools/gen_panel_reference.py`; its spectra are synthetic Gaussians.

use sf_core::panel::*;

fn nums(s: &str) -> Vec<f64> {
    s.split_whitespace().map(|t| t.parse().unwrap_or_else(|_| panic!("bad number {t:?}"))).collect()
}

fn opt(t: &str) -> Option<f64> {
    let v: f64 = t.parse().unwrap();
    (!v.is_nan()).then_some(v)
}

fn pairs(x: &[f64], y: &[f64]) -> Vec<(f64, f64)> {
    x.iter().copied().zip(y.iter().copied()).collect()
}

/// Largest error relative to the largest reference magnitude (entries near zero are judged on that scale).
fn close(got: &[f64], want: &[f64], tol: f64, what: &str) {
    assert_eq!(got.len(), want.len(), "{what}: length");
    let scale = want.iter().fold(0.0f64, |m, v| m.max(v.abs())).max(1e-300);
    for (i, (g, w)) in got.iter().zip(want).enumerate() {
        assert!((g - w).abs() <= tol * scale, "{what}[{i}]: {g} vs numpy {w} (scale {scale})");
    }
}

/// Element-wise relative error (for quantities that are all well away from zero).
fn close_rel(got: &[f64], want: &[f64], tol: f64, what: &str) {
    assert_eq!(got.len(), want.len(), "{what}: length");
    for (i, (g, w)) in got.iter().zip(want).enumerate() {
        assert!((g - w).abs() <= tol * w.abs().max(1e-300), "{what}[{i}]: {g} vs numpy {w}");
    }
}

#[test]
fn panel_maths_reproduces_numpy_and_scipy() {
    let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/reference_panel.txt")).expect("reference_panel.txt (run rust/tools/gen_panel_reference.py)");
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let (mut n_sig, mut n_diag, mut n_spread, mut n_hung) = (0, 0, 0, 0);
    let mut i = 0;
    while i < lines.len() {
        let parts: Vec<&str> = lines[i].split(';').collect();
        let head: Vec<&str> = parts[0].split_whitespace().collect();
        match head[0] {
            "sig" => {
                let name = head[1];
                let mut inst = Instrument { lasers: Vec::new(), detectors: Vec::new() };
                let mut dyes = Vec::new();
                i += 1;
                loop {
                    let p: Vec<&str> = lines[i].split(';').collect();
                    let h: Vec<&str> = p[0].split_whitespace().collect();
                    match h[0] {
                        "laser" => inst.lasers.push(Laser { name: format!("L{}", inst.lasers.len()), wavelength_nm: h[1].parse().unwrap(), power_mw: opt(h[2]) }),
                        "tophat" => inst.detectors.push(Detector {
                            name: format!("D{}", inst.detectors.len()),
                            laser: h[1].parse().unwrap(),
                            filter: Transmission::TopHat { centre_nm: h[2].parse().unwrap(), bandwidth_nm: h[3].parse().unwrap() },
                        }),
                        "curve" => inst.detectors.push(Detector {
                            name: format!("D{}", inst.detectors.len()),
                            laser: h[1].parse().unwrap(),
                            filter: Transmission::Sampled(pairs(&nums(p[1]), &nums(p[2]))),
                        }),
                        "dye" => dyes.push(DyeSpectrum {
                            name: format!("dye{}", dyes.len()),
                            excitation: pairs(&nums(p[1]), &nums(p[2])),
                            emission: pairs(&nums(p[3]), &nums(p[4])),
                            brightness: opt(h[1]),
                        }),
                        "expect" => {
                            let s = predict_signatures(&inst, &dyes).unwrap_or_else(|e| panic!("{name}: {e}"));
                            close(&s.excitation, &nums(p[1]), 1e-13, &format!("{name} excitation"));
                            close(&s.filter_fraction, &nums(p[2]), 1e-12, &format!("{name} filter fraction"));
                            close(&s.matrix, &nums(p[3]), 1e-12, &format!("{name} signature"));
                            close(&s.relative_brightness, &nums(p[4]), 1e-12, &format!("{name} relative brightness"));
                        }
                        "end" => break,
                        other => panic!("unknown signature line {other}"),
                    }
                    i += 1;
                }
                n_sig += 1;
            }
            "diag" => {
                let (name, d, f): (&str, usize, usize) = (head[1], head[2].parse().unwrap(), head[3].parse().unwrap());
                let m = nums(parts[1]);
                let var = (parts[2].trim() != "none").then(|| nums(parts[2]));
                let dg = diagnose(&m, d, f, var.as_deref(), None).unwrap_or_else(|e| panic!("{name}: {e}"));
                let want_cond: f64 = parts[4].trim().parse().unwrap();
                // every check at 1e-10 relative: the reference cases are kept well-conditioned (cond(M) < 100,
                // cond(M^T W M) < 1e4), where numpy's inv / slogdet are themselves accurate to that level
                close_rel(&dg.singular_values, &nums(parts[3]), 1e-10, &format!("{name} singular values"));
                close_rel(&[dg.condition], &[want_cond], 1e-10, &format!("{name} condition"));
                close_rel(&[dg.effective_rank], &nums(parts[5]), 1e-12, &format!("{name} effective rank"));
                close_rel(&dg.vif, &nums(parts[6]), 1e-10, &format!("{name} VIF"));
                let ade = nums(parts[7]);
                close_rel(&[dg.a_optimality], &ade[..1], 1e-10, &format!("{name} A-optimality"));
                assert!((dg.d_optimality - ade[1]).abs() <= 1e-10 * ade[1].abs().max(1.0), "{name} D-optimality {} vs {}", dg.d_optimality, ade[1]);
                close_rel(&[dg.e_optimality], &ade[2..3], 1e-10, &format!("{name} E-optimality"));
                close(&dg.cosine, &nums(parts[8]), 1e-13, &format!("{name} cosine"));
                n_diag += 1;
            }
            "spread" => {
                let (name, d, f): (&str, usize, usize) = (head[1], head[2].parse().unwrap(), head[3].parse().unwrap());
                let m = nums(parts[1]);
                let var = (parts[2].trim() != "ols").then(|| nums(parts[2]));
                let est = match &var {
                    None => Estimator::Ols,
                    Some(v) => Estimator::Wls { detector_variance: v },
                };
                let (bg, gain, a) = (nums(parts[3]), parts[4].trim().parse::<f64>().unwrap(), nums(parts[5]));
                let p = predict_spread(&m, d, f, est, &bg, gain, &a).unwrap_or_else(|e| panic!("{name}: {e}"));
                close(&p.unmixing, &nums(parts[8]), 1e-11, &format!("{name} unmixing matrix"));
                close_rel(&p.variance, &nums(parts[6]), 1e-10, &format!("{name} variance"));
                close(&p.spreading, &nums(parts[7]), 1e-10, &format!("{name} spreading matrix"));
                n_spread += 1;
            }
            "hung" => {
                let (r, c, want): (usize, usize, f64) = (head[2].parse().unwrap(), head[3].parse().unwrap(), head[4].parse().unwrap());
                let cost = nums(parts[1]);
                let (assign, total) = hungarian_min(&cost, r, c).unwrap();
                // same optimum; on ties the assignment itself may differ
                assert!((total - want).abs() <= 1e-10 * want.abs().max(1.0), "{}: total {total} vs scipy {want}", head[1]);
                let used: Vec<usize> = assign.iter().flatten().copied().collect();
                assert_eq!(used.len(), r.min(c), "{}: every row (or column) assigned", head[1]);
                let mut seen = used.clone();
                seen.sort_unstable();
                seen.dedup();
                assert_eq!(seen.len(), used.len(), "{}: a column used twice", head[1]);
                n_hung += 1;
            }
            other => panic!("unknown case kind {other}"),
        }
        i += 1;
    }
    eprintln!("checked {n_sig} signature sets, {n_diag} diagnostics, {n_spread} spread predictions, {n_hung} assignments");
    assert!(n_sig == 2 && n_diag >= 9 && n_spread == 9 && n_hung >= 20);
}
