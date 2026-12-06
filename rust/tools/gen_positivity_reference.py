"""Reference for sf_core::positivity, written from the papers with numpy only:
Overton cumulative subtraction (Overton, Cytometry 9:619 (1988)): % positive = 100 max_x (F_control(x) - F_test(x)).
Probability binning (Roederer et al., Cytometry 45:37 (2001)): B = 2^floor(log2(Nc/10)) (at most 256) bins holding
equal shares of the control (edges = control quantiles, type 7); chi2 = sum (c-s)^2/(c+s) over bin proportions;
T = max(0, (chi2 - B/K) / (sqrt(B)/K)), K = min(Nc, Nt); PB % positive = 100 sum max(0, s-c).
Data are integer recipes both languages can rebuild. Run: python -I rust/tools/gen_positivity_reference.py
"""
import numpy as np

control = np.array([(i * 7919 % 1000) / 100.0 for i in range(2000)])
test = np.array([(i * 104729 % 1000) / 100.0 + (3.0 if i % 3 == 0 else 0.0) for i in range(1500)])

def ecdf(v, x):
    v = np.sort(v)
    return np.searchsorted(v, x, side="right") / len(v)

xs = np.unique(np.concatenate([control, test]))
diff = ecdf(control, xs) - ecdf(test, xs)
k = int(np.argmax(diff))
print("overton %.12f at %.12f" % (100 * diff[k], xs[k]))

nc, nt = len(control), len(test)
B = min(256, 2 ** int(np.floor(np.log2(nc / 10))))
edges = np.quantile(control, [i / B for i in range(1, B)])  # numpy default = type 7
cb = np.bincount(np.searchsorted(edges, control, side="left"), minlength=B) / nc
tb = np.bincount(np.searchsorted(edges, test, side="left"), minlength=B) / nt
m = (cb + tb) > 0
chi2 = np.sum((cb[m] - tb[m]) ** 2 / (cb[m] + tb[m]))
K = min(nc, nt)
T = max(0.0, (chi2 - B / K) / (np.sqrt(B) / K))
print("pb bins %d chi2 %.12f T %.12f pos %.12f" % (B, chi2, T, 100 * np.sum(np.maximum(0, tb - cb))))
thr = np.quantile(control, 0.995)
print("p99.5 %.12f above %.12f" % (thr, 100 * np.mean(test > thr)))
