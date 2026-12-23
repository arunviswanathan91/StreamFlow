//! Parity of `sf_core::combat` with an independent NumPy/SciPy oracle (`rust/tools/gen_combat_reference.py`): least
//! squares by numpy.linalg.lstsq and the empirical Bayes posterior found as the root of a scalar equation by
//! scipy.optimize.brentq (the Rust code iterates the update to a fixed point instead).

use sf_core::combat::*;

fn nums(s: &str) -> Vec<f64> {
    s.split_whitespace().map(|t| t.parse().unwrap_or_else(|_| panic!("bad number {t:?}"))).collect()
}

/// Largest |a - b| / (1 + |b|).
fn rel_diff(a: &[f64], b: &[f64]) -> f64 {
    assert_eq!(a.len(), b.len());
    a.iter().zip(b).map(|(x, y)| (x - y).abs() / (1.0 + y.abs())).fold(0.0, f64::max)
}

#[test]
fn combat_matches_the_numpy_scipy_oracle() {
    let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/reference_combat.txt"))
        .expect("reference_combat.txt (run rust/tools/gen_combat_reference.py)");
    let mut cases = 0;
    let mut worst = 0.0f64;
    let mut lines = text.lines().filter(|l| !l.trim().is_empty());
    while let Some(head) = lines.next() {
        let h: Vec<&str> = head.split_whitespace().collect();
        assert_eq!(h[0], "case");
        let (tag, n, g, p): (&str, usize, usize, usize) = (h[1], h[2].parse().unwrap(), h[3].parse().unwrap(), h[4].parse().unwrap());
        let mut f = std::collections::HashMap::new();
        for l in lines.by_ref() {
            if l == "end" {
                break;
            }
            let (k, v) = l.split_once(" ; ").unwrap();
            f.insert(k.to_string(), nums(v));
        }
        let batch: Vec<usize> = f["batch"].iter().map(|v| *v as usize).collect();
        let cov = f.get("cov").cloned();
        let res = combat(&f["data"], n, g, &batch, cov.as_deref().map(|c| (c, p)), &ComBatOptions::default()).unwrap_or_else(|e| panic!("{tag}: {e}"));
        let priors: Vec<f64> = res.priors.iter().flat_map(|q| [q.gamma_bar, q.tau2, q.lambda, q.theta]).collect();
        let mut checks: Vec<(&str, &[f64], f64)> = vec![
            ("gamma_hat", &res.gamma_hat, 1e-10),
            ("delta2_hat", &res.delta2_hat, 1e-10),
            ("grand_mean", &res.grand_mean, 1e-10),
            ("pooled_sd", &res.pooled_sd, 1e-10),
            ("priors", &priors, 1e-8),
            ("gamma_star", &res.gamma_star, 1e-9),
            ("delta2_star", &res.delta2_star, 1e-9),
            ("adjusted", &res.adjusted, 1e-9),
        ];
        if p > 0 {
            checks.push(("beta", &res.covariate_coef, 1e-9));
        }
        for (name, got, tol) in checks {
            let d = rel_diff(got, &f[name]);
            assert!(d < tol, "{tag}: {name} differs from the oracle by {d:e} (tolerance {tol:e})");
            eprintln!("{tag}: {name} largest relative difference {d:.2e}");
            worst = worst.max(d);
        }
        cases += 1;
    }
    eprintln!("checked {cases} ComBat cases; largest relative difference from the oracle {worst:.2e}");
    assert_eq!(cases, 4);
}
