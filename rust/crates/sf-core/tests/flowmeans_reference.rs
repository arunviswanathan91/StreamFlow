//! flowMeans against the authors' own program, Bioconductor flowMeans 1.75.0 with OrthagonalResiduals = FALSE: the modes it
//! counted, and from its k-means clusters the distance of every merge and the final clusters
//! (test-scores-2026-12-29/flowmeans/fm_ref.R).
use sf_core::flowmeans::{merge, modes};

#[test]
fn modes_merges_and_clusters_are_the_programs() {
    let text = include_str!("reference_flowmeans.txt");
    let mut lines = text.lines().map(|l| l.split_whitespace().skip(1).map(|v| v.parse::<f64>().unwrap()).collect::<Vec<_>>());
    let mut cases = 0;
    while let Some(head) = lines.next() {
        let (n, d, start, k) = (head[0] as usize, head[1] as usize, head[2] as usize, head[3] as usize);
        let mut next = || lines.next().unwrap();
        let (counted, distances) = (next(), next());
        let (first, last, x): (Vec<usize>, Vec<f64>, Vec<f64>) = (next().iter().map(|&v| v as usize).collect(), next(), next());
        for j in 0..d {
            assert_eq!(modes(&(0..n).map(|i| x[i * d + j]).collect::<Vec<_>>()) as f64, counted[j], "case {cases}, marker {j}");
        }
        let f = merge(&x, n, d, &first, start, None).unwrap();
        assert_eq!((f.k, f.merged_at.len()), (k, start - 1), "case {cases}");
        for (ours, theirs) in f.merged_at.iter().zip(&distances) {
            assert!((ours / theirs - 1.0).abs() < 1e-9, "case {cases}: {ours} {theirs}");
        }
        for i in 0..n {
            for j in 0..i {
                assert_eq!(f.labels[i] == f.labels[j], last[i] == last[j], "case {cases}, events {i} and {j}");
            }
        }
        cases += 1;
    }
    assert_eq!(cases, 5);
}
