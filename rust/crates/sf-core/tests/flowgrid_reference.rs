//! The Rust FlowGrid against the original `_FlowGrid.py` (MIT, Fang et al.) on the same 5-component projection of a
//! data set with five known populations (`rust/tools/gen_flowgrid_reference.py`), for three parameter sets: the
//! original's defaults, a finer grid, and the old engine's eps 0.5. The partitions must be identical.

use sf_core::cluster::adjusted_rand_index;
use sf_core::flowgrid::{flowgrid, FlowGridParams};

#[test]
fn the_port_gives_the_original_partition_for_every_parameter_set() {
    let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/reference_flowgrid.txt")).expect("run rust/tools/gen_flowgrid_reference.py");
    let mut lines = text.lines();
    let dims: Vec<usize> = lines.next().unwrap().split_whitespace().skip(1).map(|v| v.parse().unwrap()).collect();
    let (n, d) = (dims[0], dims[1]);
    let sets: Vec<(usize, f64)> = lines.next().unwrap().split_whitespace().skip(1).map(|s| {
        let (b, e) = s.split_once(':').unwrap();
        (b.parse().unwrap(), e.parse().unwrap())
    }).collect();
    let (mut x, mut truth, mut py) = (Vec::with_capacity(n * d), Vec::new(), vec![Vec::new(); sets.len()]);
    for l in lines {
        let v: Vec<&str> = l.split_whitespace().collect();
        x.extend(v[..d].iter().map(|s| s.parse::<f64>().unwrap()));
        truth.push(v[d].parse::<usize>().unwrap());
        for (k, p) in py.iter_mut().enumerate() {
            p.push(v[d + 1 + k].parse::<i64>().unwrap());
        }
    }
    assert_eq!(truth.len(), n);
    for (k, &(bin_n, eps)) in sets.iter().enumerate() {
        let r = flowgrid(&x, n, d, &FlowGridParams { bin_n, eps, min_den_b: 3, min_den_c: 40 }).unwrap();
        // noise as one more label on both sides, so the comparison covers it
        let ours: Vec<usize> = r.labels.iter().map(|l| l.map_or(0, |c| c + 1)).collect();
        let theirs: Vec<usize> = py[k].iter().map(|&l| if l < 0 { 0 } else { l as usize }).collect();
        let py_clusters = theirs.iter().filter(|&&l| l > 0).collect::<std::collections::BTreeSet<_>>().len();
        let agree = adjusted_rand_index(&ours, &theirs);
        eprintln!("bin_n {bin_n} eps {eps}: rust {} clusters / python {py_clusters}, ARI rust vs python {agree:.6}, vs truth {:.3}", r.n_clusters, adjusted_rand_index(&ours, &truth));
        assert_eq!(r.n_clusters, py_clusters, "bin_n {bin_n} eps {eps}");
        if py_clusters > 0 {
            assert!((agree - 1.0).abs() < 1e-12, "bin_n {bin_n} eps {eps}: the same partition (ARI {agree})");
        } else {
            assert!(ours.iter().all(|&l| l == 0), "all noise on both sides");
        }
    }
}
