"""Writes rust/crates/sf-core/tests/reference_tmix.txt: a NumPy/SciPy oracle for sf_core::tmix.

Run from the repo root:
    "<streamflow sub>/py-env/Scripts/python.exe" -I rust/tools/gen_tmix_reference.py

From Lo, Brinkman & Gottardo (Cytometry A 2008) and Lo & Gottardo (Statistics and Computing 2012); no flowClust code
was read. From the same starting partition, an EM independent of the Rust code in its numerics:
* component densities by scipy.stats.multivariate_t(loc, shape, df).logpdf, log-sum-exp by scipy.special.logsumexp;
* the Box-Cox lambda by scipy.optimize.minimize_scalar (bounded Brent) on the profiled criterion
  -1/2 sum_g n_g log|Sigma_g(lambda)| - (lambda - 1) sum log|y| (log-determinants by numpy.linalg.slogdet);
* mu, Sigma by the weighted formulas (Sigma divided by n_g); run until the relative change of the log-likelihood is
  below 1e-13; outlier cut-off from scipy.stats.f.ppf.
"""
import numpy as np
from scipy.optimize import minimize_scalar
from scipy.special import logsumexp
from scipy.stats import f as fdist, multivariate_t

rng = np.random.default_rng(20261227)
out = []


def fmt(a):
    return " ".join(repr(float(v)) for v in np.ravel(a))


def ifmt(a):
    return " ".join(str(int(v)) for v in np.ravel(a))


def bc(y, lam):
    return (np.sign(y) * np.abs(y) ** lam - 1) / lam


def moments(Y, z, u):
    k = z.shape[1]
    ng = z.sum(axis=0)
    mus, sig = [], []
    for g in range(k):
        w = z[:, g] * u[:, g]
        mu = (w[:, None] * Y).sum(axis=0) / w.sum()
        D = Y - mu
        S = (w[:, None] * D).T @ D / ng[g]
        mus.append(mu)
        sig.append(S)
    return np.array(mus), sig, ng


def fit(X, labels, k, nu, transform, lo=0.01, hi=3.0, tol=1e-13, max_iter=5000):
    n, d = X.shape
    logabs = np.log(np.abs(X)).sum() if transform != "none" else 0.0
    z = np.eye(k)[labels]
    u = np.ones((n, k))
    lam = 1.0 if transform == "estimate" else (transform if isinstance(transform, float) else None)

    def mstep(z, u, lam):
        ng = z.sum(axis=0)
        if transform == "estimate":
            def neg(l):
                _, sig, _ = moments(bc(X, l), z, u)
                return 0.5 * sum(ng[g] * np.linalg.slogdet(sig[g])[1] for g in range(k)) - (l - 1) * logabs
            lam = minimize_scalar(neg, bounds=(lo, hi), method="bounded", options=dict(xatol=1e-12, maxiter=500)).x
        Y = bc(X, lam) if lam is not None else X
        mu, sig, ng = moments(Y, z, u)
        return lam, ng / n, mu, sig

    def estep(lam, pi, mu, sig):
        Y = bc(X, lam) if lam is not None else X
        lp = np.column_stack([np.log(pi[g]) + multivariate_t(loc=mu[g], shape=sig[g], df=nu).logpdf(Y) for g in range(k)])
        lse = logsumexp(lp, axis=1)
        z = np.exp(lp - lse[:, None])
        u = np.empty((n, k))
        for g in range(k):
            D = Y - mu[g]
            delta = np.einsum("ij,jk,ik->i", D, np.linalg.inv(sig[g]), D)
            u[:, g] = (nu + d) / (nu + delta)
        jac = (lam - 1) * logabs if lam is not None else 0.0
        return z, u, lse.sum() + jac

    lam, pi, mu, sig = mstep(z, u, lam)
    trace = []
    for _ in range(max_iter):
        z, u, ll = estep(lam, pi, mu, sig)
        if trace and abs(ll - trace[-1]) <= tol * abs(trace[-1]):
            trace.append(ll)
            break
        trace.append(ll)
        lam, pi, mu, sig = mstep(z, u, lam)
    assert all(b >= a - 1e-9 * abs(a) for a, b in zip(trace, trace[1:])), "oracle likelihood fell"
    return lam, pi, mu, sig, z, u, trace[-1]


def case(tag, X, labels, k, transform, nu=4.0, level=0.9):
    n, d = X.shape
    lam, pi, mu, sig, z, u, ll = fit(X, labels, k, nu, transform)
    lab = z.argmax(axis=1)
    F = fdist.ppf(level, d, nu)
    cut = (nu + d) / (nu + d * F)
    outl = u[np.arange(n), lab] < cut
    tr = "estimate" if transform == "estimate" else ("none" if transform == "none" else f"fixed:{transform!r}")
    out.append(f"case {tag} {n} {d} {k} {tr} {nu!r} {level!r} ; {fmt(X)} ; {ifmt(labels)} ; {float(lam if lam is not None else -1.0)!r} "
               f"; {fmt(pi)} ; {fmt(mu)} ; {fmt(np.array(sig))} ; {float(ll)!r} ; {fmt(z)} ; {ifmt(outl)} ; {float(cut)!r}")
    print(f"  {tag}: lambda {lam}, log L {ll:.6f}, {int(outl.sum())} outliers, cut-off {cut:.6f}")


def lognormal_clusters(sizes, centres, sd, extra=0):
    X, t = [], []
    for c, (s, m) in enumerate(zip(sizes, centres)):
        X.append(np.exp(np.asarray(m) + sd * rng.normal(size=(s, len(m)))))
        t += [c] * s
    X = np.vstack(X)
    if extra:
        X = np.vstack([X, rng.uniform(20, 200, (extra, X.shape[1]))])
        t += [0] * extra
    return X, np.array(t)


X, t = lognormal_clusters([150, 120, 100], [[1, 1], [3, 1.2], [2, 3]], 0.25, extra=8)
case("est3", X, t % 3, 3, "estimate")
X, t = lognormal_clusters([200, 150], [[1, 2, 1], [2.5, 1, 2]], 0.3)
start = np.where(rng.random(len(t)) < 0.8, t, 1 - t)
case("est2_3d", X, start, 2, "estimate")
X, t = lognormal_clusters([120, 120], [[1, 1], [2.5, 2.5]], 0.3)
case("fixed05", X, t, 2, 0.5)
# interior optimum: clusters symmetric on the Box-Cox scale with lambda = 0.5, back-transformed
T = np.vstack([[4.0, 5.0] + 0.6 * rng.normal(size=(180, 2)), [8.0, 6.0] + 0.6 * rng.normal(size=(140, 2))])
X = (0.5 * T + 1) ** 2
case("est_interior", X, np.repeat([0, 1], [180, 140]), 2, "estimate")
X = np.vstack([rng.standard_t(4, size=(150, 2)) + [0, 0], rng.standard_t(4, size=(150, 2)) + [6, 1]])
case("none", X, np.repeat([0, 1], 150), 2, "none")

open("rust/crates/sf-core/tests/reference_tmix.txt", "w").write("\n".join(out) + "\n")
print(len(out), "lines")
