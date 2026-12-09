//! Percentile and tethered (anchored) range gates take their edges from the PARENT population of the sample they
//! are evaluated on (FlowJo's non-control percentile gate "re-sizes" on each file; a tethered gate's lower edge is
//! a statistic of the data times a multiplier).

use sf_core::scale::ScaleSpec;
use sf_gating::workspace::{gates_from_json, gates_to_json};
use sf_gating::{EventView, Gate, GateKind, GateTree};
use std::collections::HashMap;

fn chans() -> Vec<String> {
    vec!["X".to_string(), "Y".to_string()]
}

/// 1000 events: X = 0..999, Y = 0 for the first half and 1 for the second.
fn data(shift: f32) -> Vec<f32> {
    (0..1000).flat_map(|i| [i as f32 + shift, if i < 500 { 0.0 } else { 1.0 }]).collect()
}

#[test]
fn a_percentile_gate_takes_its_edges_from_the_parent_of_each_sample() {
    let mut t = GateTree::new("All Events");
    let upper = t.add_gate(GateTree::ROOT, "Upper", Gate::interval("Y", 0.5, 2.0).unwrap()).unwrap();
    // the brightest 10% of the parent (X 500..999): from its 90th percentile (type 7: 949.1) up
    let parent_raw: Vec<f64> = (500..1000).map(|v| v as f64).collect();
    let g = Gate::percentile("X", 90.0, 100.0, ScaleSpec::Identity, &parent_raw).unwrap();
    assert_eq!(g.xs[0], 949.1);
    let top = t.add_gate(upper, "Top10", g.clone()).unwrap();
    let bottom = t.add_gate(upper, "Bottom5", Gate::percentile("X", 0.0, 5.0, ScaleSpec::Identity, &parent_raw).unwrap()).unwrap();
    let c = chans();
    let d = data(0.0);
    let ev = t.evaluate(&EventView::new(&d, 2, &c).unwrap()).unwrap();
    assert_eq!(ev.counts[top], 50, "950..999");
    assert_eq!(ev.counts[bottom], 25, "500..524 (below the 5th percentile, 524.95)");
    assert_eq!(ev.bounds[top].unwrap().0, 949.1);
    // another sample whose values are 300 higher: the same gate follows the data
    let d2 = data(300.0);
    let ev2 = t.evaluate(&EventView::new(&d2, 2, &c).unwrap()).unwrap();
    assert_eq!(ev2.counts[top], 50);
    assert_eq!(ev2.bounds[top].unwrap().0, 1249.1);
    // on a logicle axis the bounds are reported in display space, membership stays in data
    let lg = ScaleSpec::Logicle { t: 262_144.0, w: 0.5, m: 4.5, a: 0.0 };
    let gl = Gate::percentile("X", 90.0, 100.0, lg.clone(), &parent_raw).unwrap();
    assert!((gl.xs[0] - lg.build().unwrap().forward(949.1)).abs() < 1e-12);
    let mut t2 = GateTree::new("All Events");
    let u2 = t2.add_gate(GateTree::ROOT, "Upper", Gate::interval("Y", 0.5, 2.0).unwrap()).unwrap();
    let k = t2.add_gate(u2, "Top10", gl).unwrap();
    assert_eq!(t2.evaluate(&EventView::new(&d, 2, &c).unwrap()).unwrap().counts[k], 50);
}

#[test]
fn a_tethered_gate_starts_at_a_multiple_of_the_parents_percentile_and_round_trips_through_a_workspace() {
    let mut t = GateTree::new("All Events");
    let all: Vec<f64> = (0..1000).map(|v| v as f64).collect();
    // lower edge at 1.5 x the median (499.5) = 749.25; upper edge open
    let g = Gate::tethered("X", 50.0, 1.5, ScaleSpec::Identity, &all).unwrap();
    let k = t.add_gate(GateTree::ROOT, "Bright", g).unwrap();
    let pct = t.add_gate(GateTree::ROOT, "Mid", Gate::percentile("X", 25.0, 75.0, ScaleSpec::Identity, &all).unwrap()).unwrap();
    let c = chans();
    let d = data(0.0);
    let ev = t.evaluate(&EventView::new(&d, 2, &c).unwrap()).unwrap();
    assert_eq!(ev.counts[k], 250, "750..999");
    assert_eq!(ev.counts[pct], 500, "250 (249.75) .. 749 (749.25)");
    // a workspace keeps the rule, not only the last bounds
    let json = gates_to_json(&t, &HashMap::new());
    let back = gates_from_json(&json, "All Events").unwrap().0.tree;
    let names: Vec<GateKind> = back
        .self_and_descendants(GateTree::ROOT)
        .unwrap()
        .into_iter()
        .skip(1)
        .filter_map(|n| match back.kind(n).unwrap() {
            sf_gating::NodeKind::Gate(g) => Some(g.kind.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(names, vec![GateKind::Tethered { pct: 50.0, factor: 1.5 }, GateKind::Percentile { lo: 25.0, hi: 75.0 }]);
    let ev = back.evaluate(&EventView::new(&d, 2, &c).unwrap()).unwrap();
    assert_eq!(ev.counts.iter().skip(1).copied().collect::<Vec<_>>(), vec![250, 500]);
    assert!(Gate::tethered("X", 50.0, 0.0, ScaleSpec::Identity, &all).is_err());
    assert!(Gate::percentile("X", 50.0, 40.0, ScaleSpec::Identity, &all).is_err());
}
