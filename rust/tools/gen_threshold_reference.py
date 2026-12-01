"""Write rust/crates/sf-core/tests/reference_threshold.txt: scikit-image's five automatic thresholds on
marker-like data, for sf-core::threshold.

Run with the legacy engine's environment (scikit-image 0.26):
    "<streamflow sub>/py-env/Scripts/python.exe" rust/tools/gen_threshold_reference.py

One line per case:  name ; otsu yen triangle li isodata ; bin width ; values...
"""
import os
import numpy as np
import skimage
from skimage.filters import threshold_otsu, threshold_yen, threshold_triangle, threshold_li, threshold_isodata

rs = np.random.RandomState(20261201)


def asinh(x, c=150.0):
    return np.arcsinh(np.asarray(x, dtype=float) / c)


cases = {}
# two populations, positives a minority (typical single stain)
cases["minority_pos"] = asinh(np.concatenate([rs.normal(80, 120, 4000), rs.lognormal(np.log(6000), 0.5, 600)]))
# positives the majority (bright marker)
cases["majority_pos"] = asinh(np.concatenate([rs.normal(50, 100, 800), rs.lognormal(np.log(20000), 0.4, 3200)]))
# one negative peak with a long tail (dim, continuous marker)
cases["tail"] = asinh(np.concatenate([rs.normal(0, 150, 5000), rs.exponential(2500, 1500)]))
# heavily overlapping peaks
cases["overlap"] = np.concatenate([rs.normal(2.0, 0.7, 3000), rs.normal(3.4, 0.8, 2000)])
# unstained-like: a single peak
cases["unimodal"] = asinh(rs.normal(100, 200, 4000))
# quantised raw values (FCS integer channels), many ties
cases["quantised"] = asinh(np.round(np.concatenate([rs.normal(200, 150, 3000), rs.lognormal(np.log(3000), 0.6, 1500)])))
# small sample
cases["small"] = np.concatenate([rs.normal(1, 0.3, 40), rs.normal(4, 0.5, 15)])
# linear scale, no transform, with negatives
cases["linear"] = np.concatenate([rs.normal(-50, 400, 3000), rs.normal(9000, 2000, 900)])

out = []
for name, v in cases.items():
    v = np.asarray(v, dtype=np.float64)
    t = [threshold_otsu(v), threshold_yen(v), threshold_triangle(v), threshold_li(v), threshold_isodata(v)]
    width = (v.max() - v.min()) / 256.0
    out.append("%s ; %s ; %r ; %s" % (name, " ".join(repr(float(x)) for x in t), float(width), " ".join(repr(float(x)) for x in v)))

path = os.path.join(os.path.dirname(__file__), "..", "crates", "sf-core", "tests", "reference_threshold.txt")
with open(path, "w", newline="\n") as f:
    f.write("\n".join(out) + "\n")
print("scikit-image", skimage.__version__, "-", len(out), "cases ->", os.path.normpath(path))
