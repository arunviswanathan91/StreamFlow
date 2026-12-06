r"""Writes rust/crates/sf-core/tests/reference_densmap.txt from umap-learn's densMAP (Narayan, Berger & Cho 2021):

  * 1200 cells x 6 markers in four populations of very different spread (SD 0.3, 0.8, 1.6, 3.0), so local
    density differs a lot between and within populations;
  * umap-learn's original-space local radii (`output_dens=True` -> rad_orig, the log of the membership-weighted
    mean squared distance to graph neighbours) from exact neighbours, the deterministic part of densMAP that the
    Rust code must reproduce; next to it the same quantity recomputed here in float64 from umap-learn's own graph,
    to show how much of any difference is umap-learn's float32 arithmetic;
  * umap-learn's pruned fuzzy graph (the weights the radii are averaged with);
  * umap-learn's densMAP embedding (with its rad_emb) and plain UMAP embedding of the same data, for comparing
    how well each map's local radii follow the data's.

    "<your py-env>\Scripts\python.exe" -I rust\tools\gen_densmap_reference.py
"""
import os
import numpy as np

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "..", "crates", "sf-core", "tests", "reference_densmap.txt")


def main():
    import umap
    from sklearn.neighbors import NearestNeighbors

    rng = np.random.RandomState(0)
    d, per = 6, 300
    sds = [0.3, 0.8, 1.6, 3.0]
    blocks = []
    for c, sd in enumerate(sds):
        centre = np.zeros(d)
        centre[c] = 20.0
        centre[(c + 2) % d] = 8.0 * c
        blocks.append(centre + sd * rng.randn(per, d))
    X = np.vstack(blocks)
    X = X[rng.permutation(len(X))].astype(np.float32)  # rows interleaved; float32 is what umap-learn computes in
    Xd = X.astype(np.float64)

    k = 15
    nn = NearestNeighbors(n_neighbors=k, algorithm="brute").fit(Xd)
    dists, idx = nn.kneighbors(Xd)
    assert (idx[:, 0] == np.arange(len(X))).all(), "self must be first"
    dists[:, 0] = 0.0  # the point is at distance exactly 0 from itself (see gen_umap_reference.py)
    knn = (idx, dists, None)

    dm = umap.UMAP(n_neighbors=k, min_dist=0.1, densmap=True, output_dens=True, random_state=42, precomputed_knn=knn)
    Yd, ro, re = dm.fit_transform(X)
    Yp = umap.UMAP(n_neighbors=k, min_dist=0.1, random_state=42, precomputed_knn=knn).fit_transform(X)

    # the same radii in float64 from umap-learn's graph, pruned as its layout prunes it (700 epochs for densMAP)
    g = dm.graph_.tocoo()
    keep = g.data >= g.data.max() / 700.0
    rows, cols, w = g.row[keep], g.col[keep], g.data[keep].astype(np.float64)
    D = ((Xd[rows] - Xd[cols]) ** 2).sum(1)
    num = np.bincount(rows, w * D, len(X)) + np.bincount(cols, w * D, len(X))
    den = np.bincount(rows, w, len(X)) + np.bincount(cols, w, len(X))
    ro64 = np.log(1e-8 + num / den)
    print("max |rad_orig (umap-learn, float32) - float64 recomputation| = %.3e" % np.abs(ro - ro64).max())
    print("corr(rad_orig, rad_emb) umap-learn densMAP: %.4f" % np.corrcoef(ro, re)[0, 1])

    lines = ["densmap %d %d %r" % (len(X), d, float(np.corrcoef(ro, re)[0, 1]))]
    for i in range(len(X)):
        lines.append("x " + " ".join(repr(float(v)) for v in X[i])
                     + " %r %r %r %r %r %r %r" % (float(ro[i]), float(ro64[i]), float(Yd[i, 0]), float(Yd[i, 1]),
                                                  float(Yp[i, 0]), float(Yp[i, 1]), float(re[i])))
    # umap-learn's own pruned graph (each undirected edge once), so the radius formula can be checked on its
    # exact weights apart from any difference in the graph itself
    for i, j, wij in zip(rows, cols, w):
        if i < j:
            lines.append("w %d %d %r" % (i, j, float(wij)))
    with open(OUT, "w", newline="\n") as fh:
        fh.write("\n".join(lines) + "\n")
    print("wrote", os.path.normpath(OUT))


if __name__ == "__main__":
    main()
