r"""Writes rust/crates/sf-core/tests/reference_pacmap.txt: two 3-D manifolds from scikit-learn for the PaCMAP tests
(pacmap itself is not installed, so these are test data, not reference output):

  * an S-curve (sklearn.datasets.make_s_curve) and
  * a swiss roll (sklearn.datasets.make_swiss_roll),

1500 points each with a little noise, each point with its position `t` along the manifold, so a map can be
checked for keeping neighbourhoods (trustworthiness) and for laying the sheet out in order along `t`.

    "<your py-env>\Scripts\python.exe" -I rust\tools\gen_pacmap_fixture.py
"""
import os
import numpy as np

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "..", "crates", "sf-core", "tests", "reference_pacmap.txt")


def main():
    from sklearn.datasets import make_s_curve, make_swiss_roll

    lines = []
    for name, maker in (("scurve", make_s_curve), ("swiss", make_swiss_roll)):
        X, t = maker(n_samples=1500, noise=0.05, random_state=0)
        lines.append("%s %d 3" % (name, len(X)))
        for x, ti in zip(X, t):
            lines.append("p " + " ".join(repr(float(v)) for v in x) + " %r" % float(ti))
    with open(OUT, "w", newline="\n") as fh:
        fh.write("\n".join(lines) + "\n")
    print("wrote", os.path.normpath(OUT))


if __name__ == "__main__":
    main()
