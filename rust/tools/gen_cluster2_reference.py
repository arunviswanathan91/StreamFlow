r"""Writes rust/crates/sf-core/tests/reference_cluster2.txt, the oracle for sf_core::hdbscan and sf_core::leiden.

HDBSCAN (scikit-learn 1.9, BSD): Gaussian blobs with uniform noise in 2-5 dimensions, blob spreads that differ
several-fold, n = 300-3000, several min_cluster_size / min_samples / selection / epsilon settings.
  * The reference labels come from scikit-learn's own compiled stages (KD-tree core distances, Prim MST,
    single linkage, condensation, selection) with ONE change: the MST edges are sorted with a stable sort.
    scikit-learn sorts them with numpy's unstable quicksort, so when equal mutual-reachability weights tie
    (common: every edge whose weight is a core distance) its own output for a bridging point is arbitrary.
    The plain HDBSCAN().fit labels are recorded too, to report how many points that affects.
  * Probabilities: scikit-learn's `max_lambdas` takes each cluster's densest level from the LAST contiguous
    run of condensed-tree rows with that parent, but rows of one parent are interleaved with others (the
    tree is built breadth-first), so it can under-estimate the maximum. The reference therefore records the
    probabilities recomputed with the true maximum (`hprob`) and lists the points where scikit-learn's own
    value differs (`hprob_sklearn_differs`). The Python recomputation is checked against scikit-learn's
    values first by reproducing the contiguous-run rule exactly.
  * GLOSH outlier scores (not in scikit-learn): 1 - lambda(point) / lambda_max(subtree of the cluster the
    point falls out of), computed here from scikit-learn's condensed tree.

Leiden (leidenalg 0.12 + igraph 1.0, both GPL: used only as black-box oracles): Zachary's karate club, a
planted-partition SBM, and PhenoGraph Jaccard kNN graphs (built here exactly as sf_core::graphcluster does,
same tie rules, so the Rust graph is bit-identical). For each graph and quality: the best of 10 seeds of
leidenalg (RBConfigurationVertexPartition = modularity with resolution, CPMVertexPartition = CPM), its
membership, and igraph's modularity of that membership.

    "...\py-env\Scripts\python.exe" -I rust\tools\gen_cluster2_reference.py
"""
import os
import warnings

import numpy as np
import igraph as ig
import leidenalg as la
from sklearn.cluster import HDBSCAN
from sklearn.cluster._hdbscan._linkage import mst_from_data_matrix, make_single_linkage
from sklearn.cluster._hdbscan._tree import tree_to_labels, _condense_tree
from sklearn.metrics import DistanceMetric
from sklearn.neighbors import NearestNeighbors

warnings.filterwarnings("ignore", category=FutureWarning)
HERE = os.path.dirname(os.path.abspath(__file__))
TESTS = os.path.join(HERE, "..", "crates", "sf-core", "tests")
OUT = os.path.join(TESTS, "reference_cluster2.txt")
CELLS = os.path.join(TESTS, "reference_cluster.txt")


# ---------------------------------------------------------------- HDBSCAN

def blobs(seed, n, d, k, spread=(0.3, 2.5), noise=0.1, weights=None):
    r = np.random.RandomState(seed)
    centres = r.uniform(-10, 10, (k, d))
    s = np.exp(r.uniform(np.log(spread[0]), np.log(spread[1]), k))
    lab = r.choice(k, n, p=weights)
    X = centres[lab] + r.normal(size=(n, d)) * s[lab][:, None]
    nn = int(n * noise)
    X[:nn] = r.uniform(-14, 14, (nn, d))
    return np.round(X, 6)  # short exact decimals in the file


DATASETS = [
    # id, X, runs: (min_cluster_size, min_samples or None, method, epsilon, allow_single_cluster)
    ("A2d", blobs(1, 600, 2, 3), [(15, None, "eom", 0.0, False), (15, None, "leaf", 0.0, False), (10, 5, "eom", 0.0, False),
                                  (8, 3, "leaf", 0.0, False), (15, 5, "eom", 1.0, False)]),
    ("B3d", blobs(2, 1500, 3, 4, spread=(0.25, 3.0)), [(15, None, "eom", 0.0, False), (25, 10, "eom", 0.0, False),
                                                       (10, 5, "leaf", 0.0, False), (20, None, "eom", 0.8, False)]),
    ("C5d", blobs(3, 3000, 5, 5), [(15, None, "eom", 0.0, False), (15, None, "leaf", 0.0, False), (30, 10, "eom", 0.0, False)]),
    ("D2d", blobs(4, 300, 2, 3, spread=(0.4, 2.0)), [(10, None, "eom", 0.0, False), (5, 3, "leaf", 0.0, False),
                                                     (40, None, "eom", 0.0, True)]),
    ("E4d", blobs(5, 1000, 4, 2, spread=(0.5, 1.5), weights=[0.85, 0.15]), [(50, None, "eom", 0.0, True), (50, None, "eom", 0.0, False),
                                                                            (20, 5, "leaf", 0.5, False), (30, None, "eom", 0.5, True)]),
]


def stable_pipeline(X, mcs, ms, method, eps, single):
    nb = NearestNeighbors(n_neighbors=ms, algorithm="kd_tree").fit(X)
    core = np.ascontiguousarray(nb.kneighbors(X, ms)[0][:, -1])
    mst = mst_from_data_matrix(np.ascontiguousarray(X), core, DistanceMetric.get_metric("euclidean"), 1.0)
    mst = mst[np.argsort(mst["distance"], kind="stable")]
    slt = make_single_linkage(mst)
    labels, probs = tree_to_labels(slt, mcs, method, single, eps)
    return core, slt, labels, probs


def tree_parts(ct):
    parent_of = {int(c): int(p) for p, c in zip(ct["parent"], ct["child"])}
    lam_of = {int(c): float(v) for c, v in zip(ct["child"], ct["value"])}
    return parent_of, lam_of


def cluster_node_of_labels(ct, labels, n):
    """Selected condensed-tree node of each label: the lowest common ancestor of its points (all of a selected
    cluster's subtree carries its label); for a lone root cluster the labelled points may be a subset."""
    parent_of, _ = tree_parts(ct)
    root = n
    out = {}
    for k in sorted(set(labels.tolist()) - {-1}):
        pts = np.nonzero(labels == k)[0]
        path = []
        x = parent_of[int(pts[0])]
        while True:
            path.append(x)
            if x == root:
                break
            x = parent_of[x]
        anc = set(path)
        lca_depth = 0
        for p in pts[1:]:
            x = parent_of[int(p)]
            while x not in anc:
                x = parent_of[x]
            lca_depth = max(lca_depth, path.index(x))
        out[k] = path[lca_depth]
    return out


def probabilities(ct, labels, n, contiguous_rule):
    _, lam_of = tree_parts(ct)
    parents = ct["parent"]
    values = ct["value"]
    if contiguous_rule:  # scikit-learn's max_lambdas, reproduced to validate this script against it
        deaths = {}
        cur, mx = int(parents[0]), float(values[0])
        for p, v in zip(parents[1:], values[1:]):
            if p == cur:
                mx = max(mx, v)
            else:
                deaths[cur] = mx
                cur, mx = int(p), float(v)
        deaths[cur] = mx
    else:
        deaths = {}
        for p, v in zip(parents, values):
            deaths[int(p)] = max(deaths.get(int(p), 0.0), float(v))
    node = cluster_node_of_labels(ct, labels, n)
    prob = np.zeros(n)
    for p in range(n):
        if labels[p] < 0:
            continue
        mx = deaths[node[labels[p]]]
        lam = lam_of[p]
        prob[p] = 1.0 if (mx == 0.0 or np.isinf(lam)) else min(lam, mx) / mx
    return prob


def glosh(ct, n):
    parent_of, lam_of = tree_parts(ct)
    deaths = {}
    for p, v in zip(ct["parent"], ct["value"]):
        deaths[int(p)] = max(deaths.get(int(p), 0.0), float(v))
    for c in sorted((c for c in parent_of if c > n), reverse=True):  # children have larger ids: bottom-up
        p = parent_of[c]
        deaths[p] = max(deaths.get(p, 0.0), deaths.get(c, 0.0))
    out = np.zeros(n)
    for p in range(n):
        lam, lmax = lam_of[p], deaths[parent_of[p]]
        if np.isinf(lam) or lmax == 0.0:
            out[p] = 0.0
        elif np.isinf(lmax):
            out[p] = 1.0
        else:
            out[p] = (lmax - lam) / lmax
    return out


def g12(v):
    return "%.12g" % v


def hdbscan_section(lines):
    for name, X, runs in DATASETS:
        n, d = X.shape
        lines.append("hdata %s %d %d" % (name, n, d))
        for row in X:
            lines.append("x " + " ".join(repr(float(v)) for v in row))
        for mcs, ms, method, eps, single in runs:
            ms_eff = ms if ms is not None else mcs
            core, slt, lab, prob = stable_pipeline(X, mcs, ms_eff, method, eps, single)
            ct = _condense_tree(slt, mcs)
            assert np.array_equal(probabilities(ct, lab, n, True), prob), "script does not reproduce sklearn's probabilities"
            fixed = probabilities(ct, lab, n, False)
            differs = np.nonzero(np.abs(fixed - prob) > 1e-12)[0]
            default = HDBSCAN(min_cluster_size=mcs, min_samples=ms, cluster_selection_method=method,
                              cluster_selection_epsilon=eps, allow_single_cluster=single, copy=True).fit(X).labels_
            lines.append("hrun %s %d %d %s %r %d" % (name, mcs, ms_eff, method, eps, int(single)))
            lines.append("hcore " + " ".join(repr(float(v)) for v in core))
            lines.append("hlab " + " ".join(str(int(v)) for v in lab))
            lines.append("hprob " + " ".join(g12(v) for v in fixed))
            lines.append("hprob_sklearn_differs " + " ".join(str(int(i)) for i in differs))
            lines.append("hglosh " + " ".join(g12(v) for v in glosh(ct, n)))
            lines.append("hdefault " + " ".join(str(int(v)) for v in default))
            print("hdbscan %s mcs=%d ms=%d %s eps=%g single=%d: %d clusters, %d noise, %d probabilities differ in sklearn, "
                  "plain fit differs on %d points" % (name, mcs, ms_eff, method, eps, single, lab.max() + 1, (lab < 0).sum(),
                                                      len(differs), int((default != lab).sum())))


# ---------------------------------------------------------------- Leiden

def jaccard_graph(Z, k):
    """sf_core::graphcluster::knn + jaccard_graph, same arithmetic order and tie rules."""
    n, d = Z.shape
    sq = np.zeros((n, n))
    for c in range(d):
        t = Z[:, c][:, None] - Z[:, c][None, :]
        sq = sq + t * t
    np.fill_diagonal(sq, np.inf)
    nb = np.argsort(sq, axis=1, kind="stable")[:, :k]
    sets = [set(r.tolist()) for r in nb]
    acc = {}
    for i in range(n):
        for j in nb[i]:
            j = int(j)
            s = len(sets[i] & sets[j])
            w = s / (2.0 * k - s)
            if w > 0 and i != j:
                key = (min(i, j), max(i, j))
                acc[key] = acc.get(key, 0.0) + w / 2.0
    edges = sorted(acc.items())
    return [e[0] for e in edges], [e[1] for e in edges]


def sbm(blocks, size, p_in, p_out, seed):
    r = np.random.RandomState(seed)
    n = blocks * size
    truth = np.repeat(np.arange(blocks), size)
    U = r.uniform(size=(n, n))
    P = np.where(truth[:, None] == truth[None, :], p_in, p_out)
    ii, jj = np.nonzero(np.triu(U < P, 1))
    return n, list(zip(ii.tolist(), jj.tolist())), truth


def leiden_best(G, kind, gamma, seeds=10):
    best = None
    for s in range(seeds):
        if kind == "mod":
            p = la.find_partition(G, la.RBConfigurationVertexPartition, weights="weight", resolution_parameter=gamma, n_iterations=-1, seed=s)
            q = G.modularity(p.membership, weights="weight", resolution=gamma)
        else:
            p = la.find_partition(G, la.CPMVertexPartition, weights="weight", resolution_parameter=gamma, n_iterations=-1, seed=s)
            q = cpm(G, p.membership, gamma)
        if best is None or q > best[0]:
            best = (q, list(p.membership), p.quality())
    return best


def cpm(G, memb, gamma):
    """CPM as the paper writes it: sum_c [e_c - gamma * n_c (n_c - 1) / 2]."""
    memb = np.asarray(memb)
    e = np.zeros(memb.max() + 1)
    for ed, w in zip(G.es, G.es["weight"]):
        a, b = ed.tuple
        if memb[a] == memb[b]:
            e[memb[a]] += w
    sizes = np.bincount(memb)
    return float(np.sum(e - gamma * sizes * (sizes - 1) / 2.0))


def leiden_section(lines):
    graphs = []
    kar = ig.Graph.Famous("Zachary")
    graphs.append(("karate", kar.vcount(), [e.tuple for e in kar.es], [1.0] * kar.ecount(), None,
                   [("mod", 1.0), ("mod", 0.5), ("mod", 2.0), ("cpm", 0.1)]))
    n, e, truth = sbm(6, 50, 0.25, 0.01, 7)
    graphs.append(("sbm", n, e, [1.0] * len(e), truth, [("mod", 1.0), ("cpm", 0.1)]))
    rows = [l.split() for l in open(CELLS).read().splitlines()[3:4000]]
    d = len(rows[0]) - 3
    X = np.array([[float(v) for v in r[:d]] for r in rows])[:1000]
    Z = (X - X.mean(0)) / X.std(0)
    e, w = jaccard_graph(Z, 30)
    graphs.append(("jaccard_cells", 1000, e, w, None, [("mod", 1.0), ("mod", 2.0), ("cpm", 0.02)]))
    lines.append("cells 1000 %d" % Z.shape[1])
    for r in Z:
        lines.append("z " + " ".join(repr(float(v)) for v in r))
    Xb = DATASETS[1][1]
    e2, w2 = jaccard_graph(Xb, 15)
    graphs.append(("jaccard_B3d", Xb.shape[0], e2, w2, None, [("mod", 1.0), ("cpm", 0.05)]))

    for name, n, e, w, truth, runs in graphs:
        G = ig.Graph(n=n, edges=e)
        G.es["weight"] = w
        stored = not name.startswith("jaccard")
        lines.append("graph %s %d %d %r %d" % (name, n, len(e), float(sum(w)), int(stored)))
        if stored:
            for (a, b), x in zip(e, w):
                lines.append("ge %d %d %r" % (a, b, x))
        if truth is not None:
            lines.append("truth " + " ".join(str(int(t)) for t in truth))
        for kind, gamma in runs:
            q, memb, la_quality = leiden_best(G, kind, gamma)
            if kind == "mod":
                ref_q = G.modularity(memb, weights="weight", resolution=gamma)
                note = "igraph modularity %.6f" % ref_q
            else:
                # which CPM convention does leidenalg's quality() use? (black-box check, for the docs)
                memb_a = np.asarray(memb)
                sizes = np.bincount(memb_a)
                half_sq = q + gamma * float(np.sum(sizes)) / 2.0  # sum e_c - gamma n_c^2 / 2
                note = "leidenalg quality %.6f, paper CPM %.6f, n^2/2 form %.6f" % (la_quality, q, half_sq)
                ref_q = q
            lines.append("lrun %s %s %r %r %d" % (name, kind, gamma, ref_q, len(set(memb))))
            lines.append("lmemb " + " ".join(str(int(m)) for m in memb))
            print("leiden %s %s gamma=%g: best of 10 = %.6f, %d communities (%s)" % (name, kind, gamma, ref_q, len(set(memb)), note))


def main():
    lines = []
    hdbscan_section(lines)
    leiden_section(lines)
    with open(OUT, "w", newline="\n") as fh:
        fh.write("\n".join(lines) + "\n")
    print("wrote", os.path.normpath(OUT), os.path.getsize(OUT), "bytes")


if __name__ == "__main__":
    main()
