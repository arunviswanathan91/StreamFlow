//! PaCMAP and LocalMAP on two 3-D manifolds from scikit-learn (`rust/tools/gen_pacmap_fixture.py`): the
//! S-curve and the swiss roll. A good map keeps each point's neighbours (trustworthiness) and lays the sheet out
//! in order along its long direction `t` (rank correlation of `t` with the map's main axis). UMAP is run on the
//! same data for comparison.

use sf_core::embedmetrics::{map_quality, trustworthiness};
use sf_core::pacmap::{pacmap, PacmapParams};
use sf_core::umap::{umap, UmapParams};

fn load() -> Vec<(String, Vec<f64>, Vec<f64>)> {
    let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/reference_pacmap.txt")).expect("run rust/tools/gen_pacmap_fixture.py");
    let mut out: Vec<(String, Vec<f64>, Vec<f64>)> = Vec::new();
    for l in text.lines() {
        let t: Vec<&str> = l.split_whitespace().collect();
        match t[0] {
            "p" => {
                let last = out.last_mut().unwrap();
                last.1.extend(t[1..4].iter().map(|v| v.parse::<f64>().unwrap()));
                last.2.push(t[4].parse().unwrap());
            }
            name => out.push((name.to_string(), Vec::new(), Vec::new())),
        }
    }
    out
}

fn ranks(v: &[f64]) -> Vec<f64> {
    let mut idx: Vec<usize> = (0..v.len()).collect();
    idx.sort_by(|&a, &b| v[a].total_cmp(&v[b]));
    let mut r = vec![0.0; v.len()];
    for (k, &i) in idx.iter().enumerate() {
        r[i] = k as f64;
    }
    r
}

/// |Spearman correlation| between `t` and the coordinate along the map's first principal axis.
fn order_along_main_axis(y: &[f64], t: &[f64]) -> f64 {
    let n = t.len();
    let m = [(0..n).map(|i| y[2 * i]).sum::<f64>() / n as f64, (0..n).map(|i| y[2 * i + 1]).sum::<f64>() / n as f64];
    let (mut sxx, mut sxy, mut syy) = (0.0, 0.0, 0.0);
    for i in 0..n {
        let (a, b) = (y[2 * i] - m[0], y[2 * i + 1] - m[1]);
        sxx += a * a;
        sxy += a * b;
        syy += b * b;
    }
    let th = 0.5 * (2.0 * sxy).atan2(sxx - syy);
    let proj: Vec<f64> = (0..n).map(|i| (y[2 * i] - m[0]) * th.cos() + (y[2 * i + 1] - m[1]) * th.sin()).collect();
    sf_core::stats::correlation(&ranks(&proj), &ranks(t)).abs()
}

#[test]
fn pacmap_keeps_neighbourhoods_on_the_s_curve_and_swiss_roll() {
    for (name, x, t) in load() {
        let n = t.len();
        let mut rows = Vec::new();
        for (label, y) in [
            ("PaCMAP", pacmap(&x, n, 3, &PacmapParams::default()).unwrap()),
            ("LocalMAP", pacmap(&x, n, 3, &PacmapParams::localmap()).unwrap()),
            ("UMAP", umap(&x, n, 3, &UmapParams::default()).unwrap()),
        ] {
            let q = map_quality(&x, 3, &y, n, None, 1).unwrap();
            let t12 = trustworthiness(&x, 3, &y, 2, n, 12).unwrap();
            let ord = order_along_main_axis(&y, &t);
            eprintln!("{name} {label}: trustworthiness(15, sampled) {:.4}, trustworthiness(12, exact) {t12:.4}, continuity {:.4}, |rho(t, main axis)| {ord:.3}", q.trustworthiness, q.continuity);
            rows.push((label, q.trustworthiness, t12, ord));
        }
        for &(label, tq, t12, ord) in &rows {
            if label == "UMAP" {
                continue;
            }
            assert!(tq >= 0.9 && t12 >= 0.9, "{name} {label}: trustworthiness {tq} / {t12}");
            if name == "scurve" {
                // the S-curve is a sheet that one 2-D map can lay flat: its long direction must come out in order
                assert!(ord >= 0.9, "{name} {label}: order along the sheet {ord}");
            }
        }
    }
}
