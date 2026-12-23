"""Writes rust/crates/sf-core/tests/reference_combat.txt: an independent NumPy/SciPy oracle for sf_core::combat.

Run from the repo root:
    "<streamflow sub>/py-env/Scripts/python.exe" -I rust/tools/gen_combat_reference.py

Written from Johnson, Li & Rabinovic, Biostatistics 8:118 (2007), parametric ComBat, without looking at any ComBat
code (sva is GPL; nothing here comes from it):
* least squares of each feature on [batch indicators | covariates] by numpy.linalg.lstsq;
* grand mean = batch coefficients weighted by n_i / n, pooled variance with divisor n;
* gamma_hat / delta_hat^2 = mean / sample variance (ddof=1) of the standardised data per batch;
* method-of-moments priors (gamma_bar, tau^2 with ddof=1; lambda, theta from mean and ddof=1 variance of delta_hat^2);
* the posterior values are NOT found by iterating the update (as the Rust code does): gamma*(d) is substituted into
  the delta^2 equation and the scalar root d = delta*^2 is found by scipy.optimize.brentq.
"""
import numpy as np
from scipy.optimize import brentq

rng = np.random.default_rng(20261222)
out = []


def fmt(a):
    return " ".join(repr(float(v)) for v in np.ravel(a))


def ifmt(a):
    return " ".join(str(int(v)) for v in np.ravel(a))


def combat(y, batch, cov):
    n, g = y.shape
    ids = np.unique(batch)
    m = len(ids)
    B = (batch[:, None] == ids[None, :]).astype(float)
    X = np.hstack([B, cov]) if cov is not None else B
    p = 0 if cov is None else cov.shape[1]
    coef, *_ = np.linalg.lstsq(X, y, rcond=None)
    counts = B.sum(axis=0)
    alpha = (counts / n) @ coef[:m]
    resid = y - X @ coef
    sigma = np.sqrt((resid ** 2).sum(axis=0) / n)
    stand = alpha[None, :] + (cov @ coef[m:] if p else 0.0)
    z = (y - stand) / sigma
    gh = np.zeros((m, g))
    dh = np.zeros((m, g))
    gs = np.zeros((m, g))
    ds = np.zeros((m, g))
    priors = []
    for i, b in enumerate(ids):
        zi = z[batch == b]
        ni = zi.shape[0]
        gh[i] = zi.mean(axis=0)
        dh[i] = zi.var(axis=0, ddof=1)
        gbar = gh[i].mean()
        tau2 = gh[i].var(ddof=1)
        V = dh[i].mean()
        S2 = dh[i].var(ddof=1)
        lam = (V * V + 2 * S2) / S2
        th = (V ** 3 + V * S2) / S2
        priors.append((gbar, tau2, lam, th))
        for f in range(g):
            col = zi[:, f]

            def gam(d):
                return (ni * tau2 * gh[i, f] + d * gbar) / (ni * tau2 + d)

            def h(d):
                return d * (ni / 2 + lam - 1) - th - 0.5 * np.sum((col - gam(d)) ** 2)

            hi = 1.0
            while h(hi) <= 0:
                hi *= 2
            d = brentq(h, 1e-300, hi, xtol=1e-300, rtol=4 * np.finfo(float).eps, maxiter=500)
            ds[i, f] = d
            gs[i, f] = gam(d)
    adj = np.empty_like(y)
    for i, b in enumerate(ids):
        sel = batch == b
        adj[sel] = sigma / np.sqrt(ds[i]) * (z[sel] - gs[i]) + (stand[sel] if p else stand)
    return dict(adj=adj, gh=gh, dh=dh, gs=gs, ds=ds, alpha=alpha, sigma=sigma, priors=priors, beta=coef[m:])


def case(tag, y, batch, cov=None):
    n, g = y.shape
    p = 0 if cov is None else cov.shape[1]
    r = combat(y, batch, cov)
    out.append(f"case {tag} {n} {g} {p}")
    out.append(f"data ; {fmt(y)}")
    out.append(f"batch ; {ifmt(batch)}")
    if p:
        out.append(f"cov ; {fmt(cov)}")
    out.append(f"gamma_hat ; {fmt(r['gh'])}")
    out.append(f"delta2_hat ; {fmt(r['dh'])}")
    out.append(f"gamma_star ; {fmt(r['gs'])}")
    out.append(f"delta2_star ; {fmt(r['ds'])}")
    out.append(f"grand_mean ; {fmt(r['alpha'])}")
    out.append(f"pooled_sd ; {fmt(r['sigma'])}")
    out.append(f"priors ; {fmt(np.array(r['priors']))}")
    if p:
        out.append(f"beta ; {fmt(r['beta'])}")
    out.append(f"adjusted ; {fmt(r['adj'])}")
    out.append("end")
    gaps = [np.ptp([y[batch == b].mean(0) for b in np.unique(batch)], axis=0).max(),
            np.ptp([r['adj'][batch == b].mean(0) for b in np.unique(batch)], axis=0).max()]
    print(f"  {tag}: n={n} g={g} p={p}; largest spread of batch means {gaps[0]:.3f} -> {gaps[1]:.3f}")


def simulate(sizes, g, labels):
    rows, bs = [], []
    loc = rng.normal(0, 1.0, (len(sizes), g))
    scl = rng.gamma(4, 0.25, (len(sizes), g))
    base = rng.normal(10, 2, g)
    for i, s in enumerate(sizes):
        rows.append(base + loc[i] + scl[i] * rng.normal(0, 1, (s, g)))
        bs.append(np.full(s, labels[i]))
    return np.vstack(rows), np.concatenate(bs)


# A: three batches, no covariates
y, b = simulate([14, 22, 9], 8, [2, 5, 7])
case("plain", y, b)

# B: four batches, a continuous covariate and a three-level group (reference coding), both varying within batches
y, b = simulate([20, 16, 25, 12], 10, [0, 1, 2, 3])
n = len(b)
age = rng.uniform(20, 70, n)
grp = rng.integers(0, 3, n)
y += np.outer(age - 45, rng.normal(0, 0.05, 10)) + np.outer(grp == 1, rng.normal(1.5, 0.3, 10)) + np.outer(grp == 2, rng.normal(-1, 0.3, 10))
cov = np.column_stack([age, grp == 1, grp == 2]).astype(float)
case("covariates", y, b, cov)

# C: unequal and tiny batches (two rows), 5 features on very different scales
y, b = simulate([2, 30, 6], 5, [9, 1, 4])
y = y * np.array([1.0, 100.0, 0.01, 3.0, 1000.0])
case("tiny", y, b)

# D: shuffled rows (batch labels interleaved), many features
y, b = simulate([40, 35], 24, [1, 0])
perm = rng.permutation(len(b))
case("shuffled", y[perm], b[perm])

open("rust/crates/sf-core/tests/reference_combat.txt", "w").write("\n".join(out) + "\n")
print(len(out), "lines")
