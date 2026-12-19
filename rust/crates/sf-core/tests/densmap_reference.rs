//! Rust densMAP against umap-learn's (`rust/tools/gen_densmap_reference.py`): the data's local radii are
//! deterministic given the neighbours and are pinned point for point; the layout is stochastic, so it is judged
//! by how well the map's local radii follow the data's (the quantity densMAP optimises), next to umap-learn's
//! densMAP and plain UMAP on the same data.

use sf_core::embedmetrics::trustworthiness;
use sf_core::stats::correlation;
use sf_core::umap::{fuzzy_graph, log_local_radii, umap_with_radii, UmapParams};

struct Ref {
    n: usize,
    d: usize,
    x: Vec<f64>,
    ro: Vec<f64>,
    ro64: Vec<f64>,
    y_dens: Vec<f64>,
    y_plain: Vec<f64>,
    re: Vec<f64>,
    corr: f64,
    edges: Vec<(u32, u32, f64)>,
}

fn load() -> Ref {
    let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/reference_densmap.txt")).expect("run rust/tools/gen_densmap_reference.py");
    let mut r = Ref { n: 0, d: 0, x: vec![], ro: vec![], ro64: vec![], y_dens: vec![], y_plain: vec![], re: vec![], corr: 0.0, edges: vec![] };
    for l in text.lines() {
        let t: Vec<&str> = l.split_whitespace().collect();
        let f = |k: usize| t[k].parse::<f64>().unwrap();
        match t[0] {
            "densmap" => {
                r.n = t[1].parse().unwrap();
                r.d = t[2].parse().unwrap();
                r.corr = f(3);
            }
            "x" => {
                let d = r.d;
                r.x.extend((1..=d).map(f));
                r.ro.push(f(d + 1));
                r.ro64.push(f(d + 2));
                r.y_dens.extend([f(d + 3), f(d + 4)]);
                r.y_plain.extend([f(d + 5), f(d + 6)]);
                r.re.push(f(d + 7));
            }
            "w" => r.edges.push((t[1].parse().unwrap(), t[2].parse().unwrap(), f(3))),
            _ => {}
        }
    }
    r
}

/// Log local radii of a finished map, measured the same way for every map compared here.
fn map_radii(y: &[f64], n: usize) -> Vec<f64> {
    let g = fuzzy_graph(y, n, 2, 15).unwrap();
    log_local_radii(y, 2, n, &g.edges)
}

#[test]
fn the_data_radii_match_umap_learn_point_for_point() {
    let r = load();
    let g = fuzzy_graph(&r.x, r.n, r.d, 15).unwrap();
    // umap-learn prunes edges below max / n_epochs before measuring; densMAP's default is 500 + 200 epochs
    let wmax = g.edges.iter().map(|e| e.2).fold(0.0, f64::max);
    let kept: Vec<(u32, u32, f64)> = g.edges.iter().filter(|e| e.2 >= wmax / 700.0).copied().collect();
    let ours = log_local_radii(&r.x, r.d, r.n, &kept);
    let err = |got: &[f64], want: &[f64]| got.iter().zip(want).map(|(a, b)| (a - b).abs()).fold(0.0, f64::max);
    // 1. the radius formula on umap-learn's own pruned graph: equal to umap-learn's output_dens up to its float32
    let on_their_graph = log_local_radii(&r.x, r.d, r.n, &r.edges);
    let (f64_err, f32_err) = (err(&on_their_graph, &r.ro64), err(&on_their_graph, &r.ro));
    // 2. the whole deterministic chain (our graph, our pruning, our radii)
    assert_eq!(kept.len(), r.edges.len(), "same edges survive the pruning");
    let (full_err, w_err) = (err(&ours, &r.ro), r.edges.iter().zip(&kept).map(|(a, b)| { assert_eq!((a.0, a.1), (b.0, b.1)); (a.2 - b.2).abs() }).fold(0.0, f64::max));
    eprintln!("max |d log radius|: formula on umap-learn's graph {f64_err:.2e} (float64 recomputation) / {f32_err:.2e} (umap-learn output, float32); full chain vs umap-learn {full_err:.2e} (graph weights differ by up to {w_err:.2e})");
    assert!(f64_err < 1e-9 && f32_err < 1e-6, "{f64_err:e} {f32_err:e}");
    // the graph itself agrees with umap-learn to its bisection tolerance (see umap_reference.rs), which moves a
    // log radius by about a microunit
    assert!(full_err < 2e-6, "{full_err:e}");
    // the radii a full densMAP run reports are the same numbers
    let out = umap_with_radii(&r.x, r.n, r.d, &UmapParams { n_epochs: Some(20), ..UmapParams::densmap() }).unwrap();
    let same_pruning: Vec<(u32, u32, f64)> = g.edges.iter().filter(|e| e.2 >= wmax / 20.0).copied().collect();
    assert_eq!(out.log_radius_data, log_local_radii(&r.x, r.d, r.n, &same_pruning));
}

#[test]
fn rust_densmap_preserves_local_density_as_well_as_umap_learn() {
    let r = load();
    let n = r.n;
    let dens = umap_with_radii(&r.x, n, r.d, &UmapParams::densmap()).unwrap();
    let plain = umap_with_radii(&r.x, n, r.d, &UmapParams::default()).unwrap();
    let c_ours = correlation(&dens.log_radius_data, &dens.log_radius_map);
    let c_plain = correlation(&plain.log_radius_data, &plain.log_radius_map);
    let c_ref = correlation(&r.ro, &map_radii(&r.y_dens, n));
    let c_ref_plain = correlation(&r.ro, &map_radii(&r.y_plain, n));
    eprintln!("corr(log radius data, log radius map): rust densMAP {c_ours:.4} | umap-learn densMAP {c_ref:.4} (its own rad_emb: {:.4}) | rust UMAP {c_plain:.4} | umap-learn UMAP {c_ref_plain:.4}", r.corr);
    let t = |y: &[f64]| trustworthiness(&r.x, r.d, y, 2, n, 12).unwrap();
    let (t_ours, t_ref, t_plain) = (t(&dens.embedding), t(&r.y_dens), t(&plain.embedding));
    eprintln!("trustworthiness(12): rust densMAP {t_ours:.4} | umap-learn densMAP {t_ref:.4} | rust UMAP {t_plain:.4}");
    // sanity of the reference: umap-learn's own output_dens correlation (unsquared map distances) is close to ours
    assert!((correlation(&r.ro, &r.re) - r.corr).abs() < 1e-6);
    assert!(c_ours >= c_ref - 0.05, "rust densMAP {c_ours:.4} vs umap-learn {c_ref:.4}");
    assert!(c_plain < c_ours - 0.2, "plain UMAP {c_plain:.4} should show density clearly worse than densMAP {c_ours:.4}");
    assert!(t_ours > t_ref - 0.02, "trustworthiness rust {t_ours:.4} vs umap-learn {t_ref:.4}");
    assert_eq!(dens.embedding, umap_with_radii(&r.x, n, r.d, &UmapParams::densmap()).unwrap().embedding, "same seed, same map");
}

#[test]
fn bad_densmap_settings_are_errors() {
    let r = load();
    for p in [
        UmapParams { dens_lambda: -1.0, ..Default::default() },
        UmapParams { dens_frac: 1.5, ..UmapParams::densmap() },
        UmapParams { dens_var_shift: -0.1, ..UmapParams::densmap() },
    ] {
        assert!(umap_with_radii(&r.x[..200 * r.d], 200, r.d, &p).is_err());
    }
}
