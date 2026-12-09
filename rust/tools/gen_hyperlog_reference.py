"""Writes rust/crates/sf-core/tests/reference_hyperlog.txt: the Gating-ML 2.0 hyperlog (Bagwell 2005) as flowutils 1.2
(the implementation FlowKit uses) computes it, forward (data -> scale) and inverse (scale -> data), for several
parameter sets. Used as an oracle only; StreamFLOW's code is written from the Gating-ML definition.
Run from the repo root:  "<streamflow sub>/py-env/Scripts/python.exe" -I rust/tools/gen_hyperlog_reference.py
"""
import numpy as np
from flowutils import transforms as tr

params = [
    (262144.0, 0.5, 4.5, 0.0),
    (262144.0, 1.0, 4.5, 0.0),
    (10000.0, 0.5, 4.0, 1.0),
    (1000.0, 0.25, 3.0, -0.2),
    (4194304.0, 0.75, 5.5, 0.5),
]
xs = np.array([-50000.0, -2000.0, -100.0, -10.0, -1.0, 0.0, 1.0, 10.0, 123.4, 1000.0, 9999.0, 50000.0, 262144.0, 1.0e6])
ys = np.array([-0.4, -0.15, 0.0, 0.02, 0.1, 0.2, 0.35, 0.5, 0.75, 0.9, 1.0, 1.1])
out = []
for t, w, m, a in params:
    fwd = tr.hyperlog(xs.copy(), None, t=t, m=m, w=w, a=a)
    inv = tr.hyperlog_inverse(ys.copy(), None, t=t, m=m, w=w, a=a)
    head = f"{t!r} {w!r} {m!r} {a!r}"
    out.append(f"fwd {head} ; " + " ".join(repr(float(v)) for v in xs) + " ; " + " ".join(repr(float(v)) for v in fwd))
    out.append(f"inv {head} ; " + " ".join(repr(float(v)) for v in ys) + " ; " + " ".join(repr(float(v)) for v in inv))
open("rust/crates/sf-core/tests/reference_hyperlog.txt", "w").write("\n".join(out) + "\n")
print(len(out), "lines")
