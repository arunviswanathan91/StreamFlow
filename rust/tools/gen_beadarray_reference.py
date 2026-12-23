"""Independent reference for sf_core::beadarray: a 4PL standard curve on log10 bead medians with scipy's curve_fit,
the standards read back off it, the detection limit (blank mean + 2 SD) and an unknown's concentration with its
delta-method interval. The inverse is found with a root finder, not with the closed form the Rust code uses.
Run: python tools/gen_beadarray_reference.py
"""
import numpy as np
from scipy import optimize, stats

conc = np.array([0, 0, 0, 20, 40, 80, 156, 312, 625, 1250, 2500, 5000, 20, 40, 80, 156, 312, 625, 1250, 2500, 5000], float)
mfi = np.array([11.2, 12.1, 10.7, 21.5, 33.9, 61.0, 118, 246, 540, 1190, 2480, 4630,
                20.4, 35.6, 58.2, 125, 236, 561, 1130, 2590, 4480])
y = np.log10(mfi)


def f(x, b, c, d, le):
    with np.errstate(divide="ignore"):
        return c + (d - c) / (1 + np.where(x > 0, (np.maximum(x, 1e-300) / np.exp(le)) ** b, 0.0))


p, cov = optimize.curve_fit(f, conc, y, p0=[1, 4, 1, np.log(500)], maxfev=50000, xtol=1e-14, ftol=1e-14)
res = y - f(conc, *p)
df = len(y) - 4
s = np.sqrt((res ** 2).sum() / df)
print("b, c, d, e:", *(f"{v:.8f}" for v in (p[0], p[1], p[2], np.exp(p[3]))), f"residual sd {s:.10f}")


def ln_inv(q, v):
    return optimize.brentq(lambda t: float(f(np.exp(t), *q)) - v, -10, 25, xtol=1e-13, rtol=1e-14)


for c in np.unique(conc[conc > 0]):
    back = np.exp(ln_inv(p, y[conc == c].mean()))
    print(f"standard {c:6.0f}: back {back:.6f} recovery {100 * back / c:.4f}")
blank = mfi[conc == 0]
limit = blank.mean() + 2 * blank.std(ddof=1)
print(f"blank limit {limit:.8f} LOD {np.exp(ln_inv(p, np.log10(limit))):.6f}")
for m in (300.0, 25.0):
    v = np.log10(m)
    h = 1e-5
    g = np.array([(ln_inv(p + h * np.eye(4)[j], v) - ln_inv(p - h * np.eye(4)[j], v)) / (2 * h) for j in range(4)])
    dy = (ln_inv(p, v + h) - ln_inv(p, v - h)) / (2 * h)
    se = np.sqrt(g @ cov @ g + (dy * s) ** 2)
    t = stats.t.ppf(0.975, df)
    x = ln_inv(p, v)
    print(f"unknown {m}: {np.exp(x):.6f} CI {np.exp(x - t * se):.6f} {np.exp(x + t * se):.6f}")
