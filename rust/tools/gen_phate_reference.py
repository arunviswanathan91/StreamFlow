"""Writes rust/crates/sf-core/tests/reference_phate.txt: a NumPy/SciPy/scikit-learn oracle for sf_core::phate.

Run from the repo root:
    "<streamflow sub>/py-env/Scripts/python.exe" -I rust/tools/gen_phate_reference.py

LICENCE: written from Moon et al., Nature Biotechnology 37:1482 (2019), Online Methods (PMC7073148) only. The PHATE
package and repositories are under a non-commercial licence and are NOT imported, opened or read here.

* alpha-decaying kernel (Eq. 3) with eps_k = distance to the k-th nearest neighbour, self excluded
  (scipy.spatial.distance.cdist, numpy sort);
* P = row-normalised kernel; eigenvalues of D^-1/2 K D^-1/2 by numpy.linalg.eigvalsh;
* von Neumann entropy (natural log) for t = 1..100 and the two-line knee;
* potential distances of P^t (numpy.linalg.matrix_power, -log with a 1e-300 floor, cdist);
* classical MDS by numpy.linalg.eigh (compared through its pairwise distances, rotation-free);
* metric MDS by sklearn.manifold.smacof (metric, from the classical MDS start, a fixed number of Guttman rounds).
"""
import numpy as np
from scipy.spatial.distance import cdist
from sklearn.manifold import smacof

rng = np.random.default_rng(20261228)
out = []


def fmt(a):
    return " ".join(repr(float(v)) for v in np.ravel(a))


def kernel(X, k, alpha):
    D = cdist(X, X)
    eps = np.sort(D, axis=1)[:, k]  # column 0 is the point itself
    K = 0.5 * np.exp(-(D / eps[:, None]) ** alpha) + 0.5 * np.exp(-(D / eps[None, :]) ** alpha)
    return K


def knee(y):
    m = len(y)
    best, be = 1, np.inf
    for c in range(1, m - 1):
        e = 0.0
        for a, b in [(0, c), (c, m - 1)]:
            xs = np.arange(a, b + 1)
            f = y[a] + (y[b] - y[a]) * (xs - a) / (b - a)
            e += ((y[a:b + 1] - f) ** 2).sum()
        if e < be:
            best, be = c, e
    return best + 1


def entropy(lam, tmax):
    h = []
    for t in range(1, tmax + 1):
        p = np.abs(lam) ** t
        p = p / p.sum()
        p = p[p > 0]
        h.append(-(p * np.log(p)).sum())
    return np.array(h)


def cmds(V, dims):
    m = len(V)
    J = np.eye(m) - np.ones((m, m)) / m
    B = -0.5 * J @ (V ** 2) @ J
    w, U = np.linalg.eigh(B)
    idx = np.argsort(w)[::-1][:dims]
    return U[:, idx] * np.sqrt(np.maximum(w[idx], 0))


def case(tag, X, k, alpha, rounds):
    n, d = X.shape
    K = kernel(X, k, alpha)
    deg = K.sum(axis=1)
    P = K / deg[:, None]
    lam = np.linalg.eigvalsh(K / np.sqrt(np.outer(deg, deg)))[::-1]
    H = entropy(lam, 100)
    t = knee(H)
    Pt = np.linalg.matrix_power(P, t)
    U = -np.log(np.maximum(Pt, 1e-300))
    V = cdist(U, U)
    Y0 = cmds(V, 2)
    Y, stress = smacof(V, metric=True, n_components=2, init=Y0, n_init=1, max_iter=rounds, eps=0.0, normalized_stress=False)
    out.append(f"case {tag} {n} {d} {k} {alpha!r} {rounds} ; {fmt(X)} ; {fmt(K)} ; {fmt(H)} ; {t} ; {fmt(V)} ; {fmt(cdist(Y0, Y0))} ; {fmt(cdist(Y, Y))}")
    print(f"  {tag}: n {n}, t {t}, stress after {rounds} SMACOF rounds {float(stress):.6g}")


def branches(per, noise, nb, dim):
    pts = []
    for b in range(nb):
        for s in np.linspace(0, 10, per):
            p = np.zeros(dim)
            if b == 0:
                p[:4] = s
            else:
                p[:4] = 10
                p[4 * b:4 * b + 4] = s
            pts.append(p + noise * rng.normal(size=dim))
    return np.array(pts)


case("tree3", branches(40, 0.5, 3, 16), 5, 10.0, 30)
case("tree4", branches(30, 0.8, 4, 20), 6, 8.0, 30)
circle = np.column_stack([np.cos(np.linspace(0, 2 * np.pi, 90, endpoint=False)), np.sin(np.linspace(0, 2 * np.pi, 90, endpoint=False))])
case("circle", circle * 5 + 0.05 * rng.normal(size=(90, 2)), 4, 10.0, 30)

open("rust/crates/sf-core/tests/reference_phate.txt", "w").write("\n".join(out) + "\n")
print(len(out), "lines")
