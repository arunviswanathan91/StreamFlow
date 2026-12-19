"""Writes rust/crates/sf-core/tests/reference_ptest.txt: parametric tests, distributions, p-value adjustment and
exact intervals as SciPy 1.18 / statsmodels 0.14 compute them.
Run from the repo root:  "<streamflow sub>/py-env/Scripts/python.exe" -I rust/tools/gen_ptest_reference.py
"""
import numpy as np
from scipy import stats
from statsmodels.stats.oneway import anova_oneway
from statsmodels.stats.multitest import multipletests
from statsmodels.stats.anova import AnovaRM
import pandas as pd

rng = np.random.default_rng(20261206)
out = []
def fmt(a): return " ".join(repr(float(v)) for v in a)

# distributions
for t, df in [(0.3, 1.0), (2.0, 3.0), (-1.7, 7.5), (4.5, 12.0), (9.0, 40.0), (0.01, 300.0), (25.0, 5.0)]:
    out.append(f"tsf {t!r} {df!r} {float(stats.t.sf(t, df))!r}")
for p, df in [(0.975, 1.0), (0.975, 4.0), (0.995, 9.0), (0.025, 19.0), (1e-6, 3.0), (0.6, 50.0), (0.999999, 2.5)]:
    out.append(f"tppf {p!r} {df!r} {float(stats.t.ppf(p, df))!r}")
for f, d1, d2 in [(1.0, 2.0, 10.0), (4.2, 3.0, 20.0), (0.2, 5.0, 5.0), (30.0, 1.0, 8.0), (2.5, 7.0, 123.4)]:
    out.append(f"fsf {f!r} {d1!r} {d2!r} {float(stats.f.sf(f, d1, d2))!r}")
for p, k in [(0.025, 2.0), (0.975, 2.0), (0.025, 40.0), (0.975, 202.0), (1e-8, 6.0), (0.5, 1.0)]:
    out.append(f"chi2ppf {p!r} {k!r} {float(stats.chi2.ppf(p, k))!r}")

# t tests
for n1, n2, sd2 in [(3, 3, 1.0), (5, 9, 3.0), (12, 7, 0.5), (30, 25, 2.0), (2, 2, 1.0)]:
    x = rng.normal(10, 1, n1); y = rng.normal(11, sd2, n2)
    w = stats.ttest_ind(x, y, equal_var=False); s = stats.ttest_ind(x, y)
    wci = w.confidence_interval(0.95); sci = s.confidence_interval(0.95)
    out.append(f"welch {float(w.statistic)!r} {float(w.df)!r} {float(w.pvalue)!r} {float(wci.low)!r} {float(wci.high)!r} ; {fmt(x)} ; {fmt(y)}")
    out.append(f"student {float(s.statistic)!r} {float(s.df)!r} {float(s.pvalue)!r} {float(sci.low)!r} {float(sci.high)!r} ; {fmt(x)} ; {fmt(y)}")
for n in [3, 6, 15, 40]:
    x = rng.normal(5, 2, n); y = x + rng.normal(0.6, 1, n)
    r = stats.ttest_rel(x, y); ci = r.confidence_interval(0.95)
    out.append(f"paired {float(r.statistic)!r} {float(r.df)!r} {float(r.pvalue)!r} {float(ci.low)!r} {float(ci.high)!r} ; {fmt(x)} ; {fmt(y)}")

# ANOVA family
for sizes, means, sds in [([5, 6, 7], [0, 1, 2], [1, 1, 1]), ([4, 9, 6, 8], [0, 0.5, 2, 1], [0.5, 2, 1, 3]), ([10, 10], [1, 1.5], [1, 4])]:
    gs = [rng.normal(m, s, n) for n, m, s in zip(sizes, means, sds)]
    a = stats.f_oneway(*gs)
    wa = anova_oneway(gs, use_var="unequal", welch_correction=True)
    out.append(f"anova {float(a.statistic)!r} {float(a.pvalue)!r} ; " + " ; ".join(fmt(g) for g in gs))
    out.append(f"welchanova {float(wa.statistic)!r} {float(wa.df[1])!r} {float(wa.pvalue)!r} ; " + " ; ".join(fmt(g) for g in gs))

for n, k, ties in [(6, 3, False), (10, 4, False), (8, 3, True), (5, 5, True)]:
    base = rng.normal(0, 2, (n, 1)); eff = np.arange(k) * 0.4
    tab = base + eff + rng.normal(0, 1, (n, k))
    if ties: tab = np.round(tab)
    fr = stats.friedmanchisquare(*[tab[:, j] for j in range(k)])
    out.append(f"friedman {float(fr.statistic)!r} {float(fr.pvalue)!r} ; " + " ; ".join(fmt(r) for r in tab))
    df = pd.DataFrame([(i, j, tab[i, j]) for i in range(n) for j in range(k)], columns=["s", "c", "y"])
    rm = AnovaRM(df, "y", "s", within=["c"]).fit().anova_table
    out.append(f"rmanova {float(rm['F Value'].iloc[0])!r} {float(rm['Pr > F'].iloc[0])!r} ; " + " ; ".join(fmt(r) for r in tab))

# multiple testing
for m in [1, 5, 12]:
    p = np.sort(rng.uniform(0, 0.2, m)) if m > 1 else np.array([0.03])
    p = rng.permutation(np.concatenate([p, [0.5, 0.01]]))
    for meth, tag in [("bonferroni", "bonferroni"), ("holm", "holm"), ("fdr_bh", "bh"), ("fdr_by", "by")]:
        out.append(f"adjust {tag} {fmt(multipletests(p, method=meth)[1])} ; {fmt(p)}")
p = np.array([0.02, 0.02, 0.04, 0.04, 0.3])  # ties
for meth, tag in [("holm", "holm"), ("fdr_bh", "bh")]:
    out.append(f"adjust {tag} {fmt(multipletests(p, method=meth)[1])} ; {fmt(p)}")

# exact intervals
for x, n in [(0, 10), (10, 10), (3, 100000), (17, 50), (1, 1), (450, 1000)]:
    ci = stats.binomtest(x, n).proportion_ci(confidence_level=0.95, method="exact")
    out.append(f"clopper {x} {n} {float(ci.low)!r} {float(ci.high)!r}")
for c in [0, 1, 5, 37, 1000]:
    lo = 0.0 if c == 0 else stats.chi2.ppf(0.025, 2 * c) / 2
    hi = stats.chi2.ppf(0.975, 2 * c + 2) / 2
    out.append(f"garwood {c} {float(lo)!r} {float(hi)!r}")

open("rust/crates/sf-core/tests/reference_ptest.txt", "w").write("\n".join(out) + "\n")
print(len(out), "cases")
