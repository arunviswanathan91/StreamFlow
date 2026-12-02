r"""Writes rust/crates/sf-core/tests/reference_bgmm.txt: scikit-learn's BayesianGaussianMixture as the old engine ran
it (Dirichlet process, full covariances, reg_covar 1e-4, max_iter 200, k-means start) on z-scored data with known
populations: the k-means START scikit-learn used, its final labels, confidences and lower bound. Given the same start,
the Rust port must reproduce them. Also digamma / gammaln values from SciPy.

    "<streamflow sub>\py-env\Scripts\python.exe" rust\tools\gen_bgmm_reference.py
"""
import os
import numpy as np
import sklearn
from scipy.special import digamma, gammaln
from sklearn.cluster import KMeans
from sklearn.mixture import BayesianGaussianMixture
from sklearn.metrics import adjusted_rand_score as ari

rs = np.random.default_rng(5)
D, per = 4, 500
centres = rs.uniform(-4, 4, (5, D))
X = np.vstack([rs.normal(c, rs.uniform(0.6, 1.2), (per, D)) for c in centres])
truth = np.repeat(np.arange(5), per)
perm = rs.permutation(len(X))
X, truth = X[perm], truth[perm]
Z = (X - X.mean(0)) / X.std(0)                     # the engine's z-score
Z = np.vectorize(lambda v: float("%.15g" % v))(Z)  # exactly the values written below

k, seed = 5, 42
K = min(2 * k, max(2, Z.shape[0] // 20))           # the engine's n_components
# the start scikit-learn uses inside fit(): KMeans(n_init=1) on a RandomState(seed) created first
start = KMeans(n_clusters=K, n_init=1, random_state=np.random.RandomState(seed)).fit(Z).labels_
bg = BayesianGaussianMixture(n_components=K, weight_concentration_prior_type="dirichlet_process",
                             random_state=seed, max_iter=200, reg_covar=1e-4).fit(Z)
lab = bg.predict(Z)
conf = bg.predict_proba(Z).max(axis=1)
used = sorted(set(lab.tolist()))
print("scikit-learn", sklearn.__version__, ": K", K, "components,", len(used), "used, lower bound", bg.lower_bound_,
      "iterations", bg.n_iter_, "converged", bg.converged_, "ARI vs truth", round(ari(truth, lab), 4))

out = os.path.join(os.path.dirname(__file__), "..", "crates", "sf-core", "tests", "reference_bgmm.txt")
xs = [0.3, 0.5, 1.0, 1.5, 2.0, 3.7, 6.0, 10.5, 123.4, 2500.0]
with open(out, "w", newline="\n") as fh:
    fh.write("dims %d %d\n" % Z.shape)
    fh.write("fit %d %r %d %d\n" % (K, float(bg.lower_bound_), bg.n_iter_, int(bg.converged_)))
    fh.write("digamma " + " ".join("%r:%r" % (x, float(digamma(x))) for x in xs) + "\n")
    fh.write("gammaln " + " ".join("%r:%r" % (x, float(gammaln(x))) for x in xs) + "\n")
    for i in range(Z.shape[0]):
        fh.write(" ".join("%.15g" % v for v in Z[i]) + " %d %d %d %r\n" % (truth[i], start[i], lab[i], float(conf[i])))
print("wrote", os.path.normpath(out))
