//! HDBSCAN* and Leiden against the Python oracles (`rust/tools/gen_cluster2_reference.py`):
//! scikit-learn's HDBSCAN (labels identical up to renaming, noise identical, probabilities and GLOSH scores to
//! 1e-9) and leidenalg / igraph (our Leiden reaches at least 99.5 % of leidenalg's best modularity / CPM, every
//! community is connected, the planted partition is recovered, and our quality function agrees with igraph's
//! modularity to 1e-12).

use sf_core::cluster::adjusted_rand_index;
use sf_core::graphcluster::{jaccard_graph, knn, louvain, Graph};
use sf_core::hdbscan::{hdbscan, HdbscanParams, Selection};
use sf_core::leiden::{communities_connected, leiden_graph, quality_of, Quality};
use std::collections::HashMap;

struct HRun {
    mcs: usize,
    ms: usize,
    method: String,
    eps: f64,
    single: bool,
    core: Vec<f64>,
    lab: Vec<i64>,
    prob: Vec<f64>,
    prob_sklearn_differs: Vec<usize>,
    glosh: Vec<f64>,
    default: Vec<i64>,
}

struct HData {
    name: String,
    n: usize,
    d: usize,
    x: Vec<f64>,
    runs: Vec<HRun>,
}

struct LRun {
    kind: String,
    gamma: f64,
    q: f64,
    memb: Vec<u32>,
}

struct GRef {
    name: String,
    n: usize,
    n_edges: usize,
    total_w: f64,
    edges: Vec<(usize, usize, f64)>,
    truth: Option<Vec<usize>>,
    runs: Vec<LRun>,
}

struct Ref {
    data: Vec<HData>,
    cells: Vec<f64>,
    cells_d: usize,
    graphs: Vec<GRef>,
}

fn nums<T: std::str::FromStr>(t: &[&str]) -> Vec<T>
where
    T::Err: std::fmt::Debug,
{
    t.iter().map(|v| v.parse().unwrap()).collect()
}

fn load() -> Ref {
    let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/reference_cluster2.txt")).expect("run rust/tools/gen_cluster2_reference.py");
    let mut r = Ref { data: vec![], cells: vec![], cells_d: 0, graphs: vec![] };
    for l in text.lines() {
        let t: Vec<&str> = l.split_whitespace().collect();
        let Some(&tag) = t.first() else { continue };
        match tag {
            "hdata" => r.data.push(HData { name: t[1].into(), n: t[2].parse().unwrap(), d: t[3].parse().unwrap(), x: vec![], runs: vec![] }),
            "x" => r.data.last_mut().unwrap().x.extend(nums::<f64>(&t[1..])),
            "hrun" => r.data.last_mut().unwrap().runs.push(HRun {
                mcs: t[2].parse().unwrap(),
                ms: t[3].parse().unwrap(),
                method: t[4].into(),
                eps: t[5].parse().unwrap(),
                single: t[6] == "1",
                core: vec![],
                lab: vec![],
                prob: vec![],
                prob_sklearn_differs: vec![],
                glosh: vec![],
                default: vec![],
            }),
            "hcore" | "hlab" | "hprob" | "hprob_sklearn_differs" | "hglosh" | "hdefault" => {
                let h = r.data.last_mut().unwrap().runs.last_mut().unwrap();
                match tag {
                    "hcore" => h.core = nums(&t[1..]),
                    "hlab" => h.lab = nums(&t[1..]),
                    "hprob" => h.prob = nums(&t[1..]),
                    "hprob_sklearn_differs" => h.prob_sklearn_differs = nums(&t[1..]),
                    "hglosh" => h.glosh = nums(&t[1..]),
                    _ => h.default = nums(&t[1..]),
                }
            }
            "cells" => r.cells_d = t[2].parse().unwrap(),
            "z" => r.cells.extend(nums::<f64>(&t[1..])),
            "graph" => r.graphs.push(GRef {
                name: t[1].into(),
                n: t[2].parse().unwrap(),
                n_edges: t[3].parse().unwrap(),
                total_w: t[4].parse().unwrap(),
                edges: vec![],
                truth: None,
                runs: vec![],
            }),
            "ge" => r.graphs.last_mut().unwrap().edges.push((t[1].parse().unwrap(), t[2].parse().unwrap(), t[3].parse().unwrap())),
            "truth" => r.graphs.last_mut().unwrap().truth = Some(nums(&t[1..])),
            "lrun" => r.graphs.last_mut().unwrap().runs.push(LRun { kind: t[2].into(), gamma: t[3].parse().unwrap(), q: t[4].parse().unwrap(), memb: vec![] }),
            "lmemb" => r.graphs.last_mut().unwrap().runs.last_mut().unwrap().memb = nums(&t[1..]),
            _ => {}
        }
    }
    r
}

/// Points assigned differently under the best one-to-one matching of label ids (noise = -1 matched to itself).
fn mismatches(a: &[i64], b: &[i64]) -> usize {
    let mut count: HashMap<(i64, i64), usize> = HashMap::new();
    for (&x, &y) in a.iter().zip(b) {
        *count.entry((x, y)).or_default() += 1;
    }
    let mut pairs: Vec<((i64, i64), usize)> = count.into_iter().collect();
    pairs.sort_by(|p, q| q.1.cmp(&p.1).then(p.0.cmp(&q.0)));
    let (mut used_a, mut used_b) = (HashMap::new(), HashMap::new());
    let mut kept = 0;
    for ((x, y), c) in pairs {
        if (x == -1) != (y == -1) {
            continue;
        }
        if !used_a.contains_key(&x) && !used_b.contains_key(&y) {
            used_a.insert(x, y);
            used_b.insert(y, x);
            kept += c;
        }
    }
    a.len() - kept
}

#[test]
fn hdbscan_matches_scikit_learn() {
    let r = load();
    let (mut runs, mut worst_core, mut worst_prob, mut worst_glosh, mut identical_ids) = (0, 0.0f64, 0.0f64, 0.0f64, 0);
    let (mut default_mismatch, mut points) = (0usize, 0usize);
    for data in &r.data {
        for h in &data.runs {
            let params = HdbscanParams {
                min_cluster_size: h.mcs,
                min_samples: Some(h.ms),
                selection: if h.method == "leaf" { Selection::Leaf } else { Selection::ExcessOfMass },
                cluster_selection_epsilon: h.eps,
                allow_single_cluster: h.single,
            };
            let what = format!("{} mcs={} ms={} {} eps={} single={}", data.name, h.mcs, h.ms, h.method, h.eps, h.single);
            let ours = hdbscan(&data.x, data.n, data.d, &params).unwrap();
            let core_err = ours.core_distances.iter().zip(&h.core).map(|(a, b)| (a - b).abs()).fold(0.0, f64::max);
            worst_core = worst_core.max(core_err);
            assert!(core_err < 1e-12, "{what}: core distances differ by {core_err:e}");

            let lab: Vec<i64> = ours.labels.iter().map(|l| l.map_or(-1, |v| v as i64)).collect();
            // noise exactly, clusters up to a one-to-one renaming
            let mut fwd: HashMap<i64, i64> = HashMap::new();
            let mut back: HashMap<i64, i64> = HashMap::new();
            for (i, (&a, &b)) in lab.iter().zip(&h.lab).enumerate() {
                assert_eq!(a == -1, b == -1, "{what}: point {i} is noise in one result only (ours {a}, sklearn {b})");
                assert_eq!(*fwd.entry(a).or_insert(b), b, "{what}: our cluster {a} maps to two sklearn clusters (point {i})");
                assert_eq!(*back.entry(b).or_insert(a), a, "{what}: sklearn cluster {b} maps to two of ours (point {i})");
            }
            assert_eq!(ours.n_clusters as i64, h.lab.iter().max().unwrap() + 1, "{what}");
            identical_ids += (lab == h.lab) as usize;

            let skip: std::collections::HashSet<usize> = h.prob_sklearn_differs.iter().copied().collect();
            for i in 0..data.n {
                let pe = (ours.probabilities[i] - h.prob[i]).abs();
                worst_prob = worst_prob.max(pe);
                assert!(pe < 1e-9, "{what}: probability of point {i}: ours {} vs {} (sklearn's own value differs: {})", ours.probabilities[i], h.prob[i], skip.contains(&i));
                let ge = (ours.outlier_scores[i] - h.glosh[i]).abs();
                worst_glosh = worst_glosh.max(ge);
                assert!(ge < 1e-9, "{what}: GLOSH of point {i}: ours {} vs {}", ours.outlier_scores[i], h.glosh[i]);
            }
            // plain HDBSCAN().fit orders tied MST edges arbitrarily; report how far that moves it
            let dm = mismatches(&lab, &h.default);
            default_mismatch += dm;
            points += data.n;
            eprintln!(
                "{what}: {} clusters, {} noise; sklearn's probabilities differ from the true-maximum definition on {} points; plain sklearn fit (unstable tie order) assigns {dm} points differently",
                ours.n_clusters,
                lab.iter().filter(|&&l| l < 0).count(),
                skip.len()
            );
            assert!(dm * 20 <= data.n, "{what}: {dm} of {} points differ from plain sklearn even allowing for tie order", data.n);
            runs += 1;
        }
    }
    eprintln!(
        "HDBSCAN: {runs} runs all equal to sklearn (stable tie order) up to renaming ({identical_ids} with identical ids); worst core {worst_core:e}, probability {worst_prob:e}, GLOSH {worst_glosh:e}; \
         against plain sklearn fit {default_mismatch} of {points} point-assignments differ ({:.3} %)",
        100.0 * default_mismatch as f64 / points as f64
    );
    assert!(runs >= 15);
}

fn build_graph(r: &Ref, g: &GRef) -> Graph {
    match g.name.as_str() {
        "jaccard_cells" => jaccard_graph(&knn(&r.cells, g.n, r.cells_d, 30).unwrap(), g.n, 30),
        "jaccard_B3d" => {
            let b = r.data.iter().find(|d| d.name == "B3d").unwrap();
            jaccard_graph(&knn(&b.x, b.n, b.d, 15).unwrap(), b.n, 15)
        }
        _ => Graph::from_edges(g.n, g.edges.iter().copied()),
    }
}

#[test]
fn leiden_matches_leidenalg() {
    let r = load();
    let mut checked = 0;
    for gr in &r.graphs {
        let g = build_graph(&r, gr);
        let total: f64 = g.adj.iter().enumerate().flat_map(|(i, a)| a.iter().filter(move |e| e.0 as usize > i).map(|e| e.1)).sum();
        assert_eq!(g.n_edges(), gr.n_edges, "{}: edge count", gr.name);
        assert!((total - gr.total_w).abs() <= 1e-9 * gr.total_w, "{}: total weight {total} vs {}", gr.name, gr.total_w);
        for run in &gr.runs {
            let quality = if run.kind == "mod" { Quality::Modularity { resolution: run.gamma } } else { Quality::Cpm { resolution: run.gamma } };
            let what = format!("{} {} gamma={}", gr.name, run.kind, run.gamma);
            // our quality function on leidenalg's partition = igraph's modularity (or the paper's CPM)
            let theirs = quality_of(&g, &run.memb, quality).unwrap();
            let qerr = (theirs - run.q).abs();
            assert!(qerr <= 1e-12 * run.q.abs().max(1.0), "{what}: quality of leidenalg's partition: ours {theirs} vs reference {}", run.q);
            assert!(communities_connected(&g, &run.memb), "{what}: leidenalg's own partition is disconnected?");
            let t0 = std::time::Instant::now();
            let all: Vec<_> = (0..10u64).map(|s| leiden_graph(&g, quality, s, None).unwrap()).collect();
            let secs = t0.elapsed().as_secs_f64() / 10.0;
            for res in &all {
                assert!(communities_connected(&g, &res.labels), "{what}: a disconnected community");
                let again = quality_of(&g, &res.labels, quality).unwrap();
                assert!((again - res.quality).abs() <= 1e-9 * res.quality.abs().max(1.0), "{what}: reported quality is not the partition's");
            }
            let best = all.iter().max_by(|a, b| a.quality.partial_cmp(&b.quality).unwrap()).unwrap();
            let worst = all.iter().map(|x| x.quality).fold(f64::INFINITY, f64::min);
            let ratio = best.quality / run.q;
            let mut extra = String::new();
            if run.kind == "mod" && run.gamma == 1.0 {
                let lv = (0..10).map(|s| louvain(&g, s).1).fold(f64::MIN, f64::max);
                extra = format!(", Louvain best {lv:.6}");
            }
            if let Some(truth) = &gr.truth {
                let ari = adjusted_rand_index(&best.labels.iter().map(|&c| c as usize).collect::<Vec<_>>(), truth);
                extra += &format!(", ARI vs planted {ari:.4}");
                assert!(ari >= 0.99, "{what}: ARI {ari} against the planted partition");
            }
            eprintln!(
                "{what}: leidenalg best {:.6} | ours best {:.6} (ratio {ratio:.5}), worst seed {worst:.6}, {} communities, {} iterations, {:.1} ms/run{extra}; quality-function error {qerr:e}",
                run.q,
                best.quality,
                best.n_communities,
                best.iterations,
                secs * 1e3
            );
            assert!(ratio >= 0.995, "{what}: ours {} < 0.995 x leidenalg {}", best.quality, run.q);
            checked += 1;
        }
    }
    assert!(checked >= 10);
}
