//! Parity of `sf_core::tmix` with `rust/tools/gen_tmix_reference.py`: from the same starting partition, an EM whose
//! densities come from scipy.stats.multivariate_t and whose Box-Cox lambda comes from scipy.optimize.minimize_scalar,
//! run to a relative change of 1e-13; outlier cut-off from scipy.stats.f.ppf.

use sf_core::tmix::*;

fn nums(s: &str) -> Vec<f64> {
    s.split_whitespace().map(|t| t.parse().unwrap_or_else(|_| panic!("bad number {t:?}"))).collect()
}

fn ints(s: &str) -> Vec<usize> {
    s.split_whitespace().map(|t| t.parse().unwrap_or_else(|_| panic!("bad label {t:?}"))).collect()
}

fn rel_diff(a: &[f64], b: &[f64]) -> f64 {
    assert_eq!(a.len(), b.len());
    a.iter().zip(b).map(|(x, y)| (x - y).abs() / (1.0 + y.abs())).fold(0.0, f64::max)
}

#[test]
fn tmix_matches_the_scipy_oracle() {
    let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/reference_tmix.txt"))
        .expect("reference_tmix.txt (run rust/tools/gen_tmix_reference.py)");
    let (mut cases, mut worst) = (0, 0.0f64);
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let p: Vec<&str> = line.split(" ; ").collect();
        let h: Vec<&str> = p[0].split_whitespace().collect();
        let (tag, n, d, k) = (h[1], h[2].parse::<usize>().unwrap(), h[3].parse::<usize>().unwrap(), h[4].parse::<usize>().unwrap());
        let transform = match h[5] {
            "estimate" => Transform::Estimate { lo: 0.01, hi: 3.0 },
            "none" => Transform::None,
            f => Transform::Fixed(f.strip_prefix("fixed:").unwrap().parse().unwrap()),
        };
        let (nu, level): (f64, f64) = (h[6].parse().unwrap(), h[7].parse().unwrap());
        let (x, start) = (nums(p[1]), ints(p[2]));
        let opt = TmixOptions { transform, nu, level, start: Start::Partition(start), tol: 1e-13, max_iter: 5000, subsample_starts: None, seed: 1 };
        let fit = tmix(&x, n, d, k, &opt).unwrap_or_else(|e| panic!("{tag}: {e}"));
        for w in fit.trace.windows(2) {
            assert!(w[1] >= w[0] - 1e-9 * w[0].abs(), "{tag}: log-likelihood fell {} -> {}", w[0], w[1]);
        }
        let lam_want: f64 = p[3].trim().parse().unwrap_or_else(|_| panic!("{tag}: bad lambda field {:?}", p[3]));
        let dl = (fit.lambda.unwrap_or(-1.0) - lam_want).abs();
        let dpi = rel_diff(&fit.weights, &nums(p[4]));
        let dmu = rel_diff(&fit.means, &nums(p[5]));
        let dsig = rel_diff(&fit.covariances.concat(), &nums(p[6]));
        let ll_want: f64 = p[7].trim().parse().unwrap();
        let dll = (fit.log_likelihood - ll_want).abs() / ll_want.abs();
        let dz = rel_diff(&fit.membership, &nums(p[8]));
        let outl: Vec<bool> = ints(p[9]).iter().map(|&v| v == 1).collect();
        let dcut = (fit.u_cutoff - p[10].trim().parse::<f64>().unwrap()).abs();
        eprintln!("{tag}: lambda {dl:.1e}, weights {dpi:.1e}, means {dmu:.1e}, covariances {dsig:.1e}, log L {dll:.1e}, memberships {dz:.1e}, cut-off {dcut:.1e}; {} rounds, converged {}", fit.iterations, fit.converged);
        assert!(dl < 1e-6 && dpi < 1e-6 && dmu < 1e-6 && dsig < 1e-6 && dz < 1e-6, "{tag}: parameters differ");
        assert!(dll < 1e-9, "{tag}: log-likelihood {} vs {ll_want}", fit.log_likelihood);
        assert!(dcut < 1e-9, "{tag}: outlier cut-off");
        assert_eq!(fit.outliers, outl, "{tag}: outlier flags");
        worst = worst.max(dl).max(dpi).max(dmu).max(dsig).max(dz);
        cases += 1;
    }
    eprintln!("checked {cases} cases; largest difference {worst:.2e}");
    assert_eq!(cases, 5);
}
