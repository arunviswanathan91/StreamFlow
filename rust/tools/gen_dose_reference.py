"""Independent reference for sf_core::dose: 4PL / 5PL log-logistic fits (Ritz et al. 2015 parameterisation,
f = c + (d - c) / (1 + (x/e)^b)^g) with scipy.optimize.curve_fit, standard errors from pcov (s^2 (J'J)^-1),
EC50 with a delta-method interval, and Z'. numpy/scipy only, written from the formulas.
Run: python -I tools/gen_dose_reference.py
"""
import numpy as np
from scipy import optimize, stats

x = np.array([0, 0.01, 0.03, 0.1, 0.3, 1, 3, 10, 30, 100] * 2, float)
y4 = np.array([98.1, 97.0, 95.2, 88.0, 70.9, 44.1, 22.3, 11.8, 8.2, 7.1,
               99.0, 96.1, 93.9, 86.2, 73.5, 46.0, 20.9, 12.5, 7.4, 6.6])
y5 = np.array([5.2, 5.9, 7.8, 14.6, 33.0, 61.8, 80.1, 87.9, 90.2, 90.8,
               4.7, 6.4, 8.6, 15.9, 31.1, 59.6, 81.5, 88.6, 89.7, 91.4])

def r(x, b, e):
    # (x/e)^b, with its limit at zero dose: 0 for b > 0, infinity for b < 0
    with np.errstate(divide="ignore", over="ignore"):
        return np.where(x > 0, (np.maximum(x, 1e-300) / e) ** b, 0.0 if b > 0 else np.inf)

def f4(x, b, c, d, e):
    return c + (d - c) / (1 + r(x, b, e))

def f5(x, b, c, d, e, g):
    return c + (d - c) / (1 + r(x, b, e)) ** g

def report(name, f, y, starts, ec50):
    # both directions of the curve, the lower residual sum wins (LL.5 has two distinct local fits)
    fits = []
    for p0 in starts:
        try:
            p, cov = optimize.curve_fit(f, x, y, p0=p0, maxfev=20000)
            fits.append((((y - f(x, *p)) ** 2).sum(), p, cov))
        except RuntimeError:
            pass
    rss, p, cov = min(fits, key=lambda t: t[0])
    print(f"{name}: rss {rss:.10f}")
    se = np.sqrt(np.diag(cov))
    df = len(x) - len(p)
    e50 = ec50(p)
    h = 1e-6
    grad = np.array([(ec50(p + h * max(abs(p[j]), 1e-6) * np.eye(len(p))[j]) - ec50(p - h * max(abs(p[j]), 1e-6) * np.eye(len(p))[j])) / (2 * h * max(abs(p[j]), 1e-6)) for j in range(len(p))])
    se50 = np.sqrt(grad @ cov @ grad)
    t = stats.t.ppf(0.975, df)
    print(f"{name}: params {', '.join(f'{v:.10f}' for v in p)}")
    print(f"{name}: se     {', '.join(f'{v:.10f}' for v in se)}")
    print(f"{name}: ec50 {e50:.10f} se {se50:.10f} ci {e50 - t * se50:.10f} {e50 + t * se50:.10f} df {df}")

report("LL4", f4, y4, [[1, 7, 98, 1]], lambda p: p[3])
report("LL5", f5, y5, [[1, 5, 91, 1, 1], [-1, 5, 91, 1, 1], [1, 91, 5, 1, 1], [-1, 91, 5, 1, 1]], lambda p: p[3] * (2 ** (1 / p[4]) - 1) ** (1 / p[0]))
pos = np.array([95.1, 97.3, 96.0, 94.4]); neg = np.array([5.5, 6.1, 4.8, 5.9])
print(f"z' {1 - 3 * (pos.std(ddof=1) + neg.std(ddof=1)) / abs(pos.mean() - neg.mean()):.12f}")
