"""Independent reference for StreamFLOW's GatingML 2.0 import (plan E10): FlowKit (BSD-3) builds a strategy whose gates
sit on every GatingML transformation StreamFLOW reads (flin, flog, fasinh with A != 0, logicle), writes it as GatingML
with its own writer, and counts every population on the real fixture with its own gating engine. The Rust test
imports FlowKit's file and must give the same counts.

usage: python -I gen_gatingml_import_reference.py <test-assests folder> <out dir>
writes <out dir>/gatingml_import_flowkit.xml and gatingml_import_flowkit_counts.txt ("<gate id> <count>" lines)
"""
import os
import sys

import flowkit as fk

assets, out = sys.argv[1], sys.argv[2]
sample = fk.Sample(os.path.join(assets, "fcs", "multi stain", "AF700 alone.fcs"), ignore_offset_error=True)
gs = fk.GatingStrategy()
gs.add_transform("lin_scatter", fk.transforms.LinearTransform(param_t=262144, param_a=0))
gs.add_transform("logicle", fk.transforms.LogicleTransform(param_t=262144, param_w=0.5, param_m=4.5, param_a=0))
gs.add_transform("asinh", fk.transforms.AsinhTransform(param_t=262144, param_m=4.5, param_a=0))
gs.add_transform("asinh_a1", fk.transforms.AsinhTransform(param_t=262144, param_m=4.5, param_a=1))
gs.add_transform("log", fk.transforms.LogTransform(param_t=262144, param_m=4.5))
gs.add_transform("lin_apc", fk.transforms.LinearTransform(param_t=10000, param_a=500))
gs.add_transform("hyperlog", fk.transforms.HyperlogTransform(param_t=262144, param_w=0.5, param_m=4.5, param_a=0))
gs.add_transform("hyperlog_a", fk.transforms.HyperlogTransform(param_t=262144, param_w=1.0, param_m=4.5, param_a=0.5))
D = fk.Dimension
root = ("root",)
cells = ("root", "Cells")
# untransformed rectangle
gs.add_gate(fk.gates.RectangleGate("Cells", [D("FSC-A", range_min=20000, range_max=200000), D("SSC-A", range_min=5000, range_max=150000)]), gate_path=root)
# one-sided interval on a logicle axis
gs.add_gate(fk.gates.RectangleGate("AF700pos", [D("Alexa Fluor 700-A", transformation_ref="logicle", range_min=0.55)]), gate_path=cells)
# a log interval bounded on both sides
gs.add_gate(fk.gates.RectangleGate("FITCmid", [D("FITC-A", transformation_ref="log", range_min=0.15, range_max=0.3)]), gate_path=cells)
# an open-below interval on a log axis: GatingML's log excludes values at and below zero
gs.add_gate(fk.gates.RectangleGate("FITClow", [D("FITC-A", transformation_ref="log", range_max=0.2)]), gate_path=cells)
# polygon: asinh x logicle
gs.add_gate(fk.gates.PolygonGate("APC_BV711", [D("APC-A", transformation_ref="asinh"), D("BV711-A", transformation_ref="logicle")],
                                 [(0.45, 0.25), (0.75, 0.25), (0.80, 0.60), (0.50, 0.70)]), gate_path=cells)
# polygon: fasinh with A = 1 x flin with A = 500
gs.add_gate(fk.gates.PolygonGate("AF700_APC", [D("Alexa Fluor 700-A", transformation_ref="asinh_a1"), D("APC-A", transformation_ref="lin_apc")],
                                 [(0.20, 0.05), (0.55, 0.05), (0.60, 0.45), (0.25, 0.60)]), gate_path=cells)
# tilted ellipse on linear-scaled scatter
gs.add_gate(fk.gates.EllipsoidGate("Blob", [D("FSC-A", transformation_ref="lin_scatter"), D("SSC-A", transformation_ref="lin_scatter")],
                                   coordinates=[0.18, 0.13], covariance_matrix=[[0.004, 0.0015], [0.0015, 0.002]], distance_square=1), gate_path=cells)
# tilted ellipse on logicle axes
gs.add_gate(fk.gates.EllipsoidGate("BlobLogicle", [D("Alexa Fluor 700-A", transformation_ref="logicle"), D("BV711-A", transformation_ref="logicle")],
                                   coordinates=[0.6, 0.35], covariance_matrix=[[0.01, 0.004], [0.004, 0.006]], distance_square=1.5), gate_path=cells)
# hyperlog (Bagwell 2005, Gating-ML 2.0): an interval with a negative lower edge, and a polygon on two hyperlog axes
gs.add_gate(fk.gates.RectangleGate("AF700hyper", [D("Alexa Fluor 700-A", transformation_ref="hyperlog", range_min=0.05, range_max=0.6)]), gate_path=cells)
gs.add_gate(fk.gates.PolygonGate("Hyper_poly", [D("APC-A", transformation_ref="hyperlog_a"), D("BV711-A", transformation_ref="hyperlog")],
                                 [(0.15, 0.05), (0.60, 0.10), (0.65, 0.55), (0.20, 0.50)]), gate_path=cells)
# Booleans under Cells
ref = lambda name, comp=False: {"ref": name, "path": cells, "complement": comp}
gs.add_gate(fk.gates.BooleanGate("AF700_not_Blob", "and", [ref("AF700pos"), ref("Blob", True)]), gate_path=cells)
gs.add_gate(fk.gates.BooleanGate("FITCmid_or_poly", "or", [ref("FITCmid"), ref("APC_BV711")]), gate_path=cells)
gs.add_gate(fk.gates.BooleanGate("not_AF700", "not", [ref("AF700pos")]), gate_path=cells)
# a gate below a polygon
gs.add_gate(fk.gates.RectangleGate("APC_BV711_hiFSC", [D("FSC-A", range_min=60000)]), gate_path=("root", "Cells", "APC_BV711"))

xml = os.path.join(out, "gatingml_import_flowkit.xml")
with open(xml, "wb") as fh:
    fk.export_gatingml(gs, fh)
res = gs.gate_sample(sample)
rep = res.report
lines = [f"events {sample.event_count}"]
for _, r in rep.iterrows():
    lines.append(f"{r['gate_name']} {int(r['count'])}")
open(os.path.join(out, "gatingml_import_flowkit_counts.txt"), "w").write("\n".join(lines) + "\n")
print("\n".join(lines))
