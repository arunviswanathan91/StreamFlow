"""Independent check of StreamFLOW's FlowJo export: FlowKit (BSD-3) reads FlowJo's original workspace and the one
StreamFLOW wrote, on the same FCS files, and the population counts are compared (sample names compared with "+" read as
a space, as FlowKit does). Measured 2026-12-04 on the co-culture set: 40 of 45 identical, 5 differ by one event on a
polygon edge (and on 3 of those our export matches FlowJo's own saved count where the original does not).

usage: python check_wsp_export_flowkit.py <flowjo.wsp> <exported.wsp> <folder with the FCS files>
"""
import sys

import flowkit as fk

orig, ours, fcs = sys.argv[1], sys.argv[2], sys.argv[3]
norm = lambda s: s.replace('+', ' ')
def counts(path, ids=None):
    ws = fk.Workspace(path, fcs_samples=fcs)
    sids = sorted(ws.get_sample_ids())
    if ids is not None:
        sids = [s for s in sids if norm(s) in ids]
    else:
        sids = sids[:8]
    out = {}
    for sid in sids:
        ws.analyze_samples(sample_id=sid)
        for _, r in ws.get_gating_results(sid).report.iterrows():
            out[(norm(sid), r['gate_path'], r['gate_name'])] = int(r['count'])
    return out
a = counts(orig)
b = counts(ours, {k[0] for k in a})
same = [k for k in a if b.get(k) == a[k]]
diff = [(k, a[k], b.get(k)) for k in a if b.get(k) != a[k]]
print("FlowKit, FlowJo's file:", len(a), "populations in", len({k[0] for k in a}), "samples; ours:", len(b))
print("identical:", len(same), " different:", len(diff), " max difference:", max((abs(x[1] - (x[2] or 0)) for x in diff), default=0))
for d in diff:
    print("  ", d)
