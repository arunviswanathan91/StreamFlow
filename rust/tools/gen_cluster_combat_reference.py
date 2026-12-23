"""Writes rust/crates/sf-core/tests/reference_cluster_combat.txt: a NumPy/SciPy oracle for sf_core::cluster_combat.

Run from the repo root:
    "<streamflow sub>/py-env/Scripts/python.exe" -I rust/tools/gen_cluster_combat_reference.py

From Pedersen et al., Nature Communications 13:1698 (2022), methods (no cyCombine code read):
* per-batch normalisation: z-score with the population SD (numpy), or ranks with ties averaged
  (scipy.stats.rankdata, method="average") divided by the batch size;
* per-group ComBat on the original values with the condition (reference-coded) as covariate; groups with one
  batch, or batches with fewer than min_cells cells, left unchanged; then each marker capped to its input range.
  The ComBat oracle is the one of gen_combat_reference.py (numpy lstsq; posterior by scipy.optimize.brentq).
The SOM itself is the existing crate::cluster::Som and is not re-checked here; the groups are given.
"""
import numpy as np
from scipy.optimize import brentq
from scipy.stats import rankdata

rng = np.random.default_rng(20261226)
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
    alpha = (B.sum(axis=0) / n) @ coef[:m]
    sigma = np.sqrt(((y - X @ coef) ** 2).sum(axis=0) / n)
    stand = alpha[None, :] + (cov @ coef[m:] if p else 0.0)
    z = (y - stand) / sigma
    adj = np.empty_like(y)
    for b in ids:
        zi = z[batch == b]
        ni = zi.shape[0]
        gh, dh = zi.mean(axis=0), zi.var(axis=0, ddof=1)
        gbar, tau2 = gh.mean(), gh.var(ddof=1)
        V, S2 = dh.mean(), dh.var(ddof=1)
        lam, th = (V * V + 2 * S2) / S2, (V ** 3 + V * S2) / S2
        gs, ds = np.zeros(g), np.zeros(g)
        for f in range(g):
            col = zi[:, f]
            gam = lambda d: (ni * tau2 * gh[f] + d * gbar) / (ni * tau2 + d)
            h = lambda d: d * (ni / 2 + lam - 1) - th - 0.5 * np.sum((col - gam(d)) ** 2)
            hi = 1.0
            while h(hi) <= 0:
                hi *= 2
            ds[f] = brentq(h, 1e-300, hi, xtol=1e-300, rtol=4 * np.finfo(float).eps, maxiter=500)
            gs[f] = gam(ds[f])
        sel = batch == b
        adj[sel] = sigma / np.sqrt(ds) * (z[sel] - gs) + (stand[sel] if p else stand)
    return adj


def per_group(x, batch, cond, groups, min_cells):
    out_x = x.copy()
    corrected = np.zeros(len(x), bool)
    for g in np.unique(groups):
        rows = np.flatnonzero(groups == g)
        bs, counts = np.unique(batch[rows], return_counts=True)
        if len(bs) < 2:
            continue
        good = bs[counts >= min_cells]
        keep = rows[np.isin(batch[rows], good)]
        if len(good) < 2:
            continue
        cov = None
        if cond is not None:
            lv = np.unique(cond[keep])
            if len(lv) > 1:
                cov = np.column_stack([(cond[keep] == l).astype(float) for l in lv[1:]])
        out_x[keep] = combat(x[keep], batch[keep], cov)
        corrected[keep] = True
    lo, hi = x.min(axis=0), x.max(axis=0)
    return np.clip(out_x, lo, hi), corrected


def simulate(n, d, k):
    t = rng.integers(0, k, n)
    b = rng.integers(0, 3, n)
    c = rng.integers(0, 2, n)
    centres = rng.normal(3, 2, (k, d))
    shift = rng.normal(0, 0.6, (3, d))
    x = centres[t] + shift[b] + 0.5 * rng.normal(size=(n, d)) * (1 + 0.2 * b[:, None])
    x[:, 0] += 1.0 * c * (t == 0)
    return x, b, c, t


for tag, n, d, k, use_cond, min_cells in [("cond", 900, 5, 4, True, 5), ("nocond", 700, 4, 3, False, 5), ("sparse", 500, 4, 5, True, 12)]:
    x, b, c, t = simulate(n, d, k)
    if tag == "sparse":
        b[t == 4] = 1  # one group with a single batch
        idx = np.flatnonzero((t == 3) & (b == 2))
        b[idx[8:]] = 0  # batch 2 has 8 cells in group 3 (< min_cells 12)
    adj, corr = per_group(x, b, c if use_cond else None, t, min_cells)
    out.append(f"groups {tag} {n} {d} {min_cells} {int(use_cond)} ; {fmt(x)} ; {ifmt(b)} ; {ifmt(c)} ; {ifmt(t)} ; {fmt(adj)} ; {int((~corr).sum())}")
    print(f"  {tag}: {int(corr.sum())} of {n} cells corrected")

for tag, n, d in [("norm", 300, 3)]:
    x = np.round(rng.normal(0, 2, (n, d)), 1)
    b = rng.integers(0, 4, n)
    z = np.empty_like(x)
    r = np.empty_like(x)
    for bb in np.unique(b):
        sel = b == bb
        s = x[sel].std(axis=0)
        z[sel] = (x[sel] - x[sel].mean(axis=0)) / np.where(s > 0, s, 1)
        r[sel] = rankdata(x[sel], method="average", axis=0) / sel.sum()
    out.append(f"normalise {tag} {n} {d} ; {fmt(x)} ; {ifmt(b)} ; {fmt(z)} ; {fmt(r)}")

open("rust/crates/sf-core/tests/reference_cluster_combat.txt", "w").write("\n".join(out) + "\n")
print(len(out), "lines")
