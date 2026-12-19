"""Writes rust/crates/sf-core/tests/reference_glm.txt: what statsmodels 0.14 (GLM, discrete NegativeBinomial, patsy)
and a numpy/scipy transcription of Smyth (2004) give for the cases sf_core::glm is checked on.

Run from the repo root:
    "<py-env>/Scripts/python.exe" -I rust/tools/gen_glm_reference.py

Oracles
* GLM fits: statsmodels.api.GLM - Binomial with endog = (successes, failures) (quasi-binomial: proportions with
  var_weights = totals, see glm_case), Poisson / NegativeBinomial(alpha) with
  offset = ln(total), Gaussian; quasi families as GLM(scale='X2'); t tests (use_t=True) where the dispersion is
  estimated. IRLS is run to its fixed point (tol 1e-15, up to 400 iterations) so the reference carries no
  stopping-rule error.
* Negative binomial with alpha estimated: statsmodels.discrete NegativeBinomial (NB2; BFGS, then Newton to 1e-14) for alpha and
  the log-likelihood; coefficients/SEs from GLM NegativeBinomial(alpha = that alpha), i.e. the expected information
  at alpha-hat, which is what sf_core reports.
* Contrasts: results.t_test(c) / results.wald_test(L, scalar=True); nested tests from llf (LR) or deviance and the
  full model's scale (F).
* Moderated t: Smyth 2004, section 6.2 formulas, with digamma/polygamma from scipy.special and the trigamma inverse
  by brentq (a different algorithm from the Newton iteration in sf_core).
"""
import re
import warnings
import numpy as np
import pandas as pd
import patsy
import statsmodels.api as sm
from statsmodels.discrete.discrete_model import NegativeBinomial as DiscreteNB
from scipy import special, stats, optimize

warnings.filterwarnings("ignore")
rng = np.random.default_rng(20261206)
out = []


def fmt(a):
    return " ".join(repr(float(v)) for v in np.ravel(a))


def strs(a):
    return " ".join(str(v) for v in a)


# ---- datasets: per-sample covariates, totals, and overdispersed counts ----------------------------------------------

def dataset(n, n_batch, sex=False):
    group = np.array(["A"] * (n // 2) + ["B"] * (n - n // 2))
    age = np.round(rng.uniform(25, 70, n))
    batch = np.array([f"b{1 + (i % n_batch)}" for i in range(n)]) if n_batch else None
    rng.shuffle(batch) if batch is not None else None
    sx = np.array(["F" if i % 3 else "M" for i in range(n)]) if sex else None
    totals = rng.integers(10_000, 100_000, n).astype(float)
    return dict(n=n, group=group, age=age, batch=batch, sex=sx, totals=totals)


def counts_for(ds, base, eff, sd=0.25):
    n = ds["n"]
    eta = base + eff * (ds["group"] == "B") + 0.012 * (ds["age"] - 45) + rng.normal(0, sd, n)
    if ds["batch"] is not None:
        beff = {"b1": 0.0, "b2": 0.15, "b3": -0.2}
        eta = eta + np.array([beff[b] for b in ds["batch"]])
    p = 1 / (1 + np.exp(-eta))
    return rng.binomial(ds["totals"].astype(np.int64), p).astype(float)


D1 = dataset(10, 3)
D2 = dataset(6, 0)
D3 = dataset(12, 2, sex=True)


def design(ds, terms):
    """patsy design for a term list; returns (names in sf_core spelling, matrix)."""
    df = pd.DataFrame({"group": ds["group"], "age": ds["age"]})
    if ds["batch"] is not None:
        df["batch"] = ds["batch"]
    if ds["sex"] is not None:
        df["sex"] = ds["sex"]
    parts = []
    for t in terms:
        bits = t.split(":")
        if bits[0] == "intercept":
            parts.append("1")
        elif bits[0] == "noint":
            parts.append("0")
        elif bits[0] == "numeric":
            parts.append(bits[1])
        elif bits[0] == "factor":
            parts.append(bits[1] if len(bits) == 2 else f"C({bits[1]}, Treatment(reference='{bits[2]}'))")
    m = patsy.dmatrix(" + ".join(parts), df, return_type="dataframe")
    names = [re.sub(r"C\((\w+), Treatment\(reference='\w+'\)\)", r"\1", c) for c in m.columns]
    return names, m.values


def covariate_lines(ds, terms):
    lines = ["terms " + " ".join(terms)]
    used = {t.split(":")[1] for t in terms if t.startswith(("factor", "numeric"))}
    for k in ("group", "batch", "sex"):
        if k in used:
            lines.append(f"{k} " + strs(ds[k]))
    if "age" in used:
        lines.append("age " + fmt(ds["age"]))
    return lines


def nb_ml(y, X, off):
    """statsmodels' Newton from its default start can run alpha off to infinity on 6-12 samples, so BFGS first, then
    Newton to polish; the score at the returned point is checked."""
    m = DiscreteNB(y, X, loglike_method="nb2", offset=off)
    b = m.fit(method="bfgs", maxiter=5000, gtol=1e-10, disp=0)
    d = m.fit(start_params=b.params, method="newton", maxiter=300, tol=1e-14, disp=0)
    assert np.abs(m.score(d.params)).max() < 1e-7 and d.params[-1] > 0, "discrete NB did not converge"
    return d


FULL1 = ["intercept", "factor:group", "factor:batch", "numeric:age"]
RED1 = ["intercept", "factor:batch", "numeric:age"]
fits = {}


def glm_case(name, ds, y, terms, family, alpha=None, contrast=None, wald=None):
    names, X = design(ds, terms)
    tot = ds["totals"]
    off = np.log(tot)
    lines = [f"begin glm {name}", f"family {family}"] + covariate_lines(ds, terms) + ["y " + fmt(y)]
    use_t = family in ("gaussian", "quasibinomial", "quasipoisson")
    kw = dict(tol=1e-15, maxiter=400)
    llf = aic = None
    if family == "binomial":
        lines.append("trials " + fmt(tot))
        mod = sm.GLM(np.column_stack([y, tot - y]), X, family=sm.families.Binomial())
    elif family == "quasibinomial":
        # proportions with var_weights = totals: with a (successes, failures) endog statsmodels computes the X2 scale
        # from unweighted proportion residuals (about 1/total of the Pearson dispersion), which is not the
        # quasi-binomial dispersion; the var_weights form gives Pearson chi2 / df_resid
        lines.append("trials " + fmt(tot))
        mod = sm.GLM(y / tot, X, family=sm.families.Binomial(), var_weights=tot)
    elif family in ("poisson", "quasipoisson"):
        lines.append("offset " + fmt(off))
        mod = sm.GLM(y, X, family=sm.families.Poisson(), offset=off)
    elif family == "negbin":
        lines += ["offset " + fmt(off), f"alpha {alpha!r}"]
        mod = sm.GLM(y, X, family=sm.families.NegativeBinomial(alpha=alpha), offset=off)
    elif family == "negbinml":
        lines.append("offset " + fmt(off))
        d = nb_ml(y, X, off)
        alpha = float(d.params[-1])
        llf, aic = float(d.llf), float(d.aic)
        lines.append(f"alpha_hat {alpha!r}")
        mod = sm.GLM(y, X, family=sm.families.NegativeBinomial(alpha=alpha), offset=off)
    elif family == "gaussian":
        mod = sm.GLM(y, X, family=sm.families.Gaussian())
    res = mod.fit(scale="X2" if family.startswith("quasi") else None, use_t=use_t, **kw)
    if family == "negbinml":
        drift = np.max(np.abs(res.params - d.params[:-1]))
        assert drift < 1e-7, f"{name}: GLM at alpha-hat and discrete NB disagree by {drift}"
    else:
        llf, aic = float(res.llf), float(res.aic)
    if family.startswith("quasi"):
        llf = aic = float("nan")
    lines += [
        "names " + strs(names),
        "X " + fmt(X),
        "params " + fmt(res.params),
        "bse " + fmt(res.bse),
        "stat " + fmt(res.tvalues),
        "pvalues " + fmt(res.pvalues),
        "scalars " + fmt([res.deviance, res.null_deviance, llf, aic, res.df_resid, res.scale, res.pearson_chi2]),
    ]
    if contrast is not None:
        c = np.zeros(len(names))
        for k, w in contrast:
            c[names.index(k)] = w
        t = res.t_test(c)
        lo, hi = np.ravel(t.conf_int(alpha=0.05))
        lines += ["contrast " + fmt(c), "contrast_res " + fmt([float(np.ravel(t.effect)[0]), float(np.ravel(t.sd)[0]), float(np.ravel(t.tvalue)[0]), float(np.ravel(t.pvalue)[0]), lo, hi])]
    if wald is not None:
        L = np.zeros((len(wald), len(names)))
        for r, k in enumerate(wald):
            L[r, names.index(k)] = 1.0
        w = res.wald_test(L, scalar=True)
        dd = float(w.df_denom) if use_t else float("inf")
        lines += [f"wald {len(wald)} " + fmt(L), "wald_res " + fmt([float(w.statistic), float(w.pvalue), float(len(wald)), dd])]
    lines.append("end")
    out.extend(lines)
    fits[name] = (res, llf, family)
    return res


def nested_case(name, full, reduced):
    rf, llf_f, fam = fits[full]
    rr, llf_r, _ = fits[reduced]
    q = rf.df_model - rr.df_model
    if fam in ("gaussian", "quasibinomial", "quasipoisson"):
        f = (rr.deviance - rf.deviance) / q / rf.scale
        res = [f, stats.f.sf(f, q, rf.df_resid), q, rf.df_resid]
        kind = "f"
    else:
        lr = 2 * (llf_f - llf_r)
        res = [lr, stats.chi2.sf(lr, q), q, float("inf")]
        kind = "lr"
    out.extend([f"begin nested {name}", f"full {full}", f"reduced {reduced}", f"kind {kind}", "res " + fmt(res), "end"])


# ---- GLM cases ----------------------------------------------------------------------------------------------------

y1 = counts_for(D1, -4.0, 0.5)          # ~2% of parent, real group effect, overdispersed
y1b = counts_for(D1, -6.0, -0.3)        # rare population: tens of events
y1b[3] = 0.0                             # a sample without a single event (y = 0 terms), not separated
glm_case("d1_binom_g", D1, y1, ["intercept", "factor:group"], "binomial", contrast=[("group[T.B]", 1.0)])
glm_case("d1_binom_ga", D1, y1, ["intercept", "factor:group", "numeric:age"], "binomial", contrast=[("group[T.B]", 1.0)])
glm_case("d1_binom_full", D1, y1, FULL1, "binomial", contrast=[("group[T.B]", 1.0)], wald=["batch[T.b2]", "batch[T.b3]"])
glm_case("d1_binom_red", D1, y1, RED1, "binomial")
glm_case("d1_binom_ref", D1, y1, ["intercept", "factor:group", "factor:batch:b2", "numeric:age"], "binomial",
         contrast=[("batch[T.b1]", 1.0), ("batch[T.b3]", -1.0)])
glm_case("d1_quasibinom_full", D1, y1, FULL1, "quasibinomial", contrast=[("group[T.B]", 1.0)], wald=["batch[T.b2]", "batch[T.b3]"])
glm_case("d1_quasibinom_red", D1, y1, RED1, "quasibinomial")
glm_case("d1_binom_rare", D1, y1b, FULL1, "binomial", contrast=[("group[T.B]", 1.0)])
glm_case("d1_pois_full", D1, y1, FULL1, "poisson", contrast=[("group[T.B]", 1.0)], wald=["batch[T.b2]", "batch[T.b3]"])
glm_case("d1_pois_red", D1, y1, RED1, "poisson")
glm_case("d1_quasipois_full", D1, y1, FULL1, "quasipoisson", contrast=[("group[T.B]", 1.0)])
glm_case("d1_quasipois_red", D1, y1, RED1, "quasipoisson")
glm_case("d1_nb_full", D1, y1, FULL1, "negbin", alpha=0.05, contrast=[("group[T.B]", 1.0)], wald=["batch[T.b2]", "batch[T.b3]"])
glm_case("d1_nb_red", D1, y1, RED1, "negbin", alpha=0.05)
glm_case("d1_nb_rare", D1, y1b, FULL1, "negbin", alpha=0.3, contrast=[("group[T.B]", 1.0)])
glm_case("d1_nbml_full", D1, y1, FULL1, "negbinml", contrast=[("group[T.B]", 1.0)])
glm_case("d1_nbml_red", D1, y1, RED1, "negbinml")
glm_case("d1_nbml_rare", D1, y1b, FULL1, "negbinml", contrast=[("group[T.B]", 1.0)])
lg1 = np.log((y1 + 0.5) / (D1["totals"] - y1 + 0.5))
glm_case("d1_gauss_full", D1, lg1, FULL1, "gaussian", contrast=[("group[T.B]", 1.0)], wald=["batch[T.b2]", "batch[T.b3]"])
glm_case("d1_gauss_red", D1, lg1, RED1, "gaussian")
glm_case("d1_gauss_noint", D1, lg1, ["noint", "factor:group", "numeric:age"], "gaussian", contrast=[("group[B]", 1.0), ("group[A]", -1.0)])

y2 = counts_for(D2, -3.0, 0.6, sd=0.3)
glm_case("d2_binom_g", D2, y2, ["intercept", "factor:group"], "binomial", contrast=[("group[T.B]", 1.0)])
glm_case("d2_quasibinom_ga", D2, y2, ["intercept", "factor:group", "numeric:age"], "quasibinomial", contrast=[("group[T.B]", 1.0)])
glm_case("d2_nbml_g", D2, y2, ["intercept", "factor:group"], "negbinml", contrast=[("group[T.B]", 1.0)])
glm_case("d2_gauss_ga", D2, np.log(y2 / D2["totals"]), ["intercept", "factor:group", "numeric:age"], "gaussian", contrast=[("group[T.B]", 1.0)])

FULL3 = ["intercept", "factor:group", "factor:sex", "factor:batch", "numeric:age"]
RED3 = ["intercept", "factor:sex", "factor:batch", "numeric:age"]
y3 = counts_for(D3, -2.5, -0.4, sd=0.2)
glm_case("d3_binom_full", D3, y3, FULL3, "binomial", contrast=[("group[T.B]", 1.0)])
glm_case("d3_binom_red", D3, y3, RED3, "binomial")
glm_case("d3_nbml_full", D3, y3, FULL3, "negbinml", contrast=[("group[T.B]", 1.0)])
glm_case("d3_nbml_red", D3, y3, RED3, "negbinml")
glm_case("d3_quasipois_full", D3, y3, FULL3, "quasipoisson", contrast=[("group[T.B]", 1.0)], wald=["group[T.B]", "sex[T.M]"])
glm_case("d3_quasipois_red", D3, y3, RED3, "quasipoisson")
glm_case("d3_gauss_full", D3, np.log(y3 / D3["totals"]), FULL3, "gaussian")
glm_case("d3_gauss_red", D3, np.log(y3 / D3["totals"]), RED3, "gaussian")

for full, red in [("d1_binom_full", "d1_binom_red"), ("d1_pois_full", "d1_pois_red"), ("d1_nb_full", "d1_nb_red"),
                  ("d1_nbml_full", "d1_nbml_red"), ("d1_quasibinom_full", "d1_quasibinom_red"),
                  ("d1_quasipois_full", "d1_quasipois_red"), ("d1_gauss_full", "d1_gauss_red"),
                  ("d3_binom_full", "d3_binom_red"), ("d3_nbml_full", "d3_nbml_red"),
                  ("d3_quasipois_full", "d3_quasipois_red"), ("d3_gauss_full", "d3_gauss_red")]:
    nested_case(f"{full}_vs_red", full, red)


# ---- moderated t: Smyth 2004, section 6.2 -------------------------------------------------------------------------

def trigamma_inverse(x):
    return optimize.brentq(lambda y: special.polygamma(1, y) - x, 1e-10, 1e10, xtol=1e-300, rtol=8.9e-16, maxiter=500)


def smyth(est, su, s2, d):
    est, su, s2, d = map(np.asarray, (est, su, s2, d))
    G = len(s2)
    e = np.log(s2) - special.digamma(d / 2) + np.log(d / 2)
    ebar = e.mean()
    rhs = np.mean((e - ebar) ** 2 * G / (G - 1) - special.polygamma(1, d / 2))
    if rhs > 0:
        d0 = 2 * trigamma_inverse(rhs)
        s0 = np.exp(ebar + special.digamma(d0 / 2) - np.log(d0 / 2))
        post = (d0 * s0 + d * s2) / (d0 + d)
        dft = d0 + d
        t = est / (np.sqrt(post) * su)
        p = 2 * stats.t.sf(np.abs(t), dft)
    else:
        d0, s0 = float("inf"), np.exp(ebar)
        post = np.full(G, s0)
        dft = np.full(G, float("inf"))
        t = est / (np.sqrt(post) * su)
        p = 2 * stats.norm.sf(np.abs(t))
    return d0, s0, t, p, dft, post


def modt_case(name, est, su, s2, d):
    d0, s0, t, p, dft, post = smyth(est, su, s2, d)
    out.extend([f"begin modt {name}", "est " + fmt(est), "su " + fmt(su), "s2 " + fmt(s2), "df " + fmt(d),
                "d0 " + repr(float(d0)), "s0sq " + repr(float(s0)), "t " + fmt(t), "p " + fmt(p), "dft " + fmt(dft),
                "post " + fmt(post), "end"])


G = 8
d = np.full(G, 6.0)
sig2 = 5 * 0.2 / rng.chisquare(5, G)
modt_case("prior_d5", rng.normal(0, 0.5, G), rng.uniform(0.3, 0.8, G), sig2 * rng.chisquare(6, G) / 6, d)
G = 20
d = rng.integers(4, 11, G).astype(float)
sig2 = 12 * 0.05 / rng.chisquare(12, G)
modt_case("prior_varying_df", rng.normal(0, 0.3, G), rng.uniform(0.2, 0.9, G), sig2 * rng.chisquare(d) / d, d)
G = 6
modt_case("equal_variances", rng.normal(0, 1, G), np.full(G, 0.5), 0.1 * (1 + 1e-3 * rng.normal(size=G)), np.full(G, 7.0))
G = 12
d = np.full(G, 3.0)
modt_case("wide_spread", rng.normal(0, 1, G), np.full(G, 0.6), np.exp(rng.normal(0, 2.5, G)), d)


# ---- differential abundance ---------------------------------------------------------------------------------------

def abund_case(name, ds, counts, terms, ctr, method):
    names, X = design(ds, terms)
    tot = ds["totals"]
    c = np.zeros(len(names))
    for k, w in ctr:
        c[names.index(k)] = w
    lines = [f"begin abund {name}", f"method {method}"] + covariate_lines(ds, terms) + ["totals " + fmt(tot)]
    lines += ["count " + fmt(r) for r in counts]
    lines += ["contrast " + fmt(c)]
    rows = []
    if method == "logitlinear":
        est, s2, dfs = [], [], []
        for r in counts:
            z = np.log((r + 0.5) / (tot - r + 0.5))
            o = sm.OLS(z, X).fit()
            est.append(c @ o.params)
            s2.append(o.scale)
            dfs.append(o.df_resid)
            u = float(np.sqrt(c @ o.normalized_cov_params @ c))
        d0, s0, t, p, dft, post = smyth(est, np.full(len(est), u), s2, dfs)
        for k in range(len(est)):
            se = np.sqrt(post[k]) * u
            q = stats.norm.ppf(0.975) if np.isinf(dft[k]) else stats.t.ppf(0.975, dft[k])
            rows.append([est[k], se, est[k] - q * se, est[k] + q * se, p[k]])
        lines.append("prior " + fmt([d0, s0]))
    else:
        for r in counts:
            if method in ("binomial", "quasibinomial"):
                mod = (sm.GLM(r / tot, X, family=sm.families.Binomial(), var_weights=tot) if method == "quasibinomial"
                       else sm.GLM(np.column_stack([r, tot - r]), X, family=sm.families.Binomial()))
                res = mod.fit(scale="X2" if method == "quasibinomial" else None, use_t=method == "quasibinomial", tol=1e-15, maxiter=400)
            else:
                dn = nb_ml(r, X, np.log(tot))
                res = sm.GLM(r, X, family=sm.families.NegativeBinomial(alpha=float(dn.params[-1])), offset=np.log(tot)).fit(tol=1e-15, maxiter=400)
            t = res.t_test(c)
            lo, hi = np.ravel(t.conf_int(alpha=0.05))
            rows.append([float(np.ravel(t.effect)[0]), float(np.ravel(t.sd)[0]), lo, hi, float(np.ravel(t.pvalue)[0])])
    lines += ["res " + fmt(r) for r in rows]
    lines.append("end")
    out.extend(lines)


cts1 = [counts_for(D1, b, e) for b, e in [(-3.5, 0.6), (-5.0, 0.0), (-2.0, -0.3), (-6.5, 0.8), (-4.2, 0.2), (-3.0, -0.6)]]
cts1[3][1] = 0.0
cts3 = [counts_for(D3, b, e, sd=0.3) for b, e in [(-3.0, 0.4), (-4.5, 0.0), (-2.2, -0.5), (-5.5, 0.3), (-3.8, 0.1)]]
T1 = ["intercept", "factor:group", "factor:batch", "numeric:age"]
T3 = ["intercept", "factor:group", "factor:sex", "numeric:age"]
for m in ("binomial", "quasibinomial", "negbin", "logitlinear"):
    abund_case(f"d1_{m}", D1, cts1, T1, [("group[T.B]", 1.0)], m)
    abund_case(f"d3_{m}", D3, cts3, T3, [("group[T.B]", 1.0)], m)


# ---- special functions ----------------------------------------------------------------------------------------------

for x in [1e-6, 1e-3, 0.1, 0.5, 1.0, 1.4616321449683623, 2.5, 7.0, 11.9, 12.0, 13.7, 50.0, 1e3, 1e6]:
    out.append(f"sp {x!r} {float(special.digamma(x))!r} {float(special.polygamma(1, x))!r} {float(special.polygamma(2, x))!r}")
for x in [-0.5, -2.3, -7.9]:
    out.append(f"spneg {x!r} {float(special.digamma(x))!r} {float(special.polygamma(1, x))!r}")
for y in [1e-4, 0.02, 0.7, 3.0, 25.0, 900.0, 1e5]:
    out.append(f"triginv {float(special.polygamma(1, y))!r} {y!r}")

open("rust/crates/sf-core/tests/reference_glm.txt", "w", newline="\n").write("\n".join(out) + "\n")
print(len(out), "lines")
