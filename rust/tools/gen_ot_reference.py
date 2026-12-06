"""Writes rust/crates/sf-core/tests/reference_ot.txt: oracle values for the optimal-transport engine (sf_core::ot).

Run from the repo root:
    "<streamflow sub>/py-env/Scripts/python.exe" -I rust/tools/gen_ot_reference.py

The oracles are written straight from the formulas, independently of the Rust code paths:
  * 1-D W1 and energy distance: scipy.stats (CDF integrals).
  * 1-D W_p for p != 1: quantile functions evaluated at the mid-points of the merged breakpoints (searchsorted), and
    cross-checked here against the exact linear programme (scipy.optimize.linprog, HiGHS) on small cases.
  * Sinkhorn, unbalanced Sinkhorn, debiased divergence, LOT: plain (not log-domain) matrix-scaling iterations
    u = a / Kv, v = b / K'u in float64, run to machine precision; eps is kept large enough that exp(-C/eps) is safe.
  * Exact OT cost: linprog (HiGHS). The Rust test checks the log-domain Sinkhorn at an eps far too small for the
    plain scaling oracle (exp(-C/eps) underflows) against it.
  * Gaussian W2: numpy eigh square roots, cross-checked against scipy.linalg.sqrtm.
  * Barycenters: quantile averaging (1-D) and plain iterative Bregman projections (Benamou et al. 2015).
No optimal-transport library is used (POT is not installed and must not be).
"""
import numpy as np
from scipy import stats, optimize, linalg

rng = np.random.default_rng(20261206)
out = []


def fmt(a):
    return " ".join(repr(float(v)) for v in np.ravel(a))


def fw(w):
    return "-" if w is None else fmt(w)


def norm_w(x, w):
    w = np.ones(len(x)) if w is None else np.asarray(w, float)
    return w / w.sum()


# ---- 1-D -----------------------------------------------------------------------------------------------------

def quantile_wp(u, uw, v, vw, p):
    """W_p from the two quantile functions, evaluated at the mid-points of every merged breakpoint interval."""
    def q(x, w):
        o = np.argsort(x, kind="stable")
        return x[o], np.cumsum(norm_w(x, w)[o])
    us, cu = q(np.asarray(u, float), uw)
    vs, cv = q(np.asarray(v, float), vw)
    t = np.unique(np.clip(np.concatenate([[0.0, 1.0], cu, cv]), 0.0, 1.0))
    mid = 0.5 * (t[:-1] + t[1:])
    qu = us[np.minimum(np.searchsorted(cu, mid, side="left"), len(us) - 1)]
    qv = vs[np.minimum(np.searchsorted(cv, mid, side="left"), len(vs) - 1)]
    return float(np.sum(np.diff(t) * np.abs(qu - qv) ** p) ** (1.0 / p))


def lp_ot(a, b, C):
    """Exact discrete OT by linear programming (HiGHS)."""
    n, m = C.shape
    A = np.zeros((n + m, n * m))
    for i in range(n):
        A[i, i * m:(i + 1) * m] = 1.0
    for j in range(m):
        A[n + j, j::m] = 1.0
    r = optimize.linprog(C.ravel(), A_eq=A, b_eq=np.concatenate([a, b]), bounds=(0, None), method="highs")
    assert r.status == 0, r.message
    return float(r.fun), r.x.reshape(n, m)


def one_d_case(tag, u, uw, v, vw):
    w1 = float(stats.wasserstein_distance(u, v, uw, vw))
    out.append(f"w1 {tag} {w1!r} ; {fmt(u)} ; {fw(uw)} ; {fmt(v)} ; {fw(vw)}")
    for p in (2.0, 3.0):
        out.append(f"wp {tag} {p!r} {quantile_wp(u, uw, v, vw, p)!r} ; {fmt(u)} ; {fw(uw)} ; {fmt(v)} ; {fw(vw)}")
    e = float(stats.energy_distance(u, v, uw, vw))
    out.append(f"energy {tag} {e!r} ; {fmt(u)} ; {fw(uw)} ; {fmt(v)} ; {fw(vw)}")
    # independent check of the quantile oracle (and of scipy's W1) by the exact LP, where it is small enough
    if len(u) * len(v) <= 2500:
        a, b = norm_w(u, uw), norm_w(v, vw)
        D = np.subtract.outer(np.asarray(u, float), np.asarray(v, float))
        for p, want in ((1.0, w1), (2.0, quantile_wp(u, uw, v, vw, 2.0)), (3.0, quantile_wp(u, uw, v, vw, 3.0))):
            lp = lp_ot(a, b, np.abs(D) ** p)[0] ** (1.0 / p)
            assert abs(lp - want) <= 1e-6 * max(1.0, want), (tag, p, lp, want)
            assert abs(quantile_wp(u, uw, v, vw, p) - want) <= 1e-12 * max(1.0, want), (tag, p)


one_d_case("tiny", np.array([0.0, 1.0, 3.0]), None, np.array([5.0, 6.0, 8.0]), None)
one_d_case("ties", np.array([1.0, 1.0, 2.0, 2.0, 2.0, 7.0]), None, np.array([2.0, 2.0, 3.0]), np.array([1.0, 0.0, 2.0]))
one_d_case("single", np.array([2.5]), None, rng.normal(0, 1, 9), None)
for n, m in [(5, 8), (20, 13), (40, 40), (7, 60)]:
    u, v = rng.normal(0, 1, n), rng.normal(0.8, 1.6, m)
    one_d_case(f"plain{n}x{m}", u, None, v, None)
    one_d_case(f"weighted{n}x{m}", u, rng.uniform(0.1, 3.0, n), v, rng.uniform(0.1, 3.0, m))
one_d_case("big", rng.lognormal(2, 1, 900), rng.uniform(0, 1, 900), rng.lognormal(2.3, 0.8, 700), None)

# ---- balanced Sinkhorn ---------------------------------------------------------------------------------------

def sinkhorn_np(a, b, C, eps, iters=500000):
    a, b = a / a.sum(), b / b.sum()
    K = np.exp(-C / eps)
    v = np.ones(len(b))
    for _ in range(iters):
        u = a / (K @ v)
        v = b / (K.T @ u)
        err = np.abs(u * (K @ v) - a).sum()
        if err < 1e-15:
            break
    assert err < 1e-13, ("plain Sinkhorn oracle did not converge", err)
    P = u[:, None] * K * v[None, :]
    ab = np.outer(a, b)
    s = P > 0
    kl = float(np.sum(P[s] * np.log(P[s] / ab[s])) - P.sum() + 1.0)
    return P, float((P * C).sum()), float((P * C).sum() + eps * kl)


def sqdist(x, y):
    return ((x[:, None, :] - y[None, :, :]) ** 2).sum(-1)


def sink_case(tag, a, b, C, eps):
    P, cost, obj = sinkhorn_np(a, b, C, eps)
    n, m = C.shape
    out.append(f"sink {tag} {eps!r} {cost!r} {obj!r} ; {fmt(a)} ; {fmt(b)} ; {n} {m} ; {fmt(C)} ; {fmt(P)}")


for n, m, eps in [(5, 7, 1.0), (12, 9, 0.3), (20, 25, 0.1), (30, 30, 0.05)]:
    x, y = rng.normal(0, 1, (n, 2)), rng.normal(0.5, 1.2, (m, 2))
    sink_case(f"pts{n}x{m}", rng.uniform(0.2, 2.0, n), np.ones(m), sqdist(x, y), eps)
a0 = rng.uniform(0.2, 2.0, 10)
a0[3] = 0.0  # a zero weight: its row of the plan must be zero, not NaN
b0 = rng.uniform(0.2, 2.0, 8)
b0[0] = 0.0
sink_case("zeros10x8", a0, b0, rng.uniform(0, 3, (10, 8)), 0.2)
sink_case("rand3d15x11", np.ones(15), rng.uniform(0.5, 1.5, 11), sqdist(rng.normal(0, 1, (15, 3)), rng.normal(0, 1, (11, 3))), 0.5)

# exact LP against which a small-eps log-domain Sinkhorn is bounded
for n, m in [(6, 6), (8, 11), (15, 12), (25, 20)]:
    a, b = rng.uniform(0.2, 2.0, n), rng.uniform(0.2, 2.0, m)
    a, b = a / a.sum(), b / b.sum()
    C = sqdist(rng.normal(0, 1, (n, 2)), rng.normal(0.3, 1, (m, 2)))
    lp = lp_ot(a, b, C)[0]
    out.append(f"lp lp{n}x{m} {lp!r} ; {fmt(a)} ; {fmt(b)} ; {n} {m} ; {fmt(C)}")

# ---- unbalanced ----------------------------------------------------------------------------------------------

def unbalanced_np(a, b, C, eps, rho, iters=500000):
    """Chizat et al. 2018 scaling with entropy KL(P | a x b): K = (a x b) exp(-C/eps), u = (a / Kv)^tau."""
    tau = rho / (rho + eps)
    K = np.outer(a, b) * np.exp(-C / eps)
    u, v = np.ones(len(a)), np.ones(len(b))
    for _ in range(iters):
        un = (a / (K @ v)) ** tau
        vn = (b / (K.T @ un)) ** tau
        d = max(np.abs(np.log(un / u)).max(), np.abs(np.log(vn / v)).max()) * eps
        u, v = un, vn
        if d < 1e-15:
            break
    assert d < 1e-13, ("unbalanced oracle did not converge", d)
    P = u[:, None] * K * v[None, :]

    def gkl(p, q):
        s = p > 0
        return float(np.sum(p[s] * np.log(p[s] / q[s])) - p.sum() + q.sum())
    cost = float((P * C).sum())
    obj = cost + eps * gkl(P.ravel(), np.outer(a, b).ravel()) + rho * (gkl(P.sum(1), a) + gkl(P.sum(0), b))
    return P, cost, obj


for tag, n, m, eps, rho, ma, mb in [("bal", 8, 6, 0.3, 1.0, 1.0, 1.0), ("massdiff", 10, 9, 0.2, 0.5, 2.0, 1.0),
                                    ("tight", 7, 12, 0.5, 20.0, 1.3, 0.7), ("loose", 12, 12, 0.1, 0.05, 1.0, 3.0)]:
    a = rng.uniform(0.2, 2.0, n)
    b = rng.uniform(0.2, 2.0, m)
    a, b = ma * a / a.sum(), mb * b / b.sum()
    C = sqdist(rng.normal(0, 1, (n, 2)), rng.normal(0.4, 1, (m, 2)))
    P, cost, obj = unbalanced_np(a, b, C, eps, rho)
    out.append(f"unb {tag} {eps!r} {rho!r} {cost!r} {obj!r} ; {fmt(a)} ; {fmt(b)} ; {n} {m} ; {fmt(C)} ; {fmt(P)}")

# ---- Sinkhorn divergence -------------------------------------------------------------------------------------

def symmetric_np(a, C, eps, iters=500000):
    """OT_eps(a, a) by the symmetric scaling u <- sqrt(u * a / Ku) (Knight 2008), plan diag(u) K diag(u). The
    alternating u/v scaling stalls on these symmetric problems (row error stuck near 1e-8 after 3e5 iterations)."""
    a = a / a.sum()
    K = np.exp(-C / eps)
    u = np.ones(len(a))
    for _ in range(iters):
        u = np.sqrt(u * a / (K @ u))
        if np.abs(u * (K @ u) - a).sum() < 1e-15:
            break
    else:
        raise RuntimeError("symmetric scaling did not converge")
    P = u[:, None] * K * u[None, :]
    ab = np.outer(a, a)
    return float((P * C).sum() + eps * (np.sum(P * np.log(P / ab)) - P.sum() + 1.0))


def divergence_np(x, xw, y, yw, eps):
    a, b = norm_w(x, xw), norm_w(y, yw)
    return sinkhorn_np(a, b, sqdist(x, y), eps)[2] - 0.5 * (symmetric_np(a, sqdist(x, x), eps) + symmetric_np(b, sqdist(y, y), eps))


for tag, n, m, d, eps, weighted in [("d2", 15, 12, 2, 0.5, False), ("d3w", 20, 18, 3, 0.3, True), ("d1", 25, 30, 1, 0.1, True)]:
    x, y = rng.normal(0, 1, (n, d)), rng.normal(0.6, 1.3, (m, d))
    xw = rng.uniform(0.2, 2, n) if weighted else None
    yw = rng.uniform(0.2, 2, m) if weighted else None
    out.append(f"div {tag} {eps!r} {divergence_np(x, xw, y, yw, eps)!r} ; {d} ; {fmt(x)} ; {fw(xw)} ; {fmt(y)} ; {fw(yw)}")

# ---- sliced Wasserstein along given directions ---------------------------------------------------------------

for tag, n, m, d, k, p, weighted in [("p1", 30, 25, 3, 10, 1.0, False), ("p2w", 40, 35, 4, 16, 2.0, True), ("p2d2", 50, 20, 2, 7, 2.0, False)]:
    x, y = rng.normal(0, 1, (n, d)), rng.standard_t(4, (m, d)) + 0.3
    xw = rng.uniform(0.2, 2, n) if weighted else None
    yw = rng.uniform(0.2, 2, m) if weighted else None
    dirs = rng.normal(0, 1, (k, d))
    dirs /= np.linalg.norm(dirs, axis=1, keepdims=True)
    terms = []
    for th in dirs:
        px, py = x @ th, y @ th
        terms.append(stats.wasserstein_distance(px, py, xw, yw) if p == 1.0 else quantile_wp(px, xw, py, yw, p) ** p)
    sw = float(np.mean(terms) ** (1.0 / p))
    out.append(f"swdir {tag} {p!r} {sw!r} ; {d} ; {fmt(x)} ; {fw(xw)} ; {fmt(y)} ; {fw(yw)} ; {fmt(dirs)}")

# ---- Gaussian W2 ---------------------------------------------------------------------------------------------

def gauss_w2(m1, s1, m2, s2):
    l, V = np.linalg.eigh(s2)
    r = V @ np.diag(np.sqrt(np.clip(l, 0, None))) @ V.T
    M = r @ s1 @ r
    tr = np.sqrt(np.clip(np.linalg.eigvalsh(0.5 * (M + M.T)), 0, None)).sum()
    w = float(((m1 - m2) ** 2).sum() + np.trace(s1) + np.trace(s2) - 2 * tr)
    alt = float(((m1 - m2) ** 2).sum() + np.trace(s1 + s2 - 2 * np.real(linalg.sqrtm(s1 @ s2))))
    assert abs(w - alt) <= 1e-8 * max(1.0, w), (w, alt)
    return w


for d in (1, 2, 3, 5, 8):
    for rep in range(2):
        A, B = rng.normal(0, 1, (d, d)), rng.normal(0, 1, (d, d))
        s1, s2 = A @ A.T + 0.1 * np.eye(d), B @ B.T + 0.1 * np.eye(d)
        m1, m2 = rng.normal(0, 2, d), rng.normal(0, 2, d)
        out.append(f"gauss d{d}r{rep} {gauss_w2(m1, s1, m2, s2)!r} ; {d} ; {fmt(m1)} ; {fmt(s1)} ; {fmt(m2)} ; {fmt(s2)}")

# ---- barycenters ---------------------------------------------------------------------------------------------

def bary1d_np(samples, lams, ng):
    lams = np.asarray(lams, float) / np.sum(lams)
    t = (np.arange(ng) + 0.5) / ng
    res = np.zeros(ng)
    for (x, w), l in zip(samples, lams):
        o = np.argsort(x, kind="stable")
        raw = np.ones(len(x)) if w is None else np.asarray(w, float)
        # cumulative raw weight divided once: for unit weights the levels are exactly k/n, so a grid level that lands
        # on a step (0.05 with 20 values and 50 levels) takes the lower value, as inf{x : F(x) >= t} requires
        cw = np.cumsum(raw[o]) / raw.sum()
        res += l * x[o][np.minimum(np.searchsorted(cw, t, side="left"), len(x) - 1)]
    return res


for tag, sizes, ng, weighted in [("two", (20, 30), 50, False), ("three_w", (15, 40, 9), 64, True), ("five", (8, 8, 30, 12, 50), 37, True)]:
    samples = [(rng.normal(rng.uniform(-2, 2), rng.uniform(0.5, 2), s), rng.uniform(0.1, 3, s) if weighted else None) for s in sizes]
    lams = rng.uniform(0.2, 2, len(sizes))
    want = bary1d_np(samples, lams, ng)
    groups = " ; ".join(f"{fmt(x)} ; {fw(w)}" for x, w in samples)
    out.append(f"bary1d {tag} {ng} ; {fmt(lams)} ; {fmt(want)} ; {groups}")


def ebary_np(hists, lams, C, eps, iters=200000):
    lams = np.asarray(lams, float) / np.sum(lams)
    hists = [h / h.sum() for h in hists]
    K = np.exp(-C / eps)
    v = [np.ones(len(C)) for _ in hists]
    p = np.zeros(len(C))
    for _ in range(iters):
        u = [h / (K @ vk) for h, vk in zip(hists, v)]
        ktu = [K.T @ uk for uk in u]
        pn = np.exp(sum(l * np.log(k) for l, k in zip(lams, ktu)))
        v = [pn / k for k in ktu]
        ch = np.abs(pn - p).sum()
        p = pn
        if ch < 1e-15:
            break
    assert ch < 1e-13, ("barycenter oracle did not converge", ch)
    return p / p.sum()


for tag, n, k, eps in [("bumps2", 40, 2, 0.01), ("mix3", 30, 3, 0.02), ("rand4", 25, 4, 0.05)]:
    g = np.linspace(0, 1, n)
    C = np.subtract.outer(g, g) ** 2
    if tag == "bumps2":
        hists = [np.exp(-(g - c) ** 2 / 0.004) + 1e-3 for c in (0.2, 0.7)]
    else:
        hists = [rng.uniform(0, 1, n) ** 3 for _ in range(k)]
        hists[0][::3] = 0.0  # empty bins
    lams = rng.uniform(0.3, 2, k)
    want = ebary_np(hists, lams, C, eps)
    out.append(f"ebary {tag} {eps!r} {n} ; {fmt(lams)} ; {fmt(C)} ; {fmt(want)} ; " + " ; ".join(fmt(h) for h in hists))

# ---- LOT embedding -------------------------------------------------------------------------------------------

def lot_np(R, rw, S, sw, eps):
    a, b = norm_w(R, rw), norm_w(S, sw)
    P = sinkhorn_np(a, b, sqdist(R, S), eps)[0]
    T = (P @ S) / a[:, None]
    return ((T - R) * np.sqrt(a)[:, None]).ravel()


for tag, nr, ns, d, eps, weighted in [("d2", 15, 25, 2, 0.1, False), ("d3w", 20, 30, 3, 0.2, True), ("d1", 12, 40, 1, 0.05, True)]:
    R, S = rng.normal(0, 1, (nr, d)), rng.normal(0.5, 1.4, (ns, d))
    rw = rng.uniform(0.2, 2, nr) if weighted else None
    sw = rng.uniform(0.2, 2, ns) if weighted else None
    out.append(f"lot {tag} {eps!r} ; {d} ; {fmt(R)} ; {fw(rw)} ; {fmt(S)} ; {fw(sw)} ; {fmt(lot_np(R, rw, S, sw, eps))}")

open("rust/crates/sf-core/tests/reference_ot.txt", "w").write("\n".join(out) + "\n")
print(len(out), "cases")
