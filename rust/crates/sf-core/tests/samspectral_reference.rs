//! SamSPECTRAL against the authors' R package 1.68.0, stage by stage (`test-scores-2026-12-29/samspectral/ref.R`): a
//! small made-up set kept here, and real cells when SAMSPECTRAL_REF names the folder with the longer files.
use sf_core::samspectral::{Params, conductance, samspectral};

/// Adjusted Rand index of two labellings.
fn ari(a: &[usize], b: &[usize]) -> f64 {
    let (ka, kb) = (a.iter().max().unwrap() + 1, b.iter().max().unwrap() + 1);
    let mut t = vec![0.0; ka * kb];
    a.iter().zip(b).for_each(|(&x, &y)| t[x * kb + y] += 1.0);
    let c2 = |v: f64| v * (v - 1.0) / 2.0;
    let both: f64 = t.iter().map(|&v| c2(v)).sum();
    let ra: f64 = t.chunks(kb).map(|r| c2(r.iter().sum())).sum();
    let rb: f64 = (0..kb).map(|j| c2((0..ka).map(|i| t[i * kb + j]).sum())).sum();
    let e = ra * rb / c2(a.len() as f64);
    if (ra + rb) / 2.0 == e { 1.0 } else { (both - e) / ((ra + rb) / 2.0 - e) }
}

fn compare(name: &str, text: &str) -> f64 {
    let v: Vec<f64> = text.split_whitespace().map(|x| x.parse().unwrap()).collect();
    let mut at = 0;
    let mut take = |n: usize| {
        at += n;
        &v[at - n..at]
    };
    let h = take(5);
    let (n, d) = (h[0] as usize, h[1] as usize);
    let p = Params { communities: h[2] as usize, sigma: h[3], separation: h[4], ..Params::default() };
    let x = take(n * d);
    let t = std::time::Instant::now();
    let s = samspectral(x, n, d, &p).unwrap();
    let secs = t.elapsed().as_secs_f64();
    let (width, m) = (take(1)[0], take(1)[0] as usize);
    assert!((s.society.width - width).abs() < 1e-12 && s.society.centre.len() == m, "{} {}", s.society.width, s.society.centre.len());
    assert!(s.society.centre.iter().zip(take(m)).all(|(a, b)| *a as f64 == *b));
    assert!(s.society.members.iter().zip(take(m)).all(|(a, b)| a.len() as f64 == *b));
    // the graph on the package's own scaled values
    let lohi: Vec<(f64, f64)> = (0..d).map(|j| (0..n).fold((f64::INFINITY, f64::NEG_INFINITY), |a, i| (a.0.min(x[i * d + j]), a.1.max(x[i * d + j])))).collect();
    let y: Vec<f64> = (0..n * d).map(|i| (x[i] - lohi[i % d].0) / (lohi[i % d].1 - lohi[i % d].0)).collect();
    let c = conductance(&y, d, &s.society, &p);
    let off = c.chunks(m).zip(take(m)).map(|(r, t)| (r.iter().sum::<f64>() - t).abs() / t.max(1e-6)).fold(0.0, f64::max);
    let top = c.iter().copied().fold(0.0, f64::max) - take(1)[0];
    assert!(off < 1e-9 && top.abs() < 1e-9, "{off} {top}");
    let k = take(1)[0] as usize;
    let eig = s.eigenvalues.iter().zip(take(60)).map(|(a, b)| (a - b).abs()).fold(0.0, f64::max);
    let _before = take(n);
    let theirs: Vec<usize> = take(n).iter().map(|&l| l as usize).collect();
    let r = ari(&s.labels, &theirs);
    println!("{name}: {n} x {d} in {secs:.1} s, {m} communities, eigenvalues within {eig:.1e}, cut into {} (theirs {k}), joined to {} (theirs {}), agreement {r:.4}", s.before_joining, s.clusters, theirs.iter().max().unwrap());
    assert!(eig < 1e-8);
    assert_eq!(s.before_joining, k);
    r
}

#[test]
fn every_stage_is_the_packages() {
    assert!(compare("fixture", include_str!("reference_samspectral.txt")) > 0.99);
}

#[test]
fn real_cells_when_given() {
    let Ok(dir) = std::env::var("SAMSPECTRAL_REF") else { return };
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        compare(&p.file_stem().unwrap().to_string_lossy(), &std::fs::read_to_string(&p).unwrap());
    }
}
