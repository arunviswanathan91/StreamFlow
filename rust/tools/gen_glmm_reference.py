"""Independent reference for sf_core::glmm: binomial GLMM with one random intercept, maximum likelihood with the
marginal likelihood integrated by scipy.integrate.quad (not quadrature nodes) and maximised by scipy.optimize
(Nelder-Mead then BFGS); likelihood-ratio test for the condition. numpy/scipy only, from the model's definition.
Run: python -I tools/gen_glmm_reference.py
"""
import numpy as np
from scipy import integrate, optimize, special, stats

# 6 subjects, each with a control and a treated sample (paired); cells in the cluster out of the cells
y = np.array([52, 71, 30, 49, 88, 120, 41, 66, 60, 70, 25, 47], float)
n = np.array([510, 495, 480, 520, 505, 498, 515, 490, 500, 502, 470, 488], float)
subject = np.array([0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5])
treated = np.array([0, 1] * 6, float)
X = np.column_stack([np.ones(12), treated])

def loglik(theta, X):
    p = X.shape[1]
    beta, sigma = theta[:p], np.exp(theta[p])
    eta = X @ beta
    total = 0.0
    for g in range(6):
        idx = subject == g
        def f(u):
            t = eta[idx] + u
            return np.exp(np.sum(y[idx] * t - n[idx] * np.logaddexp(0, t)) + stats.norm.logpdf(u, 0, sigma) + OFF[g])
        # scale to avoid underflow: offset by the value at the mode
        val, _ = integrate.quad(f, -12 * sigma - 5, 12 * sigma + 5, epsabs=0, epsrel=1e-12, limit=400, points=[0.0])
        total += np.log(val) - OFF[g]
    return total + np.sum(special.gammaln(n + 1) - special.gammaln(y + 1) - special.gammaln(n - y + 1))

OFF = np.zeros(6)
def fit(X):
    p = X.shape[1]
    t0 = np.zeros(p + 1); t0[0] = np.log(y.sum() / (n - y).sum()); t0[p] = np.log(0.5)
    # offsets so quad sees numbers near 1
    eta0 = X @ t0[:p]
    for g in range(6):
        idx = subject == g
        OFF[g] = -np.sum(y[idx] * eta0[idx] - n[idx] * np.logaddexp(0, eta0[idx]))
    r = optimize.minimize(lambda t: -loglik(t, X), t0, method="Nelder-Mead", options=dict(xatol=1e-10, fatol=1e-12, maxiter=20000, maxfev=40000))
    r = optimize.minimize(lambda t: -loglik(t, X), r.x, method="BFGS", options=dict(gtol=1e-8))
    return r.x, -r.fun

full, llf = fit(X)
red, llr = fit(X[:, :1])
stat = 2 * (llf - llr)
print(f"full beta {full[0]:.8f} {full[1]:.8f} sigma {np.exp(full[2]):.8f} loglik {llf:.8f}")
print(f"reduced loglik {llr:.8f} lrt {stat:.8f} p {stats.chi2.sf(stat, 1):.8e}")
