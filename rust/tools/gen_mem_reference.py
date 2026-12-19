"""Reference values for sf_core::mem (Marker Enrichment Modeling, Diggins et al. 2017, Nature Methods 14:275).

An independent numpy transcription of the paper's formula, not of any package's code:
MEM = |median_pop - median_ref| + IQR_ref / IQR_pop - 1, negated when median_pop < median_ref; the reference is every
event not in the population; IQRs (numpy's default linear = type-7 percentiles) are raised to a floor of 1/16 of the
median over markers of the 1st-99th percentile range; all scores scaled together to a largest magnitude of 10.

Writes rust/crates/sf-core/tests/reference_mem.txt. Run: python -I rust/tools/gen_mem_reference.py
"""
import os
import numpy as np


def mem(data, labels, k):
    n, d = data.shape
    ranges = np.percentile(data, 99, axis=0) - np.percentile(data, 1, axis=0)
    floor = max(np.median(ranges) / 16.0, 1e-12)
    raw = np.full((k, d), np.nan)
    for p in range(k):
        a_rows = labels == p
        if not a_rows.any():
            continue
        for j in range(d):
            a, b = data[a_rows, j], data[~a_rows, j]
            iqr = lambda v: max(np.percentile(v, 75) - np.percentile(v, 25), floor)
            diff = np.median(a) - np.median(b)
            m = abs(diff) + iqr(b) / iqr(a) - 1.0
            raw[p, j] = -m if diff < 0 else m
    top = np.nanmax(np.abs(raw))
    return raw * (10.0 / top), floor


def main():
    rng = np.random.RandomState(7)
    out = []
    cases = []
    # three populations over four markers, plus unlabelled events, with one near-constant marker (floor active)
    centres = np.array([[1.0, 4.0, 0.5, 2.0], [3.5, 1.0, 0.5, 2.1], [2.0, 2.0, 0.5, 6.0]])
    spread = np.array([[0.3, 0.6, 0.01, 0.4], [0.5, 0.2, 0.01, 0.4], [0.4, 0.4, 0.01, 1.2]])
    rows, labs = [], []
    for p, size in enumerate([300, 150, 60]):
        rows.append(centres[p] + spread[p] * rng.randn(size, 4))
        labs += [p] * size
    rows.append(rng.uniform(0, 7, size=(25, 4)))
    labs += [-1] * 25
    cases.append(("three_pops_with_noise", np.vstack(rows), np.array(labs), 3))
    # a population with no events (its scores stay NaN) and an even number of markers
    data = rng.randn(80, 2) + np.repeat([[0, 0], [3, -1]], 40, axis=0)
    cases.append(("empty_population", data, np.repeat([0, 2], 40), 3))
    for name, data, labels, k in cases:
        scores, floor = mem(data, labels, k)
        n, d = data.shape
        out.append(f"case {name} {n} {d} {k}")
        out.append("data " + " ".join(repr(float(x)) for x in data.ravel()))
        out.append("labels " + " ".join(str(int(x)) for x in labels))
        out.append("scores " + " ".join("nan" if np.isnan(x) else repr(float(x)) for x in scores.ravel()))
        out.append(f"floor {float(floor)!r}")
    path = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "crates", "sf-core", "tests", "reference_mem.txt")
    with open(path, "w", newline="\n") as f:
        f.write("\n".join(out) + "\n")
    print("wrote", path)


main()
