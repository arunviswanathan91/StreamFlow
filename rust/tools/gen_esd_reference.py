"""Reference for sf_core::esd (Rosner 1983 generalized ESD), from the paper's formulas with scipy's t quantile.
Prints the outlier indices for the NIST/Rosner example (mean/SD) and for a seeded flow-rate-like series with the
robust (median / 1.4826 MAD) centre and scale; the Rust tests hold these values. Run: python -I rust/tools/gen_esd_reference.py
"""
import numpy as np
from scipy import stats


def gesd(x, alpha, r, robust):
    x = np.asarray(x, float)
    idx = list(range(len(x)))
    n = len(idx)
    removed, found = [], 0
    for i in range(1, min(r, n - 3) + 1):
        v = x[idx]
        if robust:
            c = np.median(v)
            s = 1.4826 * np.median(np.abs(v - c))
        else:
            c, s = v.mean(), v.std(ddof=1)
        if not s > 0:
            break
        pos = int(np.argmax(np.abs(v - c)))
        ri = abs(v[pos] - c) / s
        p = 1 - alpha / (2 * (n - i + 1))
        t = stats.t.ppf(p, n - i - 1)
        lam = (n - i) * t / np.sqrt((n - i - 1 + t * t) * (n - i + 1))
        removed.append(idx.pop(pos))
        if ri > lam:
            found = i
    return removed[:found]


rosner = [-0.25, 0.68, 0.94, 1.15, 1.20, 1.26, 1.26, 1.34, 1.38, 1.43, 1.49, 1.49, 1.55, 1.56, 1.58, 1.65, 1.69, 1.70, 1.76, 1.77, 1.81, 1.91, 1.94, 1.96, 1.99, 2.06, 2.09, 2.10, 2.14, 2.15, 2.23, 2.24, 2.26, 2.35, 2.37, 2.40, 2.47, 2.54, 2.62, 2.64, 2.90, 2.92, 2.92, 2.93, 3.21, 3.26, 3.30, 3.59, 3.68, 4.30, 4.64, 5.34, 5.42, 6.01]
print("n", len(rosner), "rosner mean/sd", gesd(rosner, 0.05, 10, False))
# a flow-rate-like series: 200 slices around 100 events with a clog (slices 50-59 at 5) and a burst (slice 120 at 400)
rng = np.random.RandomState(4)
counts = rng.poisson(100, 200).astype(float)
counts[50:60] = 5
counts[120] = 400
print("counts", " ".join(str(int(c)) for c in counts))
print("robust", sorted(gesd(counts, 0.01, 40, True)))
print("mean/sd", sorted(gesd(counts, 0.01, 40, False)))
