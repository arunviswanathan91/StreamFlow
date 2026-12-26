//! Gates on values that are no numbers, and files whose gates cannot be read: nothing may end up in a population it was
//! not gated into. Each test failed before 2026-12-27.

use sf_core::json::Json;
use sf_gating::gatingml::to_gatingml;
use sf_gating::gatingml_import::from_gatingml;
use sf_gating::*;
use std::collections::HashMap;

#[test]
fn an_event_without_a_value_is_in_no_quadrant() {
    let spider = |q| Gate::new(GateKind::Quadrant(q), "X", Some("Y"), vec![5.0, 5.0, 5.0, 9.0, 9.0], vec![5.0, 9.0, 9.0, 5.0, 5.0]).unwrap();
    let curly = |q| Gate::new(GateKind::CurlyQuad(q), "X", Some("Y"), vec![5.0, 0.1], vec![5.0, 0.1]).unwrap();
    for q in [Quad::Q1, Quad::Q2, Quad::Q3, Quad::Q4] {
        for (x, y) in [(f64::NAN, 1.0), (1.0, f64::NAN), (f64::NAN, f64::NAN)] {
            assert!(!spider(q).contains(x, y) && !curly(q).contains(x, y), "{q:?} holds ({x}, {y})");
        }
    }
    let count = |x, y| [Quad::Q1, Quad::Q2, Quad::Q3, Quad::Q4].iter().filter(|q| spider(**q).contains(x, y)).count();
    assert!(count(1.0, 1.0) == 1 && count(9.0, 1.0) == 1);
}

#[test]
fn a_gate_below_one_that_cannot_be_read_goes_with_it() {
    let doc = r#"[{"id":"a","name":"Cells","type":"rectangle","x_channel":"X","y_channel":"Y","xs":[0,"?"],"ys":[0,1]},
        {"id":"b","parent_id":"a","name":"T cells","type":"interval","x_channel":"X","xs":[0,1],"ys":[]},
        {"id":"c","name":"Other","type":"interval","x_channel":"X","xs":[0,1],"ys":[]},
        {"id":"d","name":"Odd","type":"interval","x_channel":"X","xs":[0,1],"ys":[],"invert":"yes"}]"#;
    let (g, w) = workspace::gates_from_json(&Json::parse(doc).unwrap(), "All Events").unwrap();
    let names: Vec<_> = g.tree.children(GateTree::ROOT).unwrap().iter().map(|&n| g.tree.name(n).unwrap().to_string()).collect();
    assert_eq!(names, ["Other"], "{w:?}");
    assert!(w.iter().any(|m| m.contains("T cells")) && w.iter().any(|m| m.contains("invert")), "{w:?}");
}

#[test]
fn gatingml_names_and_booleans_survive_the_trip() {
    let gate = || Gate::rectangle("X", "Y", 0.0, 1.0, 0.0, 1.0).unwrap();
    let mut t = GateTree::new("All Events");
    let a = t.add_gate(GateTree::ROOT, "CD3+ T cells", gate()).unwrap();
    t.add_gate(a, "4th", gate()).unwrap();
    t.add_boolean(GateTree::ROOT, "one", BoolExpr::And(vec![BoolExpr::Ref(a)])).unwrap();
    let flat = Gate::ellipse("X", "Y", 1.0, 1.0, 0.0, 1.0, 0.0);
    let ex = to_gatingml(&t, &HashMap::new());
    assert!(ex.warnings.is_empty(), "{:?}", ex.warnings);
    assert_eq!(ex.exported.iter().map(|e| e.0.as_str()).collect::<Vec<_>>(), ["CD3pos_T_cells", "_4th", "one"]);
    let back = from_gatingml(&ex.xml, "Comp-").unwrap();
    let mut names: Vec<_> = back.tree.self_and_descendants(GateTree::ROOT).unwrap().iter().skip(1).map(|&n| back.tree.path(n).unwrap().join("/")).collect();
    names.sort();
    assert_eq!(names, ["CD3+ T cells", "CD3+ T cells/4th", "one"]);
    if let Ok(g) = flat {
        t.add_gate(GateTree::ROOT, "flat", g).unwrap();
        assert!(to_gatingml(&t, &HashMap::new()).warnings.iter().any(|w| w.contains("no width")));
    }
}

#[test]
fn gatingml_reads_one_as_true_and_refuses_an_edge_that_is_no_number() {
    let gml = |min: &str, flag: &str| {
        format!(
            r#"<gating:Gating-ML xmlns:gating="g" xmlns:data-type="d">
 <gating:RectangleGate gating:id="A"><gating:dimension gating:min="1"><data-type:fcs-dimension data-type:name="X"/></gating:dimension></gating:RectangleGate>
 <gating:RectangleGate gating:id="B"><gating:dimension gating:min="{min}"><data-type:fcs-dimension data-type:name="X"/></gating:dimension></gating:RectangleGate>
 <gating:BooleanGate gating:id="N"><gating:and><gating:gateReference gating:ref="A"/><gating:gateReference gating:ref="A" gating:use-as-complement="{flag}"/></gating:and></gating:BooleanGate>
</gating:Gating-ML>"#
        )
    };
    let i = from_gatingml(&gml("1,5", "1"), "Comp-").unwrap();
    assert!(i.notes.iter().any(|n| n.contains("'B' left out") && n.contains("not a number")), "{:?}", i.notes);
    let n = i.tree.self_and_descendants(GateTree::ROOT).unwrap().into_iter().find(|&n| i.tree.name(n).unwrap() == "N").unwrap();
    assert!(matches!(i.tree.kind(n).unwrap(), NodeKind::Boolean(BoolExpr::And(v)) if matches!(v[1], BoolExpr::Not(_))));
    assert!(from_gatingml(&gml("-INF", "false"), "Comp-").unwrap().notes.is_empty());
}

#[test]
fn a_boolean_with_an_empty_part_is_refused() {
    let mut t = GateTree::new("All Events");
    let a = t.add_gate(GateTree::ROOT, "A", Gate::interval("X", 0.0, 1.0).unwrap()).unwrap();
    assert!(t.add_boolean(GateTree::ROOT, "B", BoolExpr::Or(vec![BoolExpr::Ref(a), BoolExpr::And(vec![])])).is_err());
}
