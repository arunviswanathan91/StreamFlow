//! The Rust Bayesian Gaussian mixture against scikit-learn 1.9's BayesianGaussianMixture as the old engine ran it
//! (`rust/tools/gen_bgmm_reference.py`). From scikit-learn's own k-means start the port must follow the same path:
//! same lower bound, same labels, same confidences. From its own k-means start it must find the populations as well.

use sf_core::bgmm::{bayesian_gmm, bgmm_from_labels, digamma, BgmmParams};
use sf_core::cluster::adjusted_rand_index;
use sf_core::htest::ln_gamma;

struct Ref {
    n: usize,
    d: usize,
    k: usize,
    lower_bound: f64,
    n_iter: usize,
    x: Vec<f64>,
    truth: Vec<usize>,
    start: Vec<usize>,
    labels: Vec<usize>,
    conf: Vec<f64>,
    special: Vec<(String, f64, f64)>,
}

fn load() -> Ref {
    let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/reference_bgmm.txt")).expect("run rust/tools/gen_bgmm_reference.py");
    let mut lines = text.lines();
    let dims: Vec<usize> = lines.next().unwrap().split_whitespace().skip(1).map(|v| v.parse().unwrap()).collect();
    let fit: Vec<&str> = lines.next().unwrap().split_whitespace().skip(1).collect();
    let mut special = Vec::new();
    for _ in 0..2 {
        let l = lines.next().unwrap();
        let mut it = l.split_whitespace();
        let name = it.next().unwrap().to_string();
        for pair in it {
            let (a, b) = pair.split_once(':').unwrap();
            special.push((name.clone(), a.parse().unwrap(), b.parse().unwrap()));
        }
    }
    let (n, d) = (dims[0], dims[1]);
    let mut r = Ref { n, d, k: fit[0].parse().unwrap(), lower_bound: fit[1].parse().unwrap(), n_iter: fit[2].parse().unwrap(), x: vec![], truth: vec![], start: vec![], labels: vec![], conf: vec![], special };
    for l in lines {
        let v: Vec<&str> = l.split_whitespace().collect();
        r.x.extend(v[..d].iter().map(|s| s.parse::<f64>().unwrap()));
        r.truth.push(v[d].parse().unwrap());
        r.start.push(v[d + 1].parse().unwrap());
        r.labels.push(v[d + 2].parse().unwrap());
        r.conf.push(v[d + 3].parse().unwrap());
    }
    assert_eq!(r.truth.len(), n);
    r
}

#[test]
fn digamma_and_log_gamma_match_scipy() {
    for (name, x, want) in load().special {
        let got = if name == "digamma" { digamma(x) } else { ln_gamma(x) };
        assert!((got - want).abs() <= 1e-12 * want.abs().max(1.0), "{name}({x}) = {got}, SciPy {want}");
    }
}

#[test]
fn from_scikit_learns_start_the_port_reproduces_scikit_learn() {
    let r = load();
    let p = BgmmParams::engine(5, r.n, 42);
    assert_eq!(p.n_components, r.k);
    let ours = bgmm_from_labels(&r.x, r.n, r.d, &r.start, &p).unwrap();
    eprintln!("lower bound rust {} / sklearn {}, iterations {} / {}", ours.lower_bound, r.lower_bound, ours.n_iter, r.n_iter);
    assert!((ours.lower_bound - r.lower_bound).abs() < 1e-6 * r.lower_bound.abs(), "lower bound {} vs {}", ours.lower_bound, r.lower_bound);
    assert_eq!(ours.n_iter, r.n_iter, "the same number of iterations to convergence");
    // scikit-learn's labels are raw component numbers; ours are renumbered: compare as partitions, and exactly
    assert!((adjusted_rand_index(&ours.labels, &r.labels) - 1.0).abs() < 1e-12, "the same partition");
    let worst = ours.confidence.iter().zip(&r.conf).map(|(a, b)| (a - b).abs()).fold(0.0, f64::max);
    assert!(worst < 1e-6, "confidences agree to {worst}");
}

#[test]
fn from_its_own_starts_it_finds_the_populations_as_well_as_scikit_learn() {
    let r = load();
    let sk = adjusted_rand_index(&r.labels, &r.truth);
    // The variational fit ends in a local optimum that depends on the k-means start, in scikit-learn as here; on this
    // data a start can end in 6-7 clusters (one population split in two). Those fits usually have a lower bound
    // below the best 5-cluster fit, but not always below every 5-cluster fit, so a few more starts help without
    // guaranteeing the best one. Measured over 8 seeds with one start (the engine's setting):
    let mut aris = Vec::new();
    for seed in 0..8u64 {
        let ours = bayesian_gmm(&r.x, r.n, r.d, &BgmmParams::engine(5, r.n, seed)).unwrap();
        let a = adjusted_rand_index(&ours.labels, &r.truth);
        eprintln!("seed {seed}: {} clusters, lower bound {:.3} (scikit-learn {:.3}), ARI vs truth {a:.4} (scikit-learn {sk:.4})", ours.n_clusters, ours.lower_bound, r.lower_bound);
        assert!(ours.confidence.iter().all(|c| (0.0..=1.0 + 1e-12).contains(c)));
        assert!((5..=8).contains(&ours.n_clusters), "the Dirichlet process leaves most of the 10 components empty");
        aris.push(a);
    }
    let mean = aris.iter().sum::<f64>() / aris.len() as f64;
    assert!(aris.iter().all(|&a| a > 0.8), "{aris:?}");
    assert!(mean > sk - 0.06, "mean ARI {mean} vs scikit-learn's one fit {sk}");
    // five starts, keeping the highest lower bound (the app's default)
    let five: Vec<(usize, f64)> = [0u64, 2, 7].iter().map(|&s| {
        let f = bayesian_gmm(&r.x, r.n, r.d, &BgmmParams { n_init: 5, ..BgmmParams::engine(5, r.n, s) }).unwrap();
        (f.n_clusters, adjusted_rand_index(&f.labels, &r.truth))
    }).collect();
    eprintln!("five starts, seeds 0/2/7 (the worst single starts): {five:?}");
    // measured 2026-12-02: all three end in the 5 populations (ARI 0.959, scikit-learn's own fit 0.959)
    assert!(five.iter().all(|f| f.0 == 5 && f.1 > sk - 0.01), "{five:?}");
}
