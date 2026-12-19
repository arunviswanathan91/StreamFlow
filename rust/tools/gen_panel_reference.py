"""Writes rust/crates/sf-core/tests/reference_panel.txt: NumPy / SciPy answers for sf_core::panel.

Run from the repo root:
    "<streamflow sub>/py-env/Scripts/python.exe" -I rust/tools/gen_panel_reference.py

Oracles: numpy.interp + numpy.trapezoid (numpy 2's name for trapz) for predicted signatures;
numpy.linalg.svd / cond / inv / slogdet / eigvalsh for diagnostics; numpy.linalg.pinv for the unmixing matrix
behind the spread prediction; scipy.optimize.linear_sum_assignment for the Hungarian method.

All spectra are SYNTHETIC Gaussian shapes (no dye database is used or shipped).
"""
import numpy as np
from scipy.optimize import linear_sum_assignment

trapz = getattr(np, "trapezoid", None) or np.trapz
rng = np.random.default_rng(20261206)
out = []


def fmt(a):
    return " ".join(repr(float(v)) for v in np.ravel(a))


def gauss(x, c, w):
    return np.exp(-0.5 * ((x - c) / w) ** 2)


# ---- predicted signatures -------------------------------------------------------------------------------

def predict(lasers, dets, dyes):
    """lasers: [(nm, power or None)]; dets: [(laser, ('tophat', c, bw) | ('curve', xs, ts))];
    dyes: [(brightness or None, exx, exy, emx, emy)]."""
    L, D, F = len(lasers), len(dets), len(dyes)
    if all(p is not None for _, p in lasers):
        top = max(p for _, p in lasers)
        power = [p / top for _, p in lasers]
    else:
        power = [1.0] * L
    E = np.zeros((L, F)); Fr = np.zeros((D, F)); raw = np.zeros((D, F))
    for j, (b, exx, exy, emx, emy) in enumerate(dyes):
        b = 1.0 if b is None else b
        for l, (nm, _) in enumerate(lasers):
            E[l, j] = np.interp(nm, exx, exy, left=0.0, right=0.0)
        total = trapz(emy, emx)
        for d, (l, filt) in enumerate(dets):
            if filt[0] == "tophat":
                lo, hi = filt[1] - filt[2] / 2, filt[1] + filt[2] / 2
                g = np.union1d(emx[(emx > lo) & (emx < hi)], [lo, hi])
                num = trapz(np.interp(g, emx, emy, left=0.0, right=0.0), g)
            else:
                tx, ty = filt[1], filt[2]
                g = np.union1d(emx, tx)
                num = trapz(np.interp(g, emx, emy, left=0.0, right=0.0) * np.interp(g, tx, ty, left=0.0, right=0.0), g)
            Fr[d, j] = num / total
            raw[d, j] = E[l, j] * Fr[d, j] * power[l] * b
    peaks = raw.max(axis=0)
    return E, Fr, raw / peaks, peaks / peaks.max()


def sig_case(name, lasers, dets, dyes):
    E, Fr, M, rel = predict(lasers, dets, dyes)
    out.append(f"sig {name}")
    for nm, p in lasers:
        out.append(f"laser {nm!r} {'nan' if p is None else repr(float(p))}")
    for l, filt in dets:
        if filt[0] == "tophat":
            out.append(f"tophat {l} {float(filt[1])!r} {float(filt[2])!r}")
        else:
            out.append(f"curve {l} ; {fmt(filt[1])} ; {fmt(filt[2])}")
    for b, exx, exy, emx, emy in dyes:
        out.append(f"dye {'nan' if b is None else repr(float(b))} ; {fmt(exx)} ; {fmt(exy)} ; {fmt(emx)} ; {fmt(emy)}")
    out.append(f"expect ; {fmt(E)} ; {fmt(Fr)} ; {fmt(M)} ; {fmt(rel)}")
    out.append("end")
    return M


def make_dye(ex_c, em_c, step, irregular=False, second=None, bright=None):
    if irregular:
        exx = np.sort(np.unique(np.round(rng.uniform(280, 720, 160), 3)))
        emx = np.sort(np.unique(np.round(rng.uniform(380, 820, 220), 3)))
    else:
        exx = np.arange(280.0, 720.0 + 1e-9, step)
        emx = np.arange(380.0, 820.0 + 1e-9, step)
    exy = gauss(exx, ex_c, 22.0) + 0.2 * gauss(exx, ex_c - 90.0, 25.0)
    emy = gauss(emx, em_c, 18.0 + 0.05 * (em_c - 400))
    if second is not None:
        emy = emy + 0.35 * gauss(emx, second, 25.0)
    return (bright, exx, exy, emx, emy)


# instrument 1: five lasers, top-hat filters, no powers
lasers1 = [(355.0, None), (405.0, None), (488.0, None), (561.0, None), (640.0, None)]
dets1 = []
for l, (nm, _) in enumerate(lasers1):
    for c in np.arange(nm + 25.0, 800.0, 45.0)[:6]:
        dets1.append((l, ("tophat", float(c), float(rng.choice([10.0, 15.0, 20.0, 30.0, 40.0])))))
dyes1 = [
    make_dye(350, 450, 1.0, bright=0.6),
    make_dye(405, 421, 1.0, bright=1.0),
    make_dye(405, 510, 2.0, second=600),
    make_dye(410, 520, 1.0, bright=0.4),          # close to the previous dye: a similar pair
    make_dye(488, 525, 1.0, irregular=True, bright=0.8),
    make_dye(495, 575, 0.5, bright=0.5),
    make_dye(561, 585, 1.0, second=700, bright=0.9),
    make_dye(640, 665, 1.0, bright=1.2),
    make_dye(645, 780, 1.0, irregular=True),
]
M1 = sig_case("five_lasers_tophat", lasers1, dets1, dyes1)

# instrument 2: three lasers with powers, measured-looking (sampled) transmission curves and a few top hats
lasers2 = [(405.0, 100.0), (488.0, 50.0), (640.0, 80.0)]
dets2 = []
for l, (nm, _) in enumerate(lasers2):
    for c in np.arange(nm + 30.0, 800.0, 55.0)[:5]:
        if rng.random() < 0.7:
            w = float(rng.uniform(12, 35))
            xs = np.array([c - w / 2 - 6, c - w / 2, c - w / 2 + 3, c + w / 2 - 3, c + w / 2, c + w / 2 + 6])
            ts = np.array([0.0, 0.3, 0.92, 0.9, 0.25, 0.0])
            dets2.append((l, ("curve", xs, ts)))
        else:
            dets2.append((l, ("tophat", float(c), 25.0)))
dyes2 = [make_dye(c_ex, c_em, 1.0, bright=b) for c_ex, c_em, b in [(405, 450, 1.0), (408, 530, 0.7), (488, 520, 0.9), (490, 690, 0.4), (640, 670, 1.1), (645, 720, None)]]
M2 = sig_case("three_lasers_powered_curves", lasers2, dets2, dyes2)

# ---- diagnostics --------------------------------------------------------------------------------------

def diag_case(name, M, var):
    d, f = M.shape
    s = np.linalg.svd(M, compute_uv=False)
    p = s / s.sum()
    erank = float(np.exp(-np.sum(p[p > 0] * np.log(p[p > 0]))))
    A = M if var is None else M / np.sqrt(var)[:, None]
    G = A.T @ A
    Ginv = np.linalg.inv(G)
    # cross-check inv against the SVD route; the case is only kept when they agree
    _, sa, vt = np.linalg.svd(A, full_matrices=False)
    G2 = vt.T @ np.diag(1 / sa ** 2) @ vt
    assert np.abs(Ginv - G2).max() <= 1e-10 * np.abs(G2).max(), name
    vif = np.diag(Ginv) * np.diag(G)
    sign, logdet = np.linalg.slogdet(G)
    assert sign > 0
    norms = np.linalg.norm(M, axis=0)
    cos = (M.T @ M) / np.outer(norms, norms)
    out.append(
        f"diag {name} {d} {f} ; {fmt(M)} ; {'none' if var is None else fmt(var)} ; {fmt(s)} ; {float(np.linalg.cond(M))!r} ; "
        f"{erank!r} ; {fmt(vif)} ; {float(np.trace(Ginv))!r} {float(logdet)!r} {float(np.linalg.eigvalsh(G).min())!r} ; {fmt(cos)}"
    )


diag_case("predicted1", M1, None)
diag_case("predicted2", M2, None)
diag_case("predicted1_weighted", M1, 50.0 + 400.0 * M1.sum(axis=1))
for t in range(5):
    d, f = int(rng.integers(8, 41)), int(rng.integers(2, 9))
    f = min(f, d)
    peaks = np.sort(rng.uniform(0, d - 1, f))
    x = np.arange(d)[:, None]
    M = gauss(x, peaks[None, :], rng.uniform(1.0, 3.0, f)[None, :]) + 0.02 * rng.random((d, f))
    M = M / M.max(axis=0)
    var = None if t % 2 == 0 else rng.uniform(10, 500, d)
    diag_case(f"random{t}", M, var)
# a near-collinear pair (cosine about 0.99): condition in the hundreds
x = np.arange(24)[:, None]
Mc = gauss(x, np.array([[3.0, 9.0, 9.6, 16.0, 20.0]]), 2.2)
diag_case("near_collinear", Mc / Mc.max(axis=0), None)

# ---- spread prediction --------------------------------------------------------------------------------

def spread_case(name, M, var, bg, gain, a):
    d, f = M.shape
    if var is None:
        U = np.linalg.pinv(M)
    else:
        U = np.linalg.pinv(M / np.sqrt(var)[:, None]) / np.sqrt(var)[None, :]
    sigma = bg + gain * (M @ a)
    variance = (U ** 2) @ sigma
    ss = np.sqrt(gain * ((U ** 2) @ M)).T  # row = spilling dye k, column = receiving dye i
    out.append(
        f"spread {name} {d} {f} ; {fmt(M)} ; {'ols' if var is None else fmt(var)} ; {fmt(bg)} ; {float(gain)!r} ; {fmt(a)} ; "
        f"{fmt(variance)} ; {fmt(ss)} ; {fmt(U)}"
    )


for name, M in [("predicted1", M1), ("predicted2", M2), ("near_collinear", Mc / Mc.max(axis=0))]:
    d, f = M.shape
    a = rng.choice([0.0, 500.0, 5000.0, 50000.0], f)
    bg = rng.uniform(20, 400, d)
    spread_case(name + "_ols", M, None, bg, 1.7, a)
    true_var = bg + 1.7 * (M @ a)
    spread_case(name + "_wls_true", M, true_var, bg, 1.7, a)
    spread_case(name + "_wls_other", M, rng.uniform(50, 900, d), bg, 0.6, a)

# ---- Hungarian ----------------------------------------------------------------------------------------

def hung(cost, tag):
    r, c = linear_sum_assignment(cost)
    out.append(f"hung {tag} {cost.shape[0]} {cost.shape[1]} {float(cost[r, c].sum())!r} ; {fmt(cost)}")


for n in [1, 2, 3, 5, 8, 13, 21, 34, 40]:
    hung(rng.normal(0, 1, (n, n)), f"gauss{n}")
for n in [4, 7, 12, 25]:
    hung(rng.integers(0, 4, (n, n)).astype(float), f"ties{n}")
for r, c in [(3, 7), (7, 3), (10, 25), (25, 10), (1, 9), (9, 1), (16, 17)]:
    hung(rng.uniform(-5, 5, (r, c)), f"rect{r}x{c}")
hung(-np.outer(rng.uniform(0.1, 3, 12), rng.uniform(0.2, 1, 15)), "brightness12x15")

open("rust/crates/sf-core/tests/reference_panel.txt", "w").write("\n".join(out) + "\n")
print(sum(1 for l in out if l.split(" ")[0] in ("sig", "diag", "spread", "hung")), "cases")
