//! GatingML 2.0 import (plan E10) against FlowKit: FlowKit wrote `data/gatingml_import_flowkit.xml` (gates on flin,
//! flog, fasinh with A = 1, logicle, hyperlog with A = 0 and 0.5; rectangles, open intervals, polygons, tilted
//! ellipses, Booleans, a gate under a polygon) and counted it on the real fixture with its own engine. Imported here,
//! every count must be the same.
//! (Regenerate with `rust/tools/gen_gatingml_import_reference.py`.)

use sf_fcs::Fcs;
use sf_gating::gatingml_import::from_gatingml;
use sf_gating::{EventView, GateTree};
use std::collections::HashMap;

const XML: &str = include_str!("data/gatingml_import_flowkit.xml");
const COUNTS: &str = include_str!("data/gatingml_import_flowkit_counts.txt");

#[test]
fn flowkits_gatingml_imports_and_gives_flowkits_counts() {
    let imp = from_gatingml(XML, "Comp-").unwrap();
    assert!(imp.notes.is_empty(), "{:?}", imp.notes);
    let t = &imp.tree;
    let nodes = t.self_and_descendants(GateTree::ROOT).unwrap();
    assert_eq!(nodes.len(), 15, "14 populations and All Events");
    // the hierarchy is FlowKit's
    let by_name = |n: &str| nodes.iter().copied().find(|&k| t.name(k).ok() == Some(n)).unwrap();
    assert_eq!(t.path(by_name("APC_BV711_hiFSC")).unwrap(), ["Cells", "APC_BV711", "APC_BV711_hiFSC"]);
    let path = sf_fcs::test_assets().join("fcs/multi stain/AF700 alone.fcs");
    if !path.exists() {
        eprintln!("SKIPPED: fixture missing ({})", path.display());
        return;
    }
    let fcs = Fcs::read(&path).unwrap();
    let channels: Vec<String> = fcs.params.iter().map(|p| p.name.clone()).collect();
    let view = EventView::new(&fcs.events, fcs.n_params(), &channels).unwrap();
    let ev = t.evaluate(&view).unwrap();
    let mut want: HashMap<&str, usize> = HashMap::new();
    for l in COUNTS.lines().filter(|l| !l.trim().is_empty()) {
        let (k, v) = l.rsplit_once(' ').unwrap();
        want.insert(k, v.parse().unwrap());
    }
    assert_eq!(want["events"], fcs.n_events);
    let mut wrong = Vec::new();
    for &k in &nodes[1..] {
        let name = t.name(k).unwrap();
        if ev.counts[k] != want[name] {
            wrong.push(format!("{name}: {} here, FlowKit {}", ev.counts[k], want[name]));
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
}

#[test]
fn what_cannot_be_read_exactly_is_left_out_and_named() {
    let xml = r#"<gating:Gating-ML xmlns:gating="g" xmlns:transforms="t" xmlns:data-type="d">
      <transforms:transformation transforms:id="hl"><transforms:fratio transforms:A="1" transforms:B="0" transforms:C="0"/></transforms:transformation>
      <gating:RectangleGate gating:id="A"><gating:dimension gating:min="1" gating:max="5"><data-type:fcs-dimension data-type:name="FSC-A"/></gating:dimension></gating:RectangleGate>
      <gating:RectangleGate gating:id="H" gating:parent_id="A"><gating:dimension gating:transformation-ref="hl" gating:min="0.1"><data-type:fcs-dimension data-type:name="FL1"/></gating:dimension></gating:RectangleGate>
      <gating:RectangleGate gating:id="UnderH" gating:parent_id="H"><gating:dimension gating:min="1"><data-type:fcs-dimension data-type:name="FL2"/></gating:dimension></gating:RectangleGate>
      <gating:RectangleGate gating:id="M"><gating:dimension gating:compensation-ref="matrix1" gating:min="1"><data-type:fcs-dimension data-type:name="FL1"/></gating:dimension></gating:RectangleGate>
      <gating:RectangleGate gating:id="C"><gating:dimension gating:compensation-ref="FCS" gating:min="1"><data-type:fcs-dimension data-type:name="FL1"/></gating:dimension></gating:RectangleGate>
      <gating:BooleanGate gating:id="B"><gating:and><gating:gateReference gating:ref="A"/><gating:gateReference gating:ref="H"/></gating:and></gating:BooleanGate>
    </gating:Gating-ML>"#;
    let imp = from_gatingml(xml, "Comp-").unwrap();
    let names: Vec<&str> = imp.tree.self_and_descendants(GateTree::ROOT).unwrap().into_iter().skip(1).map(|k| imp.tree.name(k).unwrap()).collect();
    assert_eq!(names, ["A", "C"]);
    let joined = imp.notes.join(" | ");
    for want in ["'H' left out: the fratio transformation is not supported", "'UnderH' left out: it is below 'H'", "'M' left out: compensation by the matrix 'matrix1'", "'B' left out: it combines 'H'"] {
        assert!(joined.contains(want), "{want} not in {joined}");
    }
    // the file's own compensation reads the Comp- channel
    let c = imp.tree.self_and_descendants(GateTree::ROOT).unwrap()[2];
    match imp.tree.kind(c).unwrap() {
        sf_gating::NodeKind::Gate(g) => assert_eq!(g.x_chan, "Comp-FL1"),
        _ => panic!(),
    }
    assert!(from_gatingml("<Workspace/>", "Comp-").is_err());
}
