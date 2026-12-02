r"""Writes rust/crates/sf-core/tests/reference_flowgrid.txt: a 5-component projection of a data set with known
populations, and the labels the ORIGINAL FlowGrid (Fang et al.; MIT licence, vendored copy of _FlowGrid.py) gives it
for several parameter sets. The Rust port must give the same partition (adjusted Rand index ~1: only bins on the
border between two clusters can differ, because FlowGrid's breadth-first search takes them from a Python set).

    "<streamflow sub>\py-env\Scripts\python.exe" rust\tools\gen_flowgrid_reference.py "<streamflow sub>\vendor"
"""
import os
import sys
import importlib.util
import numpy as np
from sklearn.decomposition import PCA
from sklearn.metrics import adjusted_rand_score as ari

vendor = sys.argv[1]
path = os.path.join(vendor, "FlowGrid-master", "FlowGrid-master", "FlowGrid", "_FlowGrid.py")
spec = importlib.util.spec_from_file_location("fg", path)
fg = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fg)

rs = np.random.default_rng(11)
D, per = 6, 4000
centres = rs.uniform(-4, 4, (5, D))
X = np.vstack([rs.normal(c, 1.0, (per, D)) for c in centres])
truth = np.repeat(np.arange(5), per)
perm = rs.permutation(len(X))
X, truth = X[perm], truth[perm]
Z = (X - X.mean(0)) / X.std(0)                               # the engine's z-score
proj = PCA(n_components=5, random_state=42).fit_transform(Z)  # the engine's projection
# written with 12 significant digits: cluster exactly those values, so Rust and Python see the same input
proj = np.vectorize(lambda v: float("%.12g" % v))(proj)

sets = [(20, 0.5), (14, 1.5), (20, 1.5)]
labels = []
for bin_n, eps in sets:
    lab = np.asarray(fg.FlowGrid(proj, bin_n=bin_n, eps=eps, MinDenB=3, MinDenC=40).clustering(), dtype=int)
    labels.append(lab)
    k = len(set(lab[lab >= 0].tolist()))
    print("bin_n %2d eps %.1f: %3d clusters, %5.1f %% noise, ARI vs truth (noise as its own group) %.3f"
          % (bin_n, eps, k, 100 * np.mean(lab < 0), ari(truth, lab)))

out = os.path.join(os.path.dirname(__file__), "..", "crates", "sf-core", "tests", "reference_flowgrid.txt")
with open(out, "w", newline="\n") as fh:
    fh.write("dims %d %d\n" % proj.shape)
    fh.write("sets %s\n" % " ".join("%d:%r" % s for s in sets))
    for i in range(proj.shape[0]):
        fh.write(" ".join("%.12g" % v for v in proj[i]) + " %d " % truth[i] + " ".join(str(int(l[i])) for l in labels) + "\n")
print("wrote", os.path.normpath(out))
