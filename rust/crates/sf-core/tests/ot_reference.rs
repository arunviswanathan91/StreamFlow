//! Parity of the optimal-transport engine with independent oracles: SciPy 1.18 for the 1-D distances, the exact
//! linear programme (HiGHS) for unregularised OT, and plain float64 matrix-scaling iterations written from the
//! formulas for the entropic problems. `reference_ot.txt` is written by `rust/tools/gen_ot_reference.py`.

use sf_core::ot::*;

fn nums(s: &str) -> Vec<f64> {
    s.split_whitespace().map(|t| t.parse().unwrap_or_else(|_| panic!("bad number {t:?}"))).collect()
}

fn weights(s: &str) -> Option<Vec<f64>> {
    if s.trim() == "-" { None } else { Some(nums(s)) }
}

fn rel(a: f64, b: f64) -> f64 {
    (a - b).abs() / b.abs().max(1e-300)
}

fn max_abs(a: &[f64], b: &[f64]) -> f64 {
    assert_eq!(a.len(), b.len());
    a.iter().zip(b).map(|(x, y)| (x - y).abs()).fold(0.0, f64::max)
}

#[derive(Default)]
struct Worst(std::collections::BTreeMap<&'static str, f64>);

impl Worst {
    fn see(&mut self, k: &'static str, e: f64) {
        let w = self.0.entry(k).or_insert(0.0);
        *w = w.max(e);
    }
}

#[test]
fn the_ot_engine_reproduces_every_reference_case() {
    let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/reference_ot.txt")).expect("reference_ot.txt (run rust/tools/gen_ot_reference.py)");
    let mut counts = std::collections::BTreeMap::<String, usize>::new();
    let mut worst = Worst::default();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let parts: Vec<&str> = line.split(';').collect();
        let head: Vec<&str> = parts[0].split_whitespace().collect();
        let tag = head[1];
        *counts.entry(head[0].to_string()).or_default() += 1;
        match head[0] {
            // Closed forms and exact 1-D integrals: both sides are exact up to float rounding of sums over at most
            // ~1600 terms, so 1e-9 relative is a wide margin over the ~1e-13 actually seen.
            "w1" | "wp" | "energy" => {
                let (u, uw, v, vw) = (nums(parts[1]), weights(parts[2]), nums(parts[3]), weights(parts[4]));
                let (got, want, key) = match head[0] {
                    "w1" => (wasserstein_1d(&u, uw.as_deref(), &v, vw.as_deref(), 1.0).unwrap(), head[2].parse().unwrap(), "w1 vs scipy"),
                    "wp" => {
                        let p: f64 = head[2].parse().unwrap();
                        (wasserstein_1d(&u, uw.as_deref(), &v, vw.as_deref(), p).unwrap(), head[3].parse().unwrap(), "wp vs quantile oracle")
                    }
                    _ => (energy_distance_1d(&u, uw.as_deref(), &v, vw.as_deref()).unwrap(), head[2].parse().unwrap(), "energy vs scipy"),
                };
                assert!(rel(got, want) < 1e-9, "{} {tag}: {got} vs {want}", head[0]);
                worst.see(key, rel(got, want));
            }
            // Balanced Sinkhorn against plain scaling run to a row error of 1e-15. Both converge to the same unique
            // fixed point; with tol 1e-13 the plan differs by at most ~1e-13 per entry, so 1e-10 (absolute, entries
            // are at most 1) and 1e-9 relative on cost/objective leave a margin for the slowest case (eps = 0.05).
            "sink" => {
                let (eps, want_cost, want_obj): (f64, f64, f64) = (head[2].parse().unwrap(), head[3].parse().unwrap(), head[4].parse().unwrap());
                let (a, b, c, p) = (nums(parts[1]), nums(parts[2]), nums(parts[4]), nums(parts[5]));
                let r = sinkhorn(&a, &b, &c, eps, 200_000, 1e-13).unwrap();
                assert!(r.converged, "{tag}: not converged after {} iterations ({})", r.iterations, r.marginal_error);
                assert!(r.plan.iter().all(|v| v.is_finite()), "{tag}: non-finite plan entry");
                assert!(max_abs(&r.plan, &p) < 1e-10, "{tag}: plan differs by {}", max_abs(&r.plan, &p));
                assert!(rel(r.cost, want_cost) < 1e-9 && rel(r.objective, want_obj) < 1e-9, "{tag}: cost {} obj {} vs {want_cost} {want_obj}", r.cost, r.objective);
                worst.see("sinkhorn plan (abs)", max_abs(&r.plan, &p));
                worst.see("sinkhorn cost/objective (rel)", rel(r.cost, want_cost).max(rel(r.objective, want_obj)));
            }
            // Exact LP cost. Entropic theory: <P_eps, C> <= OT_0 + eps ln(nm) for an exactly feasible P (PC19 Prop. 4.1),
            // and >= OT_0. The plan is feasible to marginal_error, which can shift the cost by at most
            // max(C) * marginal_error. eps = 1e-3 * max(C) underflows the plain Gibbs kernel (exp(-1000)), so this is
            // also the check that the log-domain stabilisation works where plain Sinkhorn cannot.
            "lp" => {
                let lp: f64 = head[2].parse().unwrap();
                let (a, b, c) = (nums(parts[1]), nums(parts[2]), nums(parts[4]));
                let (n, m) = (a.len() as f64, b.len() as f64);
                let cmax = c.iter().fold(0.0f64, |x, &y| x.max(y));
                let eps = 1e-3 * cmax;
                let r = sinkhorn(&a, &b, &c, eps, 500_000, 1e-11).unwrap();
                assert!(r.converged && r.marginal_error < 1e-10, "{tag}: {} after {}", r.marginal_error, r.iterations);
                let slack = cmax * r.marginal_error + 1e-12;
                assert!(r.cost >= lp - slack && r.cost <= lp + eps * (n * m).ln() + slack, "{tag}: sinkhorn {} vs LP {lp} (eps {eps})", r.cost);
                worst.see("small-eps sinkhorn minus LP, in units of eps ln(nm)", (r.cost - lp) / (eps * (n * m).ln()));
            }
            // Unbalanced: same fixed-point argument as "sink"; tol 1e-14 on the potentials (cost units ~1).
            "unb" => {
                let (eps, rho, want_cost, want_obj): (f64, f64, f64, f64) = (head[2].parse().unwrap(), head[3].parse().unwrap(), head[4].parse().unwrap(), head[5].parse().unwrap());
                let (a, b, c, p) = (nums(parts[1]), nums(parts[2]), nums(parts[4]), nums(parts[5]));
                let r = unbalanced_sinkhorn(&a, &b, &c, eps, rho, 500_000, 1e-14).unwrap();
                assert!(r.converged, "{tag}: not converged");
                assert!(max_abs(&r.plan, &p) < 1e-10, "{tag}: plan differs by {}", max_abs(&r.plan, &p));
                assert!(rel(r.cost, want_cost) < 1e-9 && rel(r.objective, want_obj) < 1e-9, "{tag}: cost {} obj {} vs {want_cost} {want_obj}", r.cost, r.objective);
                worst.see("unbalanced plan (abs)", max_abs(&r.plan, &p));
                worst.see("unbalanced cost/objective (rel)", rel(r.cost, want_cost).max(rel(r.objective, want_obj)));
            }
            // A difference of three converged objectives (each to ~1e-13): 1e-9 relative.
            "div" => {
                let (eps, want): (f64, f64) = (head[2].parse().unwrap(), head[3].parse().unwrap());
                let d: usize = parts[1].trim().parse().unwrap();
                let (x, xw, y, yw) = (nums(parts[2]), weights(parts[3]), nums(parts[4]), weights(parts[5]));
                let r = sinkhorn_divergence(&x, xw.as_deref(), &y, yw.as_deref(), d, eps, 200_000, 1e-13).unwrap();
                assert!(r.converged && rel(r.divergence, want) < 1e-9, "{tag}: {} vs {want}", r.divergence);
                worst.see("sinkhorn divergence (rel)", rel(r.divergence, want));
            }
            // Sliced along fixed directions: exact 1-D terms averaged, so 1e-9 relative as for "w1"/"wp".
            "swdir" => {
                let (p, want): (f64, f64) = (head[2].parse().unwrap(), head[3].parse().unwrap());
                let d: usize = parts[1].trim().parse().unwrap();
                let (x, xw, y, yw, dirs) = (nums(parts[2]), weights(parts[3]), nums(parts[4]), weights(parts[5]), nums(parts[6]));
                let got = sliced_wasserstein_directions(&x, xw.as_deref(), &y, yw.as_deref(), d, &dirs, p).unwrap();
                assert!(rel(got, want) < 1e-9, "{tag}: {got} vs {want}");
                worst.see("sliced (rel)", rel(got, want));
            }
            // Closed form with Jacobi vs LAPACK eigen-decompositions of well-conditioned (>= 0.1 I) covariances.
            "gauss" => {
                let want: f64 = head[2].parse().unwrap();
                let d: usize = parts[1].trim().parse().unwrap();
                let got = gaussian_w2_squared(&nums(parts[2]), &nums(parts[3]), &nums(parts[4]), &nums(parts[5]), d).unwrap();
                assert!(rel(got, want) < 1e-9, "{tag}: {got} vs {want}");
                worst.see("gaussian w2² (rel)", rel(got, want));
            }
            // Quantile averaging picks the same order statistics on both sides: random weights never put a grid level
            // on a step, and for unit weights both sides form the levels as exactly rounded k/n (case "two" has levels
            // landing exactly on steps). The only difference left is the λ-weighted sum: 1e-12.
            "bary1d" => {
                let ng: usize = head[2].parse().unwrap();
                let (lams, want) = (nums(parts[1]), nums(parts[2]));
                let groups: Vec<(Vec<f64>, Option<Vec<f64>>)> = parts[3..].chunks(2).map(|g| (nums(g[0]), weights(g[1]))).collect();
                let samples: Vec<(&[f64], Option<&[f64]>)> = groups.iter().map(|(x, w)| (x.as_slice(), w.as_deref())).collect();
                let got = barycenter_1d(&samples, Some(&lams), ng).unwrap();
                assert!(max_abs(&got, &want) < 1e-12, "{tag}: differs by {}", max_abs(&got, &want));
                worst.see("1-D barycenter (abs)", max_abs(&got, &want));
            }
            // Iterative Bregman projections, both run until the barycenter moves by < 1e-14 (Rust) / 1e-15 (oracle);
            // histogram entries are probabilities, so 1e-9 absolute.
            "ebary" => {
                let eps: f64 = head[2].parse().unwrap();
                let (lams, c, want) = (nums(parts[1]), nums(parts[2]), nums(parts[3]));
                let hs: Vec<Vec<f64>> = parts[4..].iter().map(|s| nums(s)).collect();
                let refs: Vec<&[f64]> = hs.iter().map(|h| h.as_slice()).collect();
                let r = entropic_barycenter(&refs, Some(&lams), &c, eps, 200_000, 1e-14).unwrap();
                assert!(r.converged && max_abs(&r.hist, &want) < 1e-9, "{tag}: converged {} differs by {}", r.converged, max_abs(&r.hist, &want));
                worst.see("entropic barycenter (abs)", max_abs(&r.hist, &want));
            }
            // lot_embedding stops at a fixed L1 marginal error of 1e-9 (its documented internal tolerance), so the
            // barycentric map can differ from the fully converged oracle by about that much times the data scale
            // (~3); 1e-7 absolute.
            "lot" => {
                let eps: f64 = head[2].parse().unwrap();
                let d: usize = parts[1].trim().parse().unwrap();
                let (r, rw, s, sw, want) = (nums(parts[2]), weights(parts[3]), nums(parts[4]), weights(parts[5]), nums(parts[6]));
                let got = lot_embedding(&r, rw.as_deref(), d, &s, sw.as_deref(), eps).unwrap();
                assert!(max_abs(&got, &want) < 1e-7, "{tag}: differs by {}", max_abs(&got, &want));
                worst.see("LOT embedding (abs)", max_abs(&got, &want));
            }
            other => panic!("unknown case kind {other}"),
        }
    }
    eprintln!("checked {counts:?}");
    for (k, v) in &worst.0 {
        eprintln!("  max error, {k}: {v:.3e}");
    }
    for (k, n) in [("w1", 12), ("wp", 24), ("energy", 12), ("sink", 6), ("lp", 4), ("unb", 4), ("div", 3), ("swdir", 3), ("gauss", 10), ("bary1d", 3), ("ebary", 3), ("lot", 3)] {
        assert!(counts.get(k).copied().unwrap_or(0) >= n, "expected at least {n} {k} cases: {counts:?}");
    }
}
