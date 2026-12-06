//! Parity of `sf_core::glm` with statsmodels 0.14 (GLM, discrete NegativeBinomial, patsy design matrices) and with a
//! numpy/scipy transcription of Smyth (2004) for the moderated t. `reference_glm.txt` is written by
//! `rust/tools/gen_glm_reference.py`.
//!
//! Tolerances: 1e-8 relative on coefficients, standard errors, statistics, p-values, deviances and likelihoods - both
//! sides run IRLS to its fixed point, so what remains is rounding (observed: 3e-11 at worst, on a p-value). Where alpha
//! is estimated (negative binomial by ML) the two sides solve the optimisation independently (sf_core: Brent on the
//! profile score; statsmodels: BFGS then Newton on the joint likelihood), so agreement there rests on both optimisers
//! converging; it is tracked separately and observed at 3e-10, inside the same 1e-8. The moderated t and the special
//! functions are held to 1e-10 / 1e-14.

use sf_core::glm::*;
use std::collections::HashMap;

struct Block {
    kind: String,
    name: String,
    kv: Vec<(String, Vec<String>)>,
}

impl Block {
    fn strs(&self, k: &str) -> &[String] {
        self.kv.iter().find(|(key, _)| key == k).map(|(_, v)| v.as_slice()).unwrap_or_else(|| panic!("{}: no '{k}'", self.name))
    }
    fn has(&self, k: &str) -> bool {
        self.kv.iter().any(|(key, _)| key == k)
    }
    fn nums(&self, k: &str) -> Vec<f64> {
        self.strs(k).iter().map(|t| t.parse().unwrap_or_else(|_| panic!("{}: bad number {t:?} in '{k}'", self.name))).collect()
    }
    fn num(&self, k: &str) -> f64 {
        self.nums(k)[0]
    }
    fn all(&self, k: &str) -> Vec<Vec<f64>> {
        self.kv.iter().filter(|(key, _)| key == k).map(|(_, v)| v.iter().map(|t| t.parse().unwrap()).collect()).collect()
    }
}

fn parse(text: &str) -> (Vec<Block>, Vec<Vec<String>>) {
    let (mut blocks, mut loose) = (Vec::new(), Vec::new());
    let mut cur: Option<Block> = None;
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let toks: Vec<String> = line.split_whitespace().map(String::from).collect();
        match toks[0].as_str() {
            "begin" => cur = Some(Block { kind: toks[1].clone(), name: toks[2].clone(), kv: Vec::new() }),
            "end" => blocks.push(cur.take().expect("end without begin")),
            _ => match cur.as_mut() {
                Some(b) => b.kv.push((toks[0].clone(), toks[1..].to_vec())),
                None => loose.push(toks),
            },
        }
    }
    (blocks, loose)
}

/// Largest error seen per quantity, for the report.
#[derive(Default)]
struct Worst(HashMap<&'static str, f64>);

impl Worst {
    fn check(&mut self, what: &'static str, case: &str, got: f64, want: f64, tol: f64) {
        let err = if got == want || (got.is_nan() && want.is_nan()) { 0.0 } else { (got - want).abs() / want.abs().max(1e-300) };
        let e = self.0.entry(what).or_insert(0.0);
        *e = e.max(err);
        assert!(err <= tol, "{case}: {what} {got:e} vs reference {want:e} (relative error {err:e} > {tol:e})");
    }
    fn vec(&mut self, what: &'static str, case: &str, got: &[f64], want: &[f64], tol: f64) {
        assert_eq!(got.len(), want.len(), "{case}: {what} length");
        for (g, w) in got.iter().zip(want) {
            self.check(what, case, *g, *w, tol);
        }
    }
}

fn build_design(b: &Block) -> Design {
    let n = if b.has("y") { b.nums("y").len() } else { b.nums("totals").len() };
    let mut d = Design::builder(n);
    for t in b.strs("terms") {
        let parts: Vec<&str> = t.split(':').collect();
        d = match parts[0] {
            "intercept" => d,
            "noint" => d.no_intercept(),
            "numeric" => d.numeric(parts[1], &b.nums(parts[1])),
            "factor" if parts.len() == 2 => d.factor(parts[1], b.strs(parts[1])),
            "factor" => d.factor_with_reference(parts[1], b.strs(parts[1]), parts[2]),
            other => panic!("unknown term {other}"),
        };
    }
    d.build().unwrap_or_else(|e| panic!("{}: {e}", b.name))
}

fn family_of(b: &Block) -> Family {
    match b.strs("family")[0].as_str() {
        "binomial" => Family::Binomial,
        "quasibinomial" => Family::QuasiBinomial,
        "poisson" => Family::Poisson,
        "quasipoisson" => Family::QuasiPoisson,
        "negbin" => Family::NegativeBinomial(b.num("alpha")),
        "negbinml" => Family::NegativeBinomialMl,
        "gaussian" => Family::Gaussian,
        f => panic!("unknown family {f}"),
    }
}

#[test]
fn glm_engine_reproduces_statsmodels_and_smyth() {
    let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/reference_glm.txt")).expect("reference_glm.txt (run rust/tools/gen_glm_reference.py)");
    let (blocks, loose) = parse(&text);
    let mut worst = Worst::default();
    let mut worst_ml = Worst::default();
    let mut fits: HashMap<String, GlmFit> = HashMap::new();
    let mut counts: HashMap<String, usize> = HashMap::new();
    for b in &blocks {
        *counts.entry(b.kind.clone()).or_default() += 1;
        match b.kind.as_str() {
            "glm" => {
                let d = build_design(b);
                let want_names: Vec<String> = b.strs("names").to_vec();
                assert_eq!(d.names(), want_names.as_slice(), "{}: column names differ from patsy", b.name);
                assert_eq!(d.matrix(), b.nums("X").as_slice(), "{}: design matrix differs from patsy", b.name);
                let fam = family_of(b);
                let (trials, offset) = (b.has("trials").then(|| b.nums("trials")), b.has("offset").then(|| b.nums("offset")));
                let opts = GlmOptions { trials: trials.as_deref(), offset: offset.as_deref(), ..GlmOptions::default() };
                let fit = fit_glm(&d, &b.nums("y"), fam, &opts).unwrap_or_else(|e| panic!("{}: {e}", b.name));
                assert!(fit.converged, "{}: did not converge ({} iterations; {:?}; alpha {:?})", b.name, fit.iterations, fit.notes, fit.alpha);
                let ml = fam == Family::NegativeBinomialMl;
                let (w, tol) = if ml { (&mut worst_ml, 1e-8) } else { (&mut worst, 1e-8) };
                if ml {
                    w.check("alpha", &b.name, fit.alpha.unwrap(), b.num("alpha_hat"), tol);
                }
                w.vec("coef", &b.name, &fit.coef, &b.nums("params"), tol);
                w.vec("se", &b.name, &fit.se, &b.nums("bse"), tol);
                w.vec("stat", &b.name, &fit.statistic, &b.nums("stat"), tol);
                w.vec("p", &b.name, &fit.p, &b.nums("pvalues"), tol);
                let s = b.nums("scalars"); // deviance null_deviance llf aic df_resid scale pearson
                w.check("deviance", &b.name, fit.deviance, s[0], tol);
                // statsmodels refits the null model to its default 1e-8 deviance tolerance when there is an offset;
                // the deviance is flat at its minimum, so that costs only second-order digits
                w.check("null deviance", &b.name, fit.null_deviance, s[1], tol);
                w.check("llf", &b.name, fit.llf, s[2], tol);
                w.check("aic", &b.name, fit.aic, s[3], tol);
                assert_eq!(fit.df_resid, s[4], "{}: df_resid", b.name);
                w.check("dispersion", &b.name, fit.dispersion, s[5], tol);
                w.check("pearson", &b.name, fit.pearson_chi2, s[6], tol);
                if b.has("contrast") {
                    let r = b.nums("contrast_res"); // est se stat p lo hi
                    let c = wald_contrast(&fit, &b.nums("contrast"), 0.95).unwrap();
                    w.vec("contrast", &b.name, &[c.estimate, c.se, c.statistic, c.p, c.ci_low, c.ci_high], &r, tol);
                }
                if b.has("wald") {
                    let raw = b.nums("wald");
                    let q = raw[0] as usize;
                    let p = fit.coef.len();
                    let rows: Vec<Vec<f64>> = (0..q).map(|r| raw[1 + r * p..1 + (r + 1) * p].to_vec()).collect();
                    let t = wald_test(&fit, &rows).unwrap();
                    let r = b.nums("wald_res"); // stat p df_num df_denom
                    w.check("wald", &b.name, t.statistic, r[0], tol);
                    w.check("wald p", &b.name, t.p, r[1], tol);
                    assert_eq!((t.df_num, t.df_denom), (r[2], r[3]), "{}: Wald df", b.name);
                }
                fits.insert(b.name.clone(), fit);
            }
            "nested" => {
                let (full, red) = (&fits[&b.strs("full")[0]], &fits[&b.strs("reduced")[0]]);
                let t = if b.strs("kind")[0] == "lr" { lr_test(full, red) } else { f_test(full, red) }.unwrap_or_else(|e| panic!("{}: {e}", b.name));
                let r = b.nums("res");
                let (w, tol) = if full.family == Family::NegativeBinomialMl { (&mut worst_ml, 1e-8) } else { (&mut worst, 1e-8) };
                w.check("nested stat", &b.name, t.statistic, r[0], tol);
                w.check("nested p", &b.name, t.p, r[1], tol);
                assert_eq!((t.df_num, t.df_denom), (r[2], r[3]), "{}: nested df", b.name);
            }
            "modt" => {
                let m = moderated_t(&b.nums("est"), &b.nums("su"), &b.nums("s2"), &b.nums("df")).unwrap();
                let d0 = b.num("d0");
                if d0.is_infinite() {
                    assert!(m.d0.is_infinite(), "{}: d0 {} but the reference has infinity", b.name, m.d0);
                } else {
                    worst.check("d0", &b.name, m.d0, d0, 1e-10);
                }
                worst.check("s0^2", &b.name, m.s0_sq, b.num("s0sq"), 1e-10);
                worst.vec("moderated t", &b.name, &m.t, &b.nums("t"), 1e-10);
                worst.vec("moderated p", &b.name, &m.p, &b.nums("p"), 1e-9);
                worst.vec("posterior s^2", &b.name, &m.s2_post, &b.nums("post"), 1e-10);
                for (g, w) in m.df_total.iter().zip(b.nums("dft")) {
                    if w.is_infinite() {
                        assert!(g.is_infinite(), "{}: df_total", b.name);
                    } else {
                        worst.check("df total", &b.name, *g, w, 1e-10);
                    }
                }
            }
            "abund" => {
                let d = build_design(b);
                let method = match b.strs("method")[0].as_str() {
                    "binomial" => AbundanceMethod::Binomial,
                    "quasibinomial" => AbundanceMethod::QuasiBinomial,
                    "negbin" => AbundanceMethod::NegBin,
                    "logitlinear" => AbundanceMethod::LogitLinear,
                    m => panic!("unknown method {m}"),
                };
                let r = abundance_test(&b.all("count"), &b.nums("totals"), &d, &b.nums("contrast"), method, 0.95).unwrap();
                let want = b.all("res"); // est se lo hi p
                assert_eq!(r.rows.len(), want.len());
                let (w, tol) = if method == AbundanceMethod::NegBin { (&mut worst_ml, 1e-8) } else { (&mut worst, 1e-8) };
                for (k, (row, wv)) in r.rows.iter().zip(&want).enumerate() {
                    let row = row.as_ref().unwrap_or_else(|e| panic!("{} population {k}: {e}", b.name));
                    w.vec("abundance", &format!("{} population {k}", b.name), &[row.estimate, row.se, row.ci_low, row.ci_high, row.p], wv, tol);
                }
                if b.has("prior") {
                    let pr = b.nums("prior");
                    let (d0, s0) = r.prior.unwrap();
                    w.check("abundance prior", &b.name, d0, pr[0], 1e-10);
                    w.check("abundance prior", &b.name, s0, pr[1], 1e-10);
                }
            }
            other => panic!("unknown block kind {other}"),
        }
    }
    let mut n_sp = 0;
    for l in &loose {
        let v: Vec<f64> = l[1..].iter().map(|t| t.parse().unwrap()).collect();
        // near psi's root (x ~ 1.4616) the value itself is ~1e-16, so allow one rounding unit absolutely
        let near = |got: f64, want: f64, tol: f64| (got - want).abs() <= tol * want.abs() + 1e-15;
        match l[0].as_str() {
            "sp" => {
                let x = v[0];
                assert!(near(digamma(x), v[1], 1e-14), "digamma({x}) = {:e} vs scipy {:e}", digamma(x), v[1]);
                assert!(near(trigamma(x), v[2], 1e-14), "trigamma({x}) = {:e} vs scipy {:e}", trigamma(x), v[2]);
                assert!(near(tetragamma(x), v[3], 1e-13), "tetragamma({x}) = {:e} vs scipy {:e}", tetragamma(x), v[3]);
                if v[1].abs() > 1e-8 {
                    worst.check("digamma", "sp", digamma(x), v[1], 1.0); // (recorded away from the root only)
                }
                worst.check("trigamma", "sp", trigamma(x), v[2], 1.0);
                worst.check("tetragamma", "sp", tetragamma(x), v[3], 1.0);
            }
            "spneg" => {
                let x = v[0];
                assert!(near(digamma(x), v[1], 1e-13), "digamma({x}) = {:e} vs scipy {:e}", digamma(x), v[1]);
                assert!(near(trigamma(x), v[2], 1e-13), "trigamma({x}) = {:e} vs scipy {:e}", trigamma(x), v[2]);
            }
            "triginv" => {
                worst.check("trigamma inverse", "triginv", trigamma_inverse(v[0]), v[1], 1e-12);
            }
            other => panic!("unknown line kind {other}"),
        }
        n_sp += 1;
    }
    let report = |w: &Worst| {
        let mut v: Vec<_> = w.0.iter().collect();
        v.sort_by(|a, b| a.0.cmp(b.0));
        v.iter().map(|(k, e)| format!("{k} {e:.1e}")).collect::<Vec<_>>().join(", ")
    };
    eprintln!("blocks: {counts:?}, {n_sp} special-function points");
    eprintln!("max relative error, fixed-dispersion fits / moderated t / special functions: {}", report(&worst));
    eprintln!("max relative error, alpha by maximum likelihood: {}", report(&worst_ml));
    assert!(counts["glm"] >= 30 && counts["nested"] >= 10 && counts["modt"] >= 4 && counts["abund"] >= 8 && n_sp >= 20);
}
