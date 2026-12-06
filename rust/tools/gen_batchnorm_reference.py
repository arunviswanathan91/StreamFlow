"""Writes rust/crates/sf-core/tests/reference_batchnorm.txt: an independent NumPy/SciPy oracle for sf_core::batchnorm.

Run from the repo root:
    "<streamflow sub>/py-env/Scripts/python.exe" -I rust/tools/gen_batchnorm_reference.py

* Monotone spline: Fritsch & Carlson (SIAM J Numer Anal 17:238, 1980) written here from the paper: secants,
  averaged interior slopes (one-sided at the ends, zero at a sign change or next to a flat interval), then the
  alpha^2 + beta^2 <= 9 restriction; tied x collapsed to the mean y; linear tails with the end slopes. The
  Hermite evaluation is done by scipy.interpolate.CubicHermiteSpline from those slopes, so the Rust evaluator
  is checked against code it shares nothing with. (scipy's PchipInterpolator is Fritsch-Butland, a different
  slope rule; it is only compared and printed, never used as the oracle.)
* Quantile normalisation (CytoNorm): np.quantile(method="linear") = type 7, goal = mean over batches with
  more than min_cells events (or one named batch), one spline per batch/cluster/channel.
* 1-D EMD: scipy.stats.wasserstein_distance; binned EMD from histograms (cumulative difference, bin units).
* testCV (sample SD / mean of cluster %), Tukey fences on type-7 quartiles.
"""
import numpy as np
from scipy import stats
from scipy.interpolate import CubicHermiteSpline, PchipInterpolator

rng = np.random.default_rng(20261206)
out = []


def fmt(a):
    return " ".join(repr(float(v)) for v in np.ravel(a))


def ifmt(a):
    return " ".join(str(int(v)) for v in np.ravel(a))


# ---------------------------------------------------------------------------------------------- spline oracle
def fc_fit(x, y):
    x = np.asarray(x, float)
    y = np.asarray(y, float)
    ux, inv = np.unique(x, return_inverse=True)
    uy = np.bincount(inv, weights=y) / np.bincount(inv)
    n = len(ux)
    if n < 2:
        return None
    d = np.diff(uy) / np.diff(ux)
    m = np.empty(n)
    m[0], m[-1] = d[0], d[-1]
    for k in range(1, n - 1):
        m[k] = 0.0 if d[k - 1] * d[k] <= 0 else (d[k - 1] + d[k]) / 2
    for k in range(n - 1):
        if d[k] == 0:
            m[k] = m[k + 1] = 0.0
            continue
        a, b = m[k] / d[k], m[k + 1] / d[k]
        r = np.hypot(a, b)
        if r > 3:
            t = 3 / r
            m[k], m[k + 1] = t * a * d[k], t * b * d[k]
    return ux, uy, m


def fc_eval(fit, v):
    ux, uy, m = fit
    v = np.asarray(v, float)
    h = CubicHermiteSpline(ux, uy, m, extrapolate=False)
    inside = h(np.clip(v, ux[0], ux[-1]))
    lo = uy[0] + m[0] * (v - ux[0])
    hi = uy[-1] + m[-1] * (v - ux[-1])
    return np.where(v < ux[0], lo, np.where(v > ux[-1], hi, inside))


pchip_gap = []


def spline_case(tag, x, y):
    fit = fc_fit(x, y)
    ux = fit[0]
    span = ux[-1] - ux[0]
    pts = np.concatenate([np.sort(rng.uniform(ux[0] - 0.3 * span, ux[-1] + 0.3 * span, 150)), ux, [ux[0] - 5 * span, ux[-1] + 5 * span]])
    vals = fc_eval(fit, pts)
    # sanity of the oracle itself: through the knots, monotone when the data are
    assert np.allclose(fc_eval(fit, ux), fit[1], rtol=0, atol=1e-12)
    if np.all(np.diff(fit[1]) >= 0):
        g = np.linspace(ux[0] - span, ux[-1] + span, 20001)
        assert np.all(np.diff(fc_eval(fit, g)) >= -1e-12), tag
    if len(ux) >= 3:
        ins = (pts >= ux[0]) & (pts <= ux[-1])
        pchip_gap.append(float(np.max(np.abs(PchipInterpolator(ux, fit[1])(pts[ins]) - vals[ins]))))
    out.append(f"spline {tag} ; {fmt(x)} ; {fmt(y)} ; {fmt(pts)} ; {fmt(vals)} ; {fmt(fit[2])}")


for i in range(6):  # random monotone data with flat runs
    n = int(rng.integers(6, 40))
    x = np.cumsum(rng.exponential(1.0, n))
    steps = rng.exponential(1.0, n) * (rng.random(n) > 0.25)
    spline_case(f"flat{i}", x, np.cumsum(steps))
for i in range(4):  # steep jumps force the alpha^2+beta^2 restriction
    n = int(rng.integers(8, 20))
    x = np.cumsum(rng.uniform(0.01, 1.0, n))
    y = np.cumsum(np.where(rng.random(n) < 0.3, rng.uniform(5, 50, n), rng.uniform(0, 0.05, n)))
    spline_case(f"steep{i}", x, y)
for i in range(3):  # tied x (repeated quantiles), unsorted input
    n = 30
    x = np.round(np.sort(rng.normal(2, 1, n)), 1)
    y = np.sort(rng.normal(2.5, 1.3, n))
    p = rng.permutation(n)
    spline_case(f"ties{i}", x[p], y[p])
for i in range(3):  # quantile-shaped knots under a nonlinear warp
    q = np.quantile(rng.normal(2, 0.8, 5000), np.arange(1, 100) / 100)
    spline_case(f"quant{i}", q, q + 0.1 * q * q + 0.2 * i)
for i in range(2):  # non-monotone data (Fritsch-Carlson zero slope at extrema)
    x = np.cumsum(rng.uniform(0.2, 1, 12))
    spline_case(f"nonmono{i}", x, np.sin(x) * 3)
spline_case("two", [1.0, 3.0], [2.0, 2.5])
spline_case("flatall", [0.0, 1.0, 2.0], [4.0, 4.0, 4.0])


# ------------------------------------------------------------------------------------ quantile normalisation
def probs_of(nq, ends):
    return np.linspace(0, 1, nq) if ends else np.arange(1, nq + 1) / (nq + 1)


def model_case(tag, batches, nq=99, ends=False, min_cells=50, goal="mean"):
    """batches: list of (id, [channel arrays], labels or None)."""
    nch = len(batches[0][1])
    clustered = batches[0][2] is not None
    probs = probs_of(nq, ends)
    out.append(f"model {tag} {nq} {int(ends)} {min_cells} {goal} {int(clustered)} {nch}")
    for bid, chans, labels in batches:
        for c, v in enumerate(chans):
            out.append(f"data {bid} {c} ; {fmt(v)}")
        if clustered:
            out.append(f"labels {bid} ; {ifmt(labels)}")
    lab = {bid: (labels if clustered else np.zeros(len(chans[0]), int)) for bid, chans, labels in batches}
    clusters = sorted(set(np.concatenate([lab[b] for b, _, _ in batches]).tolist()))
    q = {}
    for bid, chans, _ in batches:
        for cl in clusters:
            sel = lab[bid] == cl
            if sel.sum() <= min_cells:
                out.append(f"skip {bid} {cl}")
                continue
            for c in range(nch):
                q[(bid, cl, c)] = np.quantile(chans[c][sel], probs, method="linear")
    goals = {}
    for cl in clusters:
        for c in range(nch):
            if goal == "mean":
                have = [q[(b, cl, c)] for b, _, _ in batches if (b, cl, c) in q]
                g = np.mean(have, axis=0) if have else None
            else:
                g = q.get((goal.split(":", 1)[1], cl, c))
            if g is not None:
                goals[(cl, c)] = g
                out.append(f"goal {cl} {c} ; {fmt(g)}")
    normed = {}
    for bid, chans, _ in batches:
        normed[bid] = [np.array(v, float) for v in chans]
        for cl in clusters:
            for c in range(nch):
                lo, hi = np.min(chans[c]), np.max(chans[c])
                pts = np.concatenate([np.linspace(lo - 1, hi + 1, 80), [lo - 50, hi + 50]])
                key = (bid, cl, c)
                if key in q and (cl, c) in goals:
                    fit = fc_fit(q[key], goals[(cl, c)])
                    f = (lambda v: v) if fit is None else (lambda v, fit=fit: fc_eval(fit, v))
                else:
                    f = lambda v: v
                out.append(f"map {bid} {cl} {c} ; {fmt(pts)} ; {fmt(f(pts))}")
                sel = lab[bid] == cl
                normed[bid][c][sel] = f(np.asarray(chans[c])[sel])
    ids = [b for b, _, _ in batches]
    for c in range(nch):
        wb = max(stats.wasserstein_distance(batches[i][1][c], batches[k][1][c]) for i in range(len(ids)) for k in range(i + 1, len(ids)))
        wa = max(stats.wasserstein_distance(normed[ids[i]][c], normed[ids[k]][c]) for i in range(len(ids)) for k in range(i + 1, len(ids)))
        out.append(f"emd {c} {float(wb)!r} {float(wa)!r}")
        print(f"  {tag} channel {c}: max pairwise W1 {wb:.4f} -> {wa:.4f}")
    out.append("end")


def base(n, modes=((1.0, 0.5, 0.55), (3.5, 0.6, 0.45))):
    comp = rng.choice(len(modes), size=n, p=[m[2] for m in modes])
    mu = np.array([m[0] for m in modes])[comp]
    sd = np.array([m[1] for m in modes])[comp]
    return rng.normal(mu, sd)


r3 = lambda v: np.round(v, 3)
warps = [lambda x: x, lambda x: 0.8 * x + 0.3, lambda x: x + 0.1 * x * x, lambda x: 1.1 * x - 0.2 + 0.3 * np.sin(x), lambda x: np.log1p(np.exp(x)) + 0.4]

# A: shift / scale, one channel, goal = mean, 2001 events (exact order-statistic quantile positions)
model_case("shiftscale", [(f"A{b}", [r3(warps[b](base(2001)))], None) for b in range(3)])
# B: four batches, two channels, nonlinear warps, goal = one batch
model_case("warp2ch", [(f"B{b}", [r3(warps[b + 1](base(3001))), r3(warps[(b + 2) % 5](base(3001, ((0.5, 0.3, 0.7), (4.0, 0.8, 0.3)))))], None) for b in range(4)], goal="batch:B1")
# C: per cluster; cluster 2 has 30 events in batch C1 (skipped, left out of the mean goal)
cl_batches = []
for b in range(3):
    counts = [1001, 1501, 30 if b == 1 else 201]
    chans = [[], []]
    labels = []
    for cl, n in enumerate(counts):
        z = base(n, ((1.0 + 1.5 * cl, 0.4, 1.0),))
        wc = warps[(b + cl) % 5]
        chans[0].append(r3(wc(z)))
        chans[1].append(r3(warps[(b + 2 * cl) % 5](base(n, ((2.0 - 0.5 * cl, 0.5, 1.0),)))))
        labels.append(np.full(n, cl))
    p = rng.permutation(sum(counts))
    cl_batches.append((f"C{b}", [np.concatenate(chans[0])[p], np.concatenate(chans[1])[p]], np.concatenate(labels)[p]))
model_case("clustered", cl_batches)
# D: heavy ties: 40% exactly zero and values rounded to 0.1
model_case("ties", [(f"D{b}", [np.where(rng.random(2001) < 0.4, 0.0, np.round(np.maximum(warps[b](base(2001)), 0), 1))], None) for b in range(3)])
# E: coarse grid (24 quantiles) and F: the original 101-point grid including 0 and 1
model_case("grid24", [(f"E{b}", [r3(warps[b + 2](base(2501)))], None) for b in range(3)], nq=24, min_cells=10)
model_case("grid101ends", [(f"F{b}", [r3(warps[b](base(1501)))], None) for b in range(3)], nq=101, ends=True)

# ------------------------------------------------------------------------------------------------- EMD cases
def w1_case(tag, a, b):
    out.append(f"w1 {tag} {float(stats.wasserstein_distance(a, b))!r} ; {fmt(a)} ; {fmt(b)}")


w1_case("normal", rng.normal(0, 1, 500), rng.normal(0.3, 1.2, 700))
w1_case("ties", np.round(rng.normal(0, 1, 300), 1), np.round(rng.normal(0.1, 1, 200), 1))
w1_case("identical", np.arange(10.0), np.arange(10.0))
w1_case("disjoint", rng.uniform(0, 1, 50), rng.uniform(5, 6, 80))
w1_case("single", [2.5], rng.normal(0, 1, 40))
w1_case("skewed", rng.exponential(1, 1000), rng.lognormal(0, 0.7, 900))


def emdbin_case(tag, a, b, width, lo, hi):
    last = int(np.floor((hi - lo) / width))
    ia = np.minimum(np.floor((np.clip(a, lo, hi) - lo) / width), last).astype(int)
    ib = np.minimum(np.floor((np.clip(b, lo, hi) - lo) / width), last).astype(int)
    pa = np.bincount(ia, minlength=last + 1) / len(a)
    pb = np.bincount(ib, minlength=last + 1) / len(b)
    e = float(np.sum(np.abs(np.cumsum(pa - pb)[:-1])))
    out.append(f"emdbin {tag} {width!r} {lo!r} {hi!r} {e!r} ; {fmt(a)} ; {fmt(b)}")


emdbin_case("fixed", rng.normal(2, 1, 800), rng.normal(2.6, 1.1, 600), 0.1, -100.0, 100.0)
emdbin_case("clipped", rng.normal(0, 3, 500), rng.normal(1, 3, 500), 0.25, -4.0, 4.0)
emdbin_case("coarse", rng.exponential(2, 400), rng.exponential(3, 450), 0.5, 0.0, 50.0)

# ---------------------------------------------------------------------------------------------- testCV, fences
def cv_case(tag, files):
    cl = sorted(set(np.concatenate(files).tolist()))
    pct = np.array([[100.0 * np.mean(f == c) for f in files] for c in cl])
    cv = pct.std(axis=1, ddof=1) / pct.mean(axis=1)
    out.append(f"cv {tag} {fmt(cv)} ; " + " ; ".join(ifmt(f) for f in files))


cv_case("random", [rng.choice(5, size=int(rng.integers(300, 800)), p=[0.4, 0.3, 0.15, 0.1, 0.05]) for _ in range(6)])
cv_case("confounded", [rng.choice(3, size=500, p=[0.5, 0.5, 0.0]) for _ in range(3)] + [rng.choice(3, size=500, p=[0.3, 0.3, 0.4])])
for i, n in enumerate([4, 7, 10, 25]):
    v = rng.normal(5, 1, n)
    v[0] += 6
    q1, q3 = np.quantile(v, [0.25, 0.75], method="linear")
    out.append(f"fences f{i} {float(q1 - 1.5 * (q3 - q1))!r} {float(q3 + 1.5 * (q3 - q1))!r} ; {fmt(v)}")

open("rust/crates/sf-core/tests/reference_batchnorm.txt", "w").write("\n".join(out) + "\n")
print(len(out), "lines")
print(f"Fritsch-Carlson vs scipy PchipInterpolator (Fritsch-Butland slopes), max |difference| inside the knots per case: "
      f"median {np.median(pchip_gap):.3g}, max {np.max(pchip_gap):.3g}")
