r"""Writes rust/crates/sf-core/tests/reference_mixture.txt for sf_core::mixture.

Gaussian part: scikit-learn's GaussianMixture (BSD-3) on 3-D data with four populations of different shapes, for
full, diagonal and tied covariances and for k = 1..6 (full). For every fit the k-means START scikit-learn used
inside fit() is written with the result (weights, means, covariances, total log-likelihood, BIC, iterations,
labels), so the Rust port can start from the same assignment and must follow the same path. ICL is computed here
from scikit-learn's posteriors as BIC - 2 sum_i ln max_k tau_ik (Biernacki et al. 2000, MAP form).

t part: scikit-learn has no t mixture, so an independent NumPy implementation of Peel & McLachlan's (2000) ECM
algorithm is written below from the paper (CM step for nu solved with scipy's brentq), run on heavy-tailed 2-D data
from the same kind of start (scikit-learn's KMeans). The Rust fit must agree with it.

    "<streamflow sub>\py-env\Scripts\python.exe" rust\tools\gen_mixture_reference.py
"""
import os
import numpy as np
import sklearn
from scipy.special import digamma, gammaln
from scipy.optimize import brentq
from sklearn.cluster import KMeans
from sklearn.mixture import GaussianMixture

rs = np.random.default_rng(20261210)


def r15(a):
    return np.vectorize(lambda v: float("%.15g" % v))(a)


# ---- Gaussian: four 3-D populations of different size and shape -------------------------------------------------
def blob(n, mean, cov):
    return rs.multivariate_normal(mean, cov, n)


X = np.vstack([
    blob(500, [0, 0, 0], [[1.0, 0.6, 0.0], [0.6, 1.0, 0.2], [0.0, 0.2, 0.5]]),
    blob(300, [5, 1, -2], [[0.4, 0.0, 0.0], [0.0, 2.0, -0.5], [0.0, -0.5, 1.0]]),
    blob(150, [1, 6, 2], [[0.8, -0.3, 0.1], [-0.3, 0.6, 0.0], [0.1, 0.0, 0.3]]),
    blob(50, [7, 7, 5], [[0.3, 0.0, 0.0], [0.0, 0.3, 0.0], [0.0, 0.0, 0.3]]),
])
truth = np.repeat(np.arange(4), [500, 300, 150, 50])
perm = rs.permutation(len(X))
X, truth = r15(X[perm]), truth[perm]
n, d = X.shape
SEED = 7

fits = []  # (tag, k, covariance_type, start, gm)
for cov in ["full", "diag", "tied"]:
    k = 4
    start = KMeans(n_clusters=k, n_init=1, random_state=np.random.RandomState(SEED)).fit(X).labels_
    gm = GaussianMixture(n_components=k, covariance_type=cov, random_state=SEED).fit(X)
    fits.append(("shape", k, cov, start, gm))
    # run to a tight tolerance as well: the converged optimum, not only the first iterations
    gm = GaussianMixture(n_components=k, covariance_type=cov, random_state=SEED, tol=1e-9, max_iter=2000).fit(X)
    fits.append(("tight", k, cov, start, gm))
for k in range(1, 7):
    start = KMeans(n_clusters=k, n_init=1, random_state=np.random.RandomState(SEED)).fit(X).labels_
    gm = GaussianMixture(n_components=k, covariance_type="full", random_state=SEED).fit(X)
    fits.append(("select", k, "full", start, gm))


def icl(gm, X):
    p = gm.predict_proba(X)
    return gm.bic(X) - 2.0 * np.log(np.maximum(p.max(axis=1), np.finfo(float).tiny)).sum()


# ---- t mixture: ECM after Peel & McLachlan (2000) -----------------------------------------------------------------
def t_logpdf(X, mu, S, nu):
    d = X.shape[1]
    L = np.linalg.cholesky(S)
    y = np.linalg.solve(L, (X - mu).T)
    maha = (y * y).sum(axis=0)
    logdet = 2.0 * np.log(np.diag(L)).sum()
    lp = gammaln(0.5 * (nu + d)) - gammaln(0.5 * nu) - 0.5 * d * np.log(nu * np.pi) - 0.5 * logdet - 0.5 * (nu + d) * np.log1p(maha / nu)
    return lp, maha


def t_mixture(X, start, k, reg=1e-6, tol=1e-3, max_iter=100, nu0=30.0, nu_min=0.5, nu_max=1000.0):
    n, d = X.shape
    eps10 = 10 * np.finfo(float).eps
    R = np.zeros((n, k))
    R[np.arange(n), start] = 1.0
    U = np.ones((n, k))
    nu = np.full(k, nu0)

    def m_step(R, U):
        nk = R.sum(0) + eps10
        W = R * U
        sw = W.sum(0) + eps10
        mu = (W.T @ X) / sw[:, None]
        S = []
        for c in range(k):
            D = X - mu[c]
            S.append((W[:, c, None] * D).T @ D / nk[c] + reg * np.eye(d))
        return nk / nk.sum(), mu, S

    w, mu, S = m_step(R, U)
    lb, n_iter, conv = -np.inf, 0, False
    for it in range(1, max_iter + 1):
        n_iter = it
        prev = lb
        lp = np.zeros((n, k))
        maha = np.zeros((n, k))
        for c in range(k):
            lp[:, c], maha[:, c] = t_logpdf(X, mu[c], S[c], nu[c])
            lp[:, c] += np.log(w[c])
        mx = lp.max(1, keepdims=True)
        lse = (mx + np.log(np.exp(lp - mx).sum(1, keepdims=True)))[:, 0]
        R = np.exp(lp - lse[:, None])
        U = (nu + d) / (nu + maha)
        new_nu = np.empty(k)
        for c in range(k):
            nk = R[:, c].sum()
            half = 0.5 * (nu[c] + d)
            const = 1.0 + (R[:, c] * (np.log(U[:, c]) - U[:, c])).sum() / nk + digamma(half) - np.log(half)
            f = lambda v: -digamma(0.5 * v) + np.log(0.5 * v) + const
            if f(nu_max) >= 0:
                new_nu[c] = nu_max
            elif f(nu_min) <= 0:
                new_nu[c] = nu_min
            else:
                new_nu[c] = brentq(f, nu_min, nu_max, xtol=1e-14, rtol=1e-14)
        nu = new_nu
        w, mu, S = m_step(R, U)
        lb = lse.mean()
        if abs(lb - prev) < tol:
            conv = True
            break
    ll = 0.0
    lp = np.zeros((n, k))
    for c in range(k):
        lp[:, c] = t_logpdf(X, mu[c], S[c], nu[c])[0] + np.log(w[c])
    mx = lp.max(1, keepdims=True)
    lse = (mx + np.log(np.exp(lp - mx).sum(1, keepdims=True)))[:, 0]
    labels = lp.argmax(1)
    return dict(w=w, mu=mu, S=S, nu=nu, ll=lse.sum(), n_iter=n_iter, conv=conv, labels=labels)


# heavy-tailed data: three 2-D t populations (nu = 3) with different scales
def tblob(m, mean, cov, nu):
    z = rs.multivariate_normal(np.zeros(2), cov, m)
    g = rs.chisquare(nu, m) / nu
    return mean + z / np.sqrt(g)[:, None]


T = np.vstack([tblob(400, [0, 0], [[1.0, 0.3], [0.3, 0.6]], 3.0), tblob(250, [8, 2], [[0.5, 0.0], [0.0, 1.5]], 3.0), tblob(150, [3, 9], [[0.7, -0.2], [-0.2, 0.7]], 3.0)])
ttruth = np.repeat(np.arange(3), [400, 250, 150])
perm = rs.permutation(len(T))
T, ttruth = r15(T[perm]), ttruth[perm]
tstart = KMeans(n_clusters=3, n_init=1, random_state=np.random.RandomState(SEED)).fit(T).labels_
tf = t_mixture(T, tstart, 3)
gt = GaussianMixture(n_components=3, covariance_type="full", random_state=SEED).fit(T)
print("scikit-learn", sklearn.__version__, ": t fit nu", tf["nu"], "ll", tf["ll"], "iterations", tf["n_iter"], "; Gaussian ll", gt.score(T) * len(T))

out = os.path.join(os.path.dirname(__file__), "..", "crates", "sf-core", "tests", "reference_mixture.txt")
f8 = lambda a: " ".join(repr(float(v)) for v in np.ravel(a))
with open(out, "w", newline="\n") as fh:
    fh.write("# scikit-learn %s GaussianMixture; t mixture: NumPy ECM (Peel & McLachlan 2000) in gen_mixture_reference.py\n" % sklearn.__version__)
    fh.write("gdata %d %d\n" % (n, d))
    for i in range(n):
        fh.write(" ".join("%.15g" % v for v in X[i]) + " %d\n" % truth[i])
    for tag, k, cov, start, gm in fits:
        # scikit-learn stores diagonal covariances as vectors and a tied one once: written here as k full matrices
        if cov == "full":
            covs = gm.covariances_
        elif cov == "diag":
            covs = np.array([np.diag(v) for v in gm.covariances_])
        else:
            covs = np.array([gm.covariances_] * k)
        fh.write("fit %s %d %s %r %d %d %d %r %r %r\n" % (tag, k, cov, gm.tol, gm.max_iter, gm.n_iter_, int(gm.converged_), float(gm.score(X) * n), float(gm.bic(X)), float(icl(gm, X))))
        fh.write("start " + " ".join(str(v) for v in start) + "\n")
        fh.write("labels " + " ".join(str(v) for v in gm.predict(X)) + "\n")
        fh.write("weights " + f8(gm.weights_) + "\n")
        fh.write("means " + f8(gm.means_) + "\n")
        fh.write("covariances " + f8(covs) + "\n")
    fh.write("tdata %d 2\n" % len(T))
    for i in range(len(T)):
        fh.write("%.15g %.15g %d\n" % (T[i, 0], T[i, 1], ttruth[i]))
    fh.write("tfit 3 %d %d %r %r\n" % (tf["n_iter"], int(tf["conv"]), float(tf["ll"]), float(gt.score(T) * len(T))))
    fh.write("start " + " ".join(str(v) for v in tstart) + "\n")
    fh.write("labels " + " ".join(str(v) for v in tf["labels"]) + "\n")
    fh.write("weights " + f8(tf["w"]) + "\n")
    fh.write("means " + f8(tf["mu"]) + "\n")
    fh.write("covariances " + f8(np.array(tf["S"])) + "\n")
    fh.write("nu " + f8(tf["nu"]) + "\n")
for tag, k, cov, start, gm in fits:
    print(tag, k, cov, "iter", gm.n_iter_, "bic", round(gm.bic(X), 3), "icl", round(icl(gm, X), 3))
print("wrote", os.path.normpath(out))
