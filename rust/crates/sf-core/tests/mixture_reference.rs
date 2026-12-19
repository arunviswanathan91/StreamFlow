//! The mixture core against references made by `rust/tools/gen_mixture_reference.py`: scikit-learn 1.9's
//! GaussianMixture (full, diagonal and tied covariances; k = 1..6) and an independent NumPy implementation of Peel &
//! McLachlan's (2000) ECM for multivariate-t mixtures. From the same k-means start the Rust fits must follow the same
//! path: the same log-likelihood, BIC, ICL, parameters and labels.

use sf_core::cluster::adjusted_rand_index;
use sf_core::mixture::{fit, fit_from_labels, select, Covariance, Criterion, Settings};

struct RefFit {
    tag: String,
    k: usize,
    cov: Covariance,
    tol: f64,
    max_iter: usize,
    n_iter: usize,
    ll: f64,
    bic: f64,
    icl: f64,
    start: Vec<usize>,
    labels: Vec<usize>,
    weights: Vec<f64>,
    means: Vec<f64>,
    covs: Vec<f64>,
}

struct TRef {
    x: Vec<f64>,
    truth: Vec<usize>,
    n_iter: usize,
    ll: f64,
    gaussian_ll: f64,
    start: Vec<usize>,
    labels: Vec<usize>,
    weights: Vec<f64>,
    means: Vec<f64>,
    covs: Vec<f64>,
    nu: Vec<f64>,
}

struct Ref {
    n: usize,
    d: usize,
    x: Vec<f64>,
    truth: Vec<usize>,
    fits: Vec<RefFit>,
    t: TRef,
}

fn nums<T: std::str::FromStr>(line: &str) -> Vec<T>
where
    T::Err: std::fmt::Debug,
{
    line.split_whitespace().skip(1).map(|v| v.parse().unwrap()).collect()
}

fn load() -> Ref {
    let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/reference_mixture.txt")).expect("run rust/tools/gen_mixture_reference.py");
    let mut lines = text.lines().filter(|l| !l.starts_with('#')).peekable();
    let dims: Vec<usize> = nums(lines.next().unwrap());
    let (n, d) = (dims[0], dims[1]);
    let (mut x, mut truth) = (Vec::new(), Vec::new());
    for _ in 0..n {
        let v: Vec<f64> = lines.next().unwrap().split_whitespace().map(|s| s.parse().unwrap()).collect();
        x.extend_from_slice(&v[..d]);
        truth.push(v[d] as usize);
    }
    let mut fits = Vec::new();
    while lines.peek().is_some_and(|l| l.starts_with("fit ")) {
        let h: Vec<&str> = lines.next().unwrap().split_whitespace().collect();
        let cov = match h[3] {
            "full" => Covariance::Full,
            "diag" => Covariance::Diagonal,
            _ => Covariance::Tied,
        };
        fits.push(RefFit {
            tag: h[1].to_string(),
            k: h[2].parse().unwrap(),
            cov,
            tol: h[4].parse().unwrap(),
            max_iter: h[5].parse().unwrap(),
            n_iter: h[6].parse().unwrap(),
            ll: h[8].parse().unwrap(),
            bic: h[9].parse().unwrap(),
            icl: h[10].parse().unwrap(),
            start: nums(lines.next().unwrap()),
            labels: nums(lines.next().unwrap()),
            weights: nums(lines.next().unwrap()),
            means: nums(lines.next().unwrap()),
            covs: nums(lines.next().unwrap()),
        });
    }
    let tn: Vec<usize> = nums(lines.next().unwrap());
    let (mut tx, mut tt) = (Vec::new(), Vec::new());
    for _ in 0..tn[0] {
        let v: Vec<f64> = lines.next().unwrap().split_whitespace().map(|s| s.parse().unwrap()).collect();
        tx.extend_from_slice(&v[..2]);
        tt.push(v[2] as usize);
    }
    let h: Vec<&str> = lines.next().unwrap().split_whitespace().collect();
    let t = TRef {
        x: tx,
        truth: tt,
        n_iter: h[2].parse().unwrap(),
        ll: h[4].parse().unwrap(),
        gaussian_ll: h[5].parse().unwrap(),
        start: nums(lines.next().unwrap()),
        labels: nums(lines.next().unwrap()),
        weights: nums(lines.next().unwrap()),
        means: nums(lines.next().unwrap()),
        covs: nums(lines.next().unwrap()),
        nu: nums(lines.next().unwrap()),
    };
    Ref { n, d, x, truth, fits, t }
}

fn worst(a: &[f64], b: &[f64]) -> f64 {
    assert_eq!(a.len(), b.len());
    a.iter().zip(b).map(|(p, q)| (p - q).abs()).fold(0.0, f64::max)
}

#[test]
fn gaussian_fits_follow_scikit_learn_from_its_start() {
    let r = load();
    for f in &r.fits {
        let s = Settings { covariance: f.cov, tol: f.tol, max_iter: f.max_iter, ..Settings::gaussian(f.k, 0) };
        let ours = fit_from_labels(&r.x, r.n, r.d, &f.start, &s).unwrap();
        let covs: Vec<f64> = ours.model.covariances.concat();
        eprintln!(
            "{} k={} {:?}: log L {:.9} / {:.9}, BIC {:.6} / {:.6}, ICL {:.6} / {:.6}, iterations {} / {}, worst mean diff {:.2e}, cov {:.2e}",
            f.tag, f.k, f.cov, ours.log_likelihood, f.ll, ours.bic, f.bic, ours.icl, f.icl, ours.n_iter, f.n_iter, worst(&ours.model.means, &f.means), worst(&covs, &f.covs)
        );
        let tol = 1e-7 * f.ll.abs();
        assert!((ours.log_likelihood - f.ll).abs() < tol, "{} k={} {:?}: log L {} vs {}", f.tag, f.k, f.cov, ours.log_likelihood, f.ll);
        assert!((ours.bic - f.bic).abs() < 2.0 * tol);
        assert!((ours.icl - f.icl).abs() < 1e-5 * f.icl.abs(), "ICL {} vs {}", ours.icl, f.icl);
        assert_eq!(ours.n_iter, f.n_iter, "{} k={} {:?}: iterations", f.tag, f.k, f.cov);
        assert!(worst(&ours.model.weights, &f.weights) < 1e-6);
        assert!(worst(&ours.model.means, &f.means) < 1e-5);
        assert!(worst(&covs, &f.covs) < 1e-5);
        assert_eq!(ours.labels, f.labels, "{} k={} {:?}: labels", f.tag, f.k, f.cov);
    }
}

#[test]
fn selection_ranks_the_numbers_of_components_as_scikit_learn() {
    let r = load();
    let sel: Vec<&RefFit> = r.fits.iter().filter(|f| f.tag == "select").collect();
    let ours: Vec<(usize, f64, f64)> = sel
        .iter()
        .map(|f| {
            let g = fit_from_labels(&r.x, r.n, r.d, &f.start, &Settings::gaussian(f.k, 0)).unwrap();
            (f.k, g.bic, g.icl)
        })
        .collect();
    let rank = |v: Vec<f64>| {
        let mut i: Vec<usize> = (0..v.len()).collect();
        i.sort_by(|&a, &b| v[a].total_cmp(&v[b]));
        i
    };
    assert_eq!(rank(ours.iter().map(|o| o.1).collect()), rank(sel.iter().map(|f| f.bic).collect()), "BIC order");
    assert_eq!(rank(ours.iter().map(|o| o.2).collect()), rank(sel.iter().map(|f| f.icl).collect()), "ICL order");
    // with its own starts (five per k), the fit finds the four populations, and both criteria choose four
    let s = select(&r.x, r.n, r.d, &[1, 2, 3, 4, 5, 6], &Settings { n_init: 5, ..Settings::gaussian(1, 3) }).unwrap();
    for c in &s.candidates {
        let f = c.result.as_ref().unwrap();
        eprintln!("own starts k={}: BIC {:.3}, ICL {:.3}, ARI {:.4}", c.k, f.bic, f.icl, adjusted_rand_index(&f.labels, &r.truth));
    }
    assert_eq!(s.candidates[s.best_bic].k, 4, "BIC");
    assert_eq!(s.candidates[s.best_icl].k, 4, "ICL");
    assert!(adjusted_rand_index(&s.best(Criterion::Icl).labels, &r.truth) > 0.95);
    // and it reaches at least scikit-learn's best fit for k = 4
    let sk4 = r.fits.iter().find(|f| f.tag == "tight" && f.cov == Covariance::Full).unwrap();
    assert!(s.best(Criterion::Bic).bic <= sk4.bic + 1e-6);
}

#[test]
fn t_mixture_follows_an_independent_ecm_implementation() {
    let r = load();
    let t = &r.t;
    let n = t.truth.len();
    let ours = fit_from_labels(&t.x, n, 2, &t.start, &Settings::t(3, 0)).unwrap();
    let covs: Vec<f64> = ours.model.covariances.concat();
    eprintln!(
        "t: log L {:.9} / {:.9} (Gaussian {:.3}), nu {:?} / {:?}, iterations {} / {}, worst mean diff {:.2e}",
        ours.log_likelihood, t.ll, t.gaussian_ll, ours.model.nu, t.nu, ours.n_iter, t.n_iter, worst(&ours.model.means, &t.means)
    );
    assert!((ours.log_likelihood - t.ll).abs() < 1e-7 * t.ll.abs());
    assert_eq!(ours.n_iter, t.n_iter);
    assert!(worst(&ours.model.nu, &t.nu) < 1e-5, "{:?} vs {:?}", ours.model.nu, t.nu);
    assert!(worst(&ours.model.weights, &t.weights) < 1e-7);
    assert!(worst(&ours.model.means, &t.means) < 1e-6);
    assert!(worst(&covs, &t.covs) < 1e-6);
    assert_eq!(ours.labels, t.labels);
    // on heavy-tailed data the t mixture is the better model, also after its 3 extra parameters (BIC)
    let g = fit(&t.x, n, 2, &Settings { n_init: 3, ..Settings::gaussian(3, 1) }).unwrap();
    let tt = fit(&t.x, n, 2, &Settings { n_init: 3, ..Settings::t(3, 1) }).unwrap();
    eprintln!("own starts: t BIC {:.3}, Gaussian BIC {:.3}; ARI t {:.4}, Gaussian {:.4}", tt.bic, g.bic, adjusted_rand_index(&tt.labels, &t.truth), adjusted_rand_index(&g.labels, &t.truth));
    assert!(tt.bic < g.bic);
    // and labels the events about as well: within 0.005 ARI (on this data the two differ by about one event, so a
    // strict >= would test the dataset, not the method)
    assert!(adjusted_rand_index(&tt.labels, &t.truth) >= adjusted_rand_index(&g.labels, &t.truth) - 0.005);
    // the generating nu was 3: the estimates are of that size
    assert!(tt.model.nu.iter().all(|&v| (1.5..8.0).contains(&v)), "{:?}", tt.model.nu);
}
