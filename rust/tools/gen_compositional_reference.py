"""Writes rust/crates/sf-core/tests/reference_compositional.txt: oracles for sf_core::compositional.

Every number is computed here straight from the published formulas with numpy/scipy, independently of the Rust code:
multiplicative zero replacement (Martin-Fernandez et al. 2003), CLR / pivot ILR / ALR / Aitchison distance, the
PERMANOVA pseudo-F and R^2 by the hat-matrix trace form (McArdle & Anderson 2001), PERMDISP distances from an explicit
principal-coordinate eigendecomposition with real and imaginary axes (Anderson 2006, as vegan::betadisper), the CODAK
kernel statistic tr(K H L H)/n^2 with MiRKAT's D2K kernel (Rudra et al. 2022), Welch t / one-way ANOVA on CLR values
(scipy.stats), and the Dirichlet-multinomial MLE by scipy.optimize on the negative log-likelihood, polished with Newton
steps, its log-likelihood checked against scipy.stats.dirichlet_multinomial.

Run from the repo root:
  "<py-env>/Scripts/python.exe" -I rust/tools/gen_compositional_reference.py
"""
import numpy as np
from scipy import stats, optimize, special

rng = np.random.default_rng(20261206)
out = []


def fmt(a):
    return " ".join(repr(float(v)) for v in np.ravel(a))


def mat(m):
    return " | ".join(fmt(r) for r in m)


def ints(a):
    return " ".join(str(int(v)) for v in a)


def imat(m):
    return " | ".join(ints(r) for r in m)


# ---- synthetic data: counts from multinomials whose proportions vary by sample (Dirichlet) and shift by group ----

def make_counts(n_per_group, k, shift_parts, shift, precision, events, zero_heavy=False):
    base = rng.dirichlet(np.full(k, 2.0)) + 0.01
    if zero_heavy:
        base[-2:] = [0.0008, 0.0004]
    base /= base.sum()
    rows, groups = [], []
    for g, n_g in enumerate(n_per_group):
        m = base.copy()
        if g > 0:
            for j in shift_parts:
                m[j] *= shift ** g
        m /= m.sum()
        for _ in range(n_g):
            p = rng.dirichlet(m * precision)
            rows.append(rng.multinomial(int(rng.integers(events[0], events[1])), p))
            groups.append(g)
    return np.array(rows), np.array(groups)


def closure(x):
    x = np.asarray(x, float)
    return x / x.sum(axis=-1, keepdims=True)


def mult_repl(counts, fraction=0.65, dl=None):
    out_rows = []
    for r in np.asarray(counts, float):
        p = r / r.sum()
        d = fraction * (1.0 / r.sum() if dl is None else dl)
        z = p == 0
        out_rows.append(np.where(z, d, p * (1.0 - z.sum() * d)))
    return np.array(out_rows)


def clr(x):
    lx = np.log(x)
    return lx - lx.mean(axis=-1, keepdims=True)


def ilr_pivot(x):
    d = len(x)
    return np.array([np.sqrt((d - i - 1) / (d - i)) * np.log(x[i] / stats.gmean(x[i + 1:])) for i in range(d - 1)])


def ilr_basis_via_helmert(d):
    # Egozcue et al. (2003) Helmert-type basis on parts in reverse order with the sign flipped = pivot basis
    v = np.zeros((d, d - 1))
    for i in range(d - 1):
        r = d - i - 1
        v[i, i] = np.sqrt(r / (r + 1))
        v[i + 1:, i] = -1 / np.sqrt(r * (r + 1))
    assert np.allclose(v.T @ v, np.eye(d - 1)) and np.allclose(v.sum(0), 0)
    return v


def aitchison(rows):
    c = clr(rows)
    return np.sqrt(((c[:, None, :] - c[None, :, :]) ** 2).sum(-1))


def bray_curtis(rows):
    rows = np.asarray(rows, float)
    n = len(rows)
    d = np.zeros((n, n))
    for i in range(n):
        for j in range(n):
            d[i, j] = np.abs(rows[i] - rows[j]).sum() / (rows[i] + rows[j]).sum()
    return d


def gower(d):
    n = len(d)
    h = np.eye(n) - np.ones((n, n)) / n
    return -0.5 * h @ (d ** 2) @ h


def permanova_trace(d, groups):
    # McArdle & Anderson (2001): F = [tr(H G H)/(g-1)] / [tr((I-H) G (I-H))/(n-g)], H the design's hat matrix
    n, g = len(d), groups.max() + 1
    x = np.eye(g)[groups]
    hat = x @ np.linalg.pinv(x)
    gm = gower(d)
    ssa = np.trace(hat @ gm @ hat)
    ssw = np.trace((np.eye(n) - hat) @ gm @ (np.eye(n) - hat))
    return (ssa / (g - 1)) / (ssw / (n - g)), ssa / np.trace(gm)


def betadisper_centroid(d, groups):
    # explicit PCoA with positive (real) and negative (imaginary) axes, as vegan::betadisper(type = "centroid")
    w, v = np.linalg.eigh(gower(d))
    keep = np.abs(w) > 1e-10 * np.abs(w).max()
    w, v = w[keep], v[:, keep]
    coords = v * np.sqrt(np.abs(w))
    pos, neg = w > 0, w < 0
    z = np.zeros(len(d))
    for g in np.unique(groups):
        idx = groups == g
        cen = coords[idx].mean(0)
        dp = ((coords[:, pos] - cen[pos]) ** 2).sum(1)
        dn = ((coords[:, neg] - cen[neg]) ** 2).sum(1)
        z[idx] = np.sqrt(np.abs(dp - dn))[idx]
    return z


def d2k(d):
    n = len(d)
    h = np.eye(n) - np.ones((n, n)) / n
    k = -0.5 * h @ (d * d) @ h
    w, v = np.linalg.eigh(k)
    return v @ np.diag(np.maximum(w, 0)) @ v.T


def kdc(rows, groups, kernel):
    d = aitchison(rows)
    n = len(d)
    if kernel == "aitchison":
        k = d2k(d)
    else:
        med = np.median(d[np.triu_indices(n, 1)])
        k = np.exp(-d ** 2 / med ** 2)
    l = d2k(1.0 - (groups[:, None] == groups[None, :]).astype(float))
    h = np.eye(n) - np.ones((n, n)) / n
    return np.trace(k @ h @ l @ h) / n ** 2


PERMS = 9999


def perm_p(stat, g, seed):
    """Monte-Carlo permutation p, (1 + #{stat >= observed}) / (1 + B), with numpy's own generator. The Rust p uses
    another generator, so the two agree only to Monte-Carlo error, which the Rust test allows for."""
    r = np.random.default_rng(seed)
    obs = stat(g)
    hits = sum(stat(r.permutation(g)) >= obs * (1 - 1e-12) for _ in range(PERMS))
    return float((1 + hits) / (1 + PERMS))


def ss_f(d, g):
    n, k = len(d), g.max() + 1
    d2 = d ** 2
    sst = d2[np.triu_indices(n, 1)].sum() / n
    ssw = sum(d2[np.ix_(g == l, g == l)].sum() / 2 / (g == l).sum() for l in range(k))
    return ((sst - ssw) / (k - 1)) / (ssw / (n - k))


def kdc_fast(kc, g):
    return (kc * (g[:, None] == g[None, :])).sum()


def anova_f(z, g):
    return stats.f_oneway(*[z[g == l] for l in np.unique(g)]).statistic


def dm_nll(log_a, counts):
    a = np.exp(log_a)
    a0 = a.sum()
    nt = counts.sum(1)
    ll = (special.gammaln(nt + 1) + special.gammaln(a0) - special.gammaln(nt + a0)
          + (special.gammaln(counts + a) - special.gammaln(a) - special.gammaln(counts + 1)).sum(1)).sum()
    return -ll


def dm_grad(log_a, counts):
    a = np.exp(log_a)
    a0 = a.sum()
    nt = counts.sum(1)
    g = (special.digamma(a0) - special.digamma(nt + a0)).sum() + (special.digamma(counts + a) - special.digamma(a)).sum(0)
    return -g * a


def dm_mle(counts):
    counts = np.asarray(counts, float)
    m = (counts / counts.sum(1, keepdims=True)).mean(0)
    x0 = np.log(m * 50.0)
    r = optimize.minimize(dm_nll, x0, jac=dm_grad, args=(counts,), method="L-BFGS-B",
                          options={"gtol": 1e-12, "ftol": 1e-15, "maxiter": 20000})
    a = np.exp(r.x)
    # Newton polish on alpha (full Hessian) so the oracle is good to far better than 1e-6
    nt = counts.sum(1)
    for _ in range(50):
        a0 = a.sum()
        g = (special.digamma(a0) - special.digamma(nt + a0)).sum() + (special.digamma(counts + a) - special.digamma(a)).sum(0)
        q = (special.polygamma(1, counts + a) - special.polygamma(1, a)).sum(0)
        z = (special.polygamma(1, a0) - special.polygamma(1, nt + a0)).sum()
        hmat = np.diag(q) + z
        step = np.linalg.solve(hmat, g)
        a_new = a - step
        if np.any(a_new <= 0):
            break
        a = a_new
        if np.max(np.abs(step / a)) < 1e-14:
            break
    assert -dm_nll(np.log(a), counts) >= -r.fun - 1e-6, "polish must not lose likelihood"
    ll = sum(stats.dirichlet_multinomial.logpmf(row, a, row.sum()) for row in counts)
    assert abs(ll + dm_nll(np.log(a), counts)) < 1e-6 * abs(ll)
    return a, float(ll)


# ---- zero replacement ----
for tag, (npg, k, events) in {"z8x6": ([4, 4], 6, (300, 900)), "z12x9": ([6, 6], 9, (500, 2000)), "z6x5": ([3, 3], 5, (200, 400))}.items():
    c, _ = make_counts(npg, k, [1], 1.8, 60, events, zero_heavy=True)
    assert (c == 0).any(), "the zero cases must contain zeros"
    out.append(f"zero {tag} 0.65 none ; {imat(c)} ; {mat(mult_repl(c))} ; {int((c == 0).sum())}")
    out.append(f"zero {tag} 0.65 0.0005 ; {imat(c)} ; {mat(mult_repl(c, 0.65, 0.0005))} ; {int((c == 0).sum())}")
    out.append(f"pseudo {tag} 0.5 ; {imat(c)} ; {mat(closure(c + 0.5))}")

# ---- transforms ----
for i in range(12):
    k = int(rng.integers(5, 13))
    x = closure(rng.dirichlet(np.full(k, rng.uniform(0.5, 5))) + 1e-4)
    y = closure(rng.dirichlet(np.full(k, rng.uniform(0.5, 5))) + 1e-4)
    z_pivot = ilr_pivot(x)
    assert np.allclose(z_pivot, clr(x) @ ilr_basis_via_helmert(k), atol=1e-12)
    ref = int(rng.integers(0, k))
    alr = np.log(np.delete(x, ref) / x[ref])
    dist = np.sqrt(((clr(x) - clr(y)) ** 2).sum())
    out.append(f"tr t{i} {ref} ; {fmt(x)} ; {fmt(y)} ; {fmt(clr(x))} ; {fmt(z_pivot)} ; {fmt(alr)} ; {float(dist)!r}")

# ---- group comparisons on realistic data sets ----
designs = [
    ("p2x6_k5", [3, 3], 5, [0], 4.0, 200),
    ("p2x8_k7", [4, 4], 7, [2, 5], 3.0, 150),
    ("p2x12_k9", [6, 6], 9, [1], 3.0, 200),
    ("p2x20_k12", [10, 10], 12, [3, 4], 2.5, 150),
    ("p3x15_k8", [5, 5, 5], 8, [0, 6], 2.5, 150),
    ("p2x10_k6_null", [5, 5], 6, [], 1.0, 70),
    ("p3x18_k10", [6, 6, 6], 10, [2], 3.0, 200),
]
for tag, npg, k, parts, shift, prec in designs:
    c, g = make_counts(npg, k, parts, shift, prec, (5000, 50000))
    comp = mult_repl(c)
    d = aitchison(comp)
    f, r2 = permanova_trace(d, g)
    # the R^2 must agree with Anderson's direct sum-of-squares form too
    n = len(d)
    sst = (d[np.triu_indices(n, 1)] ** 2).sum() / n
    ssw = sum((d[np.ix_(g == l, g == l)][np.triu_indices((g == l).sum(), 1)] ** 2).sum() / (g == l).sum() for l in np.unique(g))
    assert abs((sst - ssw) / sst - r2) < 1e-10
    separated = "sep" if parts else "null"
    p_np = perm_p(lambda lab: ss_f(d, lab), g, 1)
    out.append(f"permanova {tag} {separated} {float(f)!r} {float(r2)!r} ; {mat(comp)} ; {ints(g)} ; {p_np!r}")
    z = betadisper_centroid(d, g)
    fd = stats.f_oneway(*[z[g == l] for l in np.unique(g)])
    p_np = perm_p(lambda lab: anova_f(z, lab), g, 2)
    out.append(f"permdisp {tag} aitchison {float(fd.statistic)!r} {float(fd.pvalue)!r} ; {mat(d)} ; {ints(g)} ; {fmt(z)} ; {p_np!r}")
    dbc = bray_curtis(comp)
    zb = betadisper_centroid(dbc, g)
    fb = stats.f_oneway(*[zb[g == l] for l in np.unique(g)])
    p_np = perm_p(lambda lab: anova_f(zb, lab), g, 3)
    out.append(f"permdisp {tag} braycurtis {float(fb.statistic)!r} {float(fb.pvalue)!r} ; {mat(dbc)} ; {ints(g)} ; {fmt(zb)} ; {p_np!r}")
    fbc, r2bc = permanova_trace(dbc, g)
    out.append(f"permanova_d {tag} braycurtis {float(fbc)!r} {float(r2bc)!r} ; {mat(dbc)} ; {ints(g)}")
    for kern in ("aitchison", "gaussian"):
        # permute with the centred kernel and same-group indicator (equal to the full trace, see the Rust docs)
        dd = aitchison(comp)
        n_ = len(dd)
        if kern == "aitchison":
            kk = d2k(dd)
        else:
            kk = np.exp(-dd ** 2 / np.median(dd[np.triu_indices(n_, 1)]) ** 2)
        hh = np.eye(n_) - np.ones((n_, n_)) / n_
        kc = hh @ kk @ hh
        assert abs(kdc_fast(kc, g) / (2 * n_ ** 2) - kdc(comp, g, kern)) < 1e-12 * abs(kdc(comp, g, kern))
        p_np = perm_p(lambda lab: kdc_fast(kc, lab), g, 4)
        out.append(f"kdc {tag} {kern} {float(kdc(comp, g, kern))!r} ; {mat(comp)} ; {ints(g)} ; {p_np!r}")
    cl = clr(comp)
    res = []
    for j in range(k):
        groups = [cl[g == l, j] for l in np.unique(g)]
        if len(groups) == 2:
            t = stats.ttest_ind(groups[0], groups[1], equal_var=False)
            ci = t.confidence_interval(0.95)
            res.append([groups[0].mean() - groups[1].mean(), ci.low, ci.high, t.statistic, t.pvalue])
        else:
            a = stats.f_oneway(*groups)
            res.append([np.nan, np.nan, np.nan, a.statistic, a.pvalue])
    out.append(f"clrtest {tag} ; {mat(comp)} ; {ints(g)} ; {mat(res)}")
    # Dirichlet-multinomial on the raw counts (every population is seen: the shared fit needs it)
    if (c.sum(0) > 0).all() and all((c[g == l].sum(0) > 0).all() for l in np.unique(g)):
        a_all, ll_all = dm_mle(c)
        out.append(f"dm {tag} {ll_all!r} ; {imat(c)} ; {fmt(a_all)}")
        lls = [dm_mle(c[g == l])[1] for l in np.unique(g)]
        stat = 2 * (sum(lls) - ll_all)
        df = (len(npg) - 1) * k
        out.append(f"dmlrt {tag} {float(stat)!r} {df} {float(stats.chi2.sf(stat, df))!r} ; {imat(c)} ; {ints(g)}")

# one DM case with strong overdispersion and modest counts, where alpha is small
c, _ = make_counts([20], 6, [], 1.0, 4, (300, 3000))
a, ll = dm_mle(c)
out.append(f"dm overdispersed {ll!r} ; {imat(c)} ; {fmt(a)}")

open("rust/crates/sf-core/tests/reference_compositional.txt", "w").write("\n".join(out) + "\n")
print(len(out), "cases")
