//! Parity of `sf_core::cluster_combat` with `rust/tools/gen_cluster_combat_reference.py`: per-batch z-score and rank
//! normalisation (NumPy, scipy.stats.rankdata) and ComBat inside given groups with the cap (NumPy lstsq + SciPy
//! brentq oracle), including groups left unchanged.

use sf_core::cluster_combat::*;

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
fn cluster_combat_matches_the_numpy_scipy_oracle() {
    let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/reference_cluster_combat.txt"))
        .expect("reference_cluster_combat.txt (run rust/tools/gen_cluster_combat_reference.py)");
    let (mut cases, mut worst) = (0, 0.0f64);
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let parts: Vec<&str> = line.split(" ; ").collect();
        let h: Vec<&str> = parts[0].split_whitespace().collect();
        match h[0] {
            "groups" => {
                let (n, d, min_cells, use_cond): (usize, usize, usize, bool) = (h[2].parse().unwrap(), h[3].parse().unwrap(), h[4].parse().unwrap(), h[5] == "1");
                let (x, b, c, t, want, unchanged) = (nums(parts[1]), ints(parts[2]), ints(parts[3]), ints(parts[4]), nums(parts[5]), parts[6].trim().parse::<usize>().unwrap());
                let opt = ClusterCombatOptions { min_cells, ..Default::default() };
                let res = combat_within_groups(&x, n, d, &b, use_cond.then_some(c.as_slice()), &t, &opt).unwrap();
                let diff = rel_diff(&res.corrected, &want);
                assert!(diff < 1e-9, "{}: corrected values differ by {diff:e}", h[1]);
                assert_eq!(res.unchanged_cells, unchanged, "{}: cells left unchanged", h[1]);
                eprintln!("{}: largest relative difference {diff:.2e}, {} cells unchanged, {} values capped", h[1], res.unchanged_cells, res.capped_values);
                worst = worst.max(diff);
            }
            "normalise" => {
                let (n, d): (usize, usize) = (h[2].parse().unwrap(), h[3].parse().unwrap());
                let (x, b, z, r) = (nums(parts[1]), ints(parts[2]), nums(parts[3]), nums(parts[4]));
                let dz = rel_diff(&normalise_per_batch(&x, n, d, &b, Normalisation::ZScore).unwrap(), &z);
                let dr = rel_diff(&normalise_per_batch(&x, n, d, &b, Normalisation::Rank).unwrap(), &r);
                assert!(dz < 1e-12 && dr < 1e-15, "z-score {dz:e}, rank {dr:e}");
                worst = worst.max(dz).max(dr);
            }
            other => panic!("unknown case {other}"),
        }
        cases += 1;
    }
    eprintln!("checked {cases} cases; largest relative difference {worst:.2e}");
    assert_eq!(cases, 4);
}
