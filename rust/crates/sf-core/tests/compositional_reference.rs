//! Parity of `sf_core::compositional` with independent numpy/scipy oracles written straight from the formulas.
//! `reference_compositional.txt` is written by `rust/tools/gen_compositional_reference.py`.
//!
//! Exact parts (statistics, transforms, distances, fitted alphas) are compared to tight tolerances. Permutation
//! p-values cannot match across random number generators, so they are only checked for sanity: small on the
//! data sets with a real group shift (as small as the number of distinct labellings allows).

use sf_core::compositional::*;

fn nums(s: &str) -> Vec<f64> {
    s.split_whitespace().map(|t| t.parse().unwrap_or_else(|_| panic!("bad number {t:?}"))).collect()
}

fn rows(s: &str) -> Vec<Vec<f64>> {
    s.split('|').map(nums).collect()
}

fn counts(s: &str) -> Vec<Vec<u64>> {
    s.split('|').map(|r| r.split_whitespace().map(|t| t.parse().unwrap()).collect()).collect()
}

fn labels(s: &str) -> Vec<usize> {
    s.split_whitespace().map(|t| t.parse().unwrap()).collect()
}

fn rel(a: f64, b: f64) -> f64 {
    (a - b).abs() / b.abs().max(1e-300)
}

fn max_abs(a: &[f64], b: &[f64]) -> f64 {
    assert_eq!(a.len(), b.len());
    a.iter().zip(b).map(|(x, y)| (x - y).abs()).fold(0.0, f64::max)
}

/// Permutations on both sides (numpy uses the same count).
const PERMS: usize = 9999;

/// Two Monte-Carlo permutation p-values of the same test, from different random number generators, differ by
/// sampling error only: SE of the difference = sqrt(2 p (1 - p) / B). Allow 5 SE plus a little for p near 0.
#[derive(Default)]
struct MonteCarlo {
    n: usize,
    worst_gap: f64,
    worst_z: f64,
}

impl MonteCarlo {
    fn check(&mut self, tag: &str, what: &str, ours: f64, theirs: &str) {
        let theirs: f64 = theirs.trim().parse().unwrap();
        let p = 0.5 * (ours + theirs);
        let se = (2.0 * p * (1.0 - p) / PERMS as f64).sqrt();
        let gap = (ours - theirs).abs();
        assert!(gap <= 5.0 * se + 1e-3, "{tag}: {what} permutation p {ours} vs numpy {theirs} (SE {se:.4})");
        self.n += 1;
        self.worst_gap = self.worst_gap.max(gap);
        self.worst_z = self.worst_z.max(gap / se.max(1e-12));
    }
}

#[derive(Default)]
struct Worst(std::collections::BTreeMap<&'static str, f64>);

impl Worst {
    fn note(&mut self, what: &'static str, err: f64) {
        let e = self.0.entry(what).or_insert(0.0);
        *e = e.max(err);
    }
}

#[test]
fn compositional_methods_reproduce_the_numpy_oracles() {
    let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/reference_compositional.txt")).expect("reference_compositional.txt (run rust/tools/gen_compositional_reference.py)");
    let mut worst = Worst::default();
    let mut seen = std::collections::BTreeMap::<String, usize>::new();
    let mut mc = MonteCarlo::default();
    let mut seps = 0;
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let parts: Vec<&str> = line.split(';').collect();
        let head: Vec<&str> = parts[0].split_whitespace().collect();
        let tag = head[1];
        *seen.entry(head[0].to_string()).or_default() += 1;
        match head[0] {
            "zero" => {
                let fraction: f64 = head[2].parse().unwrap();
                let dl = if head[3] == "none" { None } else { Some(head[3].parse::<f64>().unwrap()) };
                let input = rows(parts[1]);
                let r = replace_zeros(&input, &ZeroHandling::Multiplicative { fraction, detection_limit: dl }).unwrap();
                let want = rows(parts[2]);
                for (a, b) in r.data.iter().zip(&want) {
                    let e = max_abs(a, b);
                    assert!(e < 1e-15, "{tag}: replacement off by {e}");
                    worst.note("zero replacement (abs)", e);
                }
                assert_eq!(r.zeros_replaced, parts[3].trim().parse::<usize>().unwrap(), "{tag}: zero count");
            }
            "pseudo" => {
                let c: f64 = head[2].parse().unwrap();
                let r = replace_zeros(&rows(parts[1]), &ZeroHandling::PseudoCount(c)).unwrap();
                for (a, b) in r.data.iter().zip(&rows(parts[2])) {
                    let e = max_abs(a, b);
                    assert!(e < 1e-15, "{tag}: pseudo-count off by {e}");
                    worst.note("pseudo-count (abs)", e);
                }
            }
            "tr" => {
                let reference: usize = head[2].parse().unwrap();
                let (x, y) = (nums(parts[1]), nums(parts[2]));
                let e_clr = max_abs(&clr(&x).unwrap(), &nums(parts[3]));
                let e_ilr = max_abs(&ilr(&x).unwrap(), &nums(parts[4]));
                let e_alr = max_abs(&alr(&x, reference).unwrap(), &nums(parts[5]));
                let e_d = rel(aitchison_distance(&x, &y).unwrap(), parts[6].trim().parse().unwrap());
                let e_inv = max_abs(&ilr_inv(&ilr(&x).unwrap()), &x).max(max_abs(&alr_inv(&alr(&x, reference).unwrap(), reference).unwrap(), &x)).max(max_abs(&clr_inv(&clr(&x).unwrap()), &x));
                assert!(e_clr < 1e-12 && e_ilr < 1e-12 && e_alr < 1e-12 && e_d < 1e-12 && e_inv < 1e-14, "{tag}: clr {e_clr} ilr {e_ilr} alr {e_alr} dist {e_d} inverse {e_inv}");
                worst.note("CLR (abs)", e_clr);
                worst.note("ILR pivot (abs)", e_ilr);
                worst.note("ALR (abs)", e_alr);
                worst.note("Aitchison distance (rel)", e_d);
                worst.note("inverse round trip (abs)", e_inv);
            }
            "permanova" => {
                let (want_f, want_r2): (f64, f64) = (head[3].parse().unwrap(), head[4].parse().unwrap());
                let (x, g) = (rows(parts[1]), labels(parts[2]));
                let r = permanova_aitchison(&x, &g, None, PERMS, 7).unwrap();
                mc.check(tag, "PERMANOVA", r.p, parts[3]);
                assert!(rel(r.pseudo_f, want_f) < 1e-10 && rel(r.r2, want_r2) < 1e-10, "{tag}: F {} R2 {} vs {want_f} {want_r2}", r.pseudo_f, r.r2);
                worst.note("PERMANOVA pseudo-F (rel)", rel(r.pseudo_f, want_f));
                worst.note("PERMANOVA R2 (rel)", rel(r.r2, want_r2));
                if head[2] == "sep" {
                    // as small as the labellings allow (3 vs 3 has only 10 distinct splits, 4 vs 4 has 35); the
                    // 12-sample set has one population shifted 3-fold against Dirichlet noise and is only
                    // moderately separated (numpy's own permutation p is 0.02 there)
                    let bound = match x.len() { 6 => 0.21, 8 | 12 => 0.05, _ => 0.01 };
                    assert!(r.p <= bound, "{tag}: a real shift gave PERMANOVA p {}", r.p);
                    seps += 1;
                } else {
                    assert!(r.p > 0.05, "{tag}: no shift, yet PERMANOVA p {}", r.p);
                }
            }
            "permanova_d" => {
                let (want_f, want_r2): (f64, f64) = (head[3].parse().unwrap(), head[4].parse().unwrap());
                let (d, g) = (rows(parts[1]).concat(), labels(parts[2]));
                let r = permanova(&d, g.len(), &g, None, 0, 0).unwrap();
                assert!(rel(r.pseudo_f, want_f) < 1e-10 && rel(r.r2, want_r2) < 1e-10, "{tag} Bray-Curtis: F {} R2 {}", r.pseudo_f, r.r2);
                worst.note("PERMANOVA pseudo-F, Bray-Curtis (rel)", rel(r.pseudo_f, want_f));
            }
            "permdisp" => {
                let (want_f, want_p): (f64, f64) = (head[3].parse().unwrap(), head[4].parse().unwrap());
                let (d, g, want_z) = (rows(parts[1]).concat(), labels(parts[2]), nums(parts[3]));
                let r = permdisp(&d, g.len(), &g, None, PERMS, 3).unwrap();
                mc.check(tag, "PERMDISP", r.p_permutation, parts[4]);
                let ez = max_abs(&r.distances, &want_z);
                assert!(ez < 1e-10, "{tag} {}: centroid distances off by {ez}", head[2]);
                assert!(rel(r.f, want_f) < 1e-9 && rel(r.p_parametric, want_p) < 1e-8, "{tag} {}: F {} p {} vs {want_f} {want_p}", head[2], r.f, r.p_parametric);
                worst.note(if head[2] == "aitchison" { "PERMDISP distances, Aitchison (abs)" } else { "PERMDISP distances, Bray-Curtis (abs)" }, ez);
                worst.note("PERMDISP F (rel)", rel(r.f, want_f));
            }
            "kdc" => {
                let want: f64 = head[3].parse().unwrap();
                let kernel = if head[2] == "aitchison" { CompositionKernel::Aitchison } else { CompositionKernel::Gaussian };
                let (x, g) = (rows(parts[1]), labels(parts[2]));
                let r = kernel_test(&x, &g, kernel, None, PERMS, 5).unwrap();
                mc.check(tag, "CODAK", r.p, parts[3]);
                assert!(rel(r.statistic, want) < 1e-10, "{tag} {}: {} vs {want}", head[2], r.statistic);
                worst.note(if head[2] == "aitchison" { "CODAK statistic, Aitchison kernel (rel)" } else { "CODAK statistic, Gaussian kernel (rel)" }, rel(r.statistic, want));
            }
            "clrtest" => {
                let (x, g, want) = (rows(parts[1]), labels(parts[2]), rows(parts[3]));
                let r = clr_tests(&x, &g, 0.95).unwrap();
                for (t, w) in r.iter().zip(&want) {
                    if let Some(est) = t.estimate {
                        let (lo, hi) = t.ci.unwrap();
                        let e = max_abs(&[est, lo, hi], &w[..3]);
                        assert!(e < 1e-12, "{tag} part {}: estimate/CI off by {e}", t.part);
                        worst.note("CLR test estimate and CI (abs)", e);
                    }
                    assert!(rel(t.statistic, w[3]) < 1e-10 && rel(t.p, w[4]) < 1e-8, "{tag} part {}: stat {} p {} vs {} {}", t.part, t.statistic, t.p, w[3], w[4]);
                    worst.note("CLR test p (rel)", rel(t.p, w[4]));
                }
            }
            "dm" => {
                let want_ll: f64 = head[2].parse().unwrap();
                let (c, want_a) = (counts(parts[1]), nums(parts[2]));
                let f = dm_fit(&c).unwrap();
                assert!(f.converged, "{tag}: did not converge in {} iterations", f.iterations);
                let ea = f.alpha.iter().zip(&want_a).map(|(a, b)| rel(*a, *b)).fold(0.0, f64::max);
                assert!(ea < 1e-6, "{tag}: alpha {:?} vs {want_a:?}", f.alpha);
                assert!(rel(f.log_likelihood, want_ll) < 1e-10, "{tag}: log-likelihood {} vs {want_ll}", f.log_likelihood);
                let at_oracle = dm_log_likelihood(&c, &want_a).unwrap();
                // ln Gamma of ~5e4 events is ~5e5, so 1e-15 relative per term is the floor
                assert!(rel(at_oracle, want_ll) < 1e-11, "{tag}: log-likelihood at the oracle's alpha {at_oracle} vs {want_ll}");
                worst.note("DM alpha (rel)", ea);
                worst.note("DM log-likelihood (rel)", rel(f.log_likelihood, want_ll));
            }
            "dmlrt" => {
                let (want_s, want_df, want_p): (f64, f64, f64) = (head[2].parse().unwrap(), head[3].parse().unwrap(), head[4].parse().unwrap());
                let (c, g) = (counts(parts[1]), labels(parts[2]));
                let t = dm_lrt(&c, &g).unwrap();
                assert!((t.statistic - want_s).abs() < 1e-6 && t.df == want_df, "{tag}: LRT {} df {} vs {want_s} {want_df}", t.statistic, t.df);
                assert!((t.p - want_p).abs() < 1e-7 + 1e-6 * want_p, "{tag}: p {} vs {want_p}", t.p);
                worst.note("DM LRT statistic (abs)", (t.statistic - want_s).abs());
            }
            other => panic!("unknown case kind {other}"),
        }
    }
    eprintln!("cases: {seen:?}");
    eprintln!("  permutation p vs numpy's own permutation p: {} compared, largest gap {:.4} = {:.2} Monte-Carlo SE", mc.n, mc.worst_gap, mc.worst_z);
    assert!(mc.n >= 35 && seps >= 5);
    for (what, e) in &worst.0 {
        eprintln!("  max error {what}: {e:.3e}");
    }
    for (kind, min) in [("zero", 6), ("pseudo", 3), ("tr", 12), ("permanova", 7), ("permanova_d", 7), ("permdisp", 14), ("kdc", 14), ("clrtest", 7), ("dm", 8), ("dmlrt", 7)] {
        assert!(seen.get(kind).copied().unwrap_or(0) >= min, "too few {kind} cases: {seen:?}");
    }
}
