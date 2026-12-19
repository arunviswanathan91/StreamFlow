"""Independent reference for sf_core::glm::moderated_linear: per-row least squares on the samples with a value,
then Smyth (2004) moderated t (prior by moments of log s^2, section 6.2). numpy/scipy only; written from the paper.
Run: python -I tools/gen_moderated_linear_reference.py
"""
import numpy as np
from scipy import special, optimize, stats

group = np.array([0, 0, 0, 1, 1, 1, 0, 1], float)
age = np.array([30, 45, 52, 33, 47, 60, 41, 38], float)
X = np.column_stack([np.ones(8), group, age])
c = np.array([0.0, 1.0, 0.0])
Y = np.array([
    [1.0, 1.2, 0.9, 2.1, 2.4, 2.0, 1.1, 2.2],
    [0.5, 0.7, 0.4, 0.6, 0.5, 0.8, 0.6, 0.4],
    [3.0, 3.5, 2.8, 3.1, np.nan, 3.6, 3.2, 3.0],
    [1.5, 1.4, 1.9, 1.2, 1.6, 1.3, 1.7, 1.1],
    [0.2, 0.9, 0.4, 0.3, 0.8, 1.6, 0.5, 0.1],
])
est, u, s2, df = [], [], [], []
for y in Y:
    ok = np.isfinite(y)
    Xo, yo = X[ok], y[ok]
    b, *_ = np.linalg.lstsq(Xo, yo, rcond=None)
    r = yo - Xo @ b
    d = ok.sum() - X.shape[1]
    V = np.linalg.inv(Xo.T @ Xo)
    est.append(c @ b); u.append(np.sqrt(c @ V @ c)); s2.append(r @ r / d); df.append(d)
est, u, s2, df = map(np.array, (est, u, s2, df))
e = np.log(s2) - special.digamma(df / 2) + np.log(df / 2)
G = len(e)
rhs = np.mean((e - e.mean()) ** 2 * G / (G - 1) - special.polygamma(1, df / 2))
assert rhs > 0
half = optimize.brentq(lambda y: special.polygamma(1, y) - rhs, 1e-8, 1e8, xtol=1e-14)
d0 = 2 * half
s0 = np.exp(e.mean() + special.digamma(d0 / 2) - np.log(d0 / 2))
post = (d0 * s0 + df * s2) / (d0 + df)
t = est / (np.sqrt(post) * u)
p = 2 * stats.t.sf(np.abs(t), d0 + df)
print(f"d0 {d0:.12f} s0 {s0:.12f}")
for k in range(G):
    print(f"row {k}: est {est[k]:.12f} t {t[k]:.12f} df {d0 + df[k]:.12f} p {p[k]:.12e}")
