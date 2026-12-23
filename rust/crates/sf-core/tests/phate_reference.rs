//! Parity of `sf_core::phate` with `rust/tools/gen_phate_reference.py` (NumPy / SciPy / scikit-learn; the PHATE
//! package itself is non-commercial and is not used): kernel, von Neumann entropy, knee, potential distances, classical
//! MDS (through its pairwise distances) and a fixed number of SMACOF rounds (sklearn.manifold.smacof).

use sf_core::phate::*;

fn nums(s: &str) -> Vec<f64> {
    s.split_whitespace().map(|t| t.parse().unwrap_or_else(|_| panic!("bad number {t:?}"))).collect()
}

fn rel_diff(a: &[f64], b: &[f64]) -> f64 {
    assert_eq!(a.len(), b.len());
    let scale = 1.0 + b.iter().fold(0.0f64, |m, v| m.max(v.abs()));
    a.iter().zip(b).map(|(x, y)| (x - y).abs()).fold(0.0, f64::max) / scale
}

fn pairwise(y: &[f64], m: usize, dims: usize) -> Vec<f64> {
    (0..m * m)
        .map(|q| {
            let (i, j) = (q / m, q % m);
            (0..dims).map(|c| (y[i * dims + c] - y[j * dims + c]).powi(2)).sum::<f64>().sqrt()
        })
        .collect()
}

#[test]
fn phate_matches_the_numpy_scipy_sklearn_oracle() {
    let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/reference_phate.txt"))
        .expect("reference_phate.txt (run rust/tools/gen_phate_reference.py)");
    let (mut cases, mut worst) = (0, 0.0f64);
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let p: Vec<&str> = line.split(" ; ").collect();
        let h: Vec<&str> = p[0].split_whitespace().collect();
        let (tag, n, d, k, alpha, rounds): (&str, usize, usize, usize, f64, usize) =
            (h[1], h[2].parse().unwrap(), h[3].parse().unwrap(), h[4].parse().unwrap(), h[5].parse().unwrap(), h[6].parse().unwrap());
        let x = nums(p[1]);
        let kmat = kernel(&x, n, d, k, alpha).unwrap();
        let dk = rel_diff(&kmat, &nums(p[2]));
        // entropy from the eigenvalues of the symmetric conjugate (the same route as phate() for small n)
        let res = phate(&x, n, d, &PhateOptions { k, alpha, ..Default::default() }).unwrap();
        let dh = rel_diff(&res.entropy, &nums(p[3]));
        let t_want: usize = p[4].trim().parse().unwrap();
        assert_eq!(res.t, t_want, "{tag}: diffusion time");
        let v = potential(&diffusion_operator(&kmat, n), n, t_want);
        let dv = rel_diff(&v, &nums(p[5]));
        let y0 = classical_mds(&v, n, 2).unwrap();
        let d0 = rel_diff(&pairwise(&y0, n, 2), &nums(p[6]));
        let (y, _, used) = smacof(&v, n, 2, &y0, rounds, f64::NEG_INFINITY);
        assert_eq!(used, rounds);
        let ds = rel_diff(&pairwise(&y, n, 2), &nums(p[7]));
        eprintln!("{tag}: kernel {dk:.1e}, entropy {dh:.1e}, t {}, potential {dv:.1e}, classical MDS {d0:.1e}, SMACOF {ds:.1e}", res.t);
        assert!(dk < 1e-12 && dh < 1e-10 && dv < 1e-10 && d0 < 1e-8 && ds < 1e-8, "{tag}: differs from the oracle");
        worst = worst.max(dk).max(dh).max(dv).max(d0).max(ds);
        cases += 1;
    }
    eprintln!("checked {cases} cases; largest difference (relative to each matrix's largest value) {worst:.2e}");
    assert_eq!(cases, 3);
}
