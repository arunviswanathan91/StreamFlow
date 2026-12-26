//! Regression tests for wrong-number bugs: stale results reported as new, maps read against other events, a channel
//! silently replaced by another, and the like.

use super::*;
use crate::sample::LoadedSample;
use sf_core::json::Json;
use sf_core::rng::Rng;

fn j(s: &str) -> Json {
    Json::parse(s).unwrap()
}

/// `n` samples of 2000 random events on FSC-A, SSC-A, CD3-A, CD4-A (sample `k` shifted a little).
fn app_with(n: usize) -> App {
    let mut app = App::new();
    for k in 0..n {
        let mut rng = Rng::new(3 + k as u64);
        let events = (0..2000).flat_map(|_| [(rng.next_f64() * 200_000.0) as f32, (rng.next_f64() * 100_000.0) as f32, (rng.next_f64() * 20_000.0 - 500.0 + 300.0 * k as f64) as f32, (rng.next_f64() * 20_000.0 - 500.0) as f32]).collect();
        app.session.add_sample(LoadedSample::synthetic(&format!("s{k}.fcs"), &["FSC-A", "SSC-A", "CD3-A", "CD4-A"], vec![262_144.0; 4], events));
    }
    app.set_headless();
    app
}

#[test]
fn a_failed_apoptosis_run_never_reports_the_previous_samples_numbers() {
    let mut app = app_with(2);
    let ok = app.run_tool("run_apoptosis", &j(r#"{"sample":0,"annexin_channel":"CD3-A","viability_channel":"CD4-A"}"#));
    assert!(!ok.is_error, "{}", ok.text);
    // the same channel twice on sample 1: refused, and the result of sample 0 is gone rather than returned again
    let bad = app.run_tool("run_apoptosis", &j(r#"{"sample":1,"annexin_channel":"CD3-A","viability_channel":"CD3-A"}"#));
    assert!(bad.is_error && bad.text.contains("two different channels"), "{}", bad.text);
    assert!(app.ana.apop.is_none() && app.ana.apop_src.is_none());
}

#[test]
fn hand_thresholds_and_gates_use_the_results_own_channels_not_the_panels_current_ones() {
    let mut app = app_with(1);
    let ok = app.run_tool("run_apoptosis", &j(r#"{"annexin_channel":"CD3-A","viability_channel":"CD4-A"}"#));
    assert!(!ok.is_error, "{}", ok.text);
    // the user then picks other channels in the panel without running again
    app.ana.annexin_channel = "FSC-A".into();
    app.ana.pi_channel = "SSC-A".into();
    app.apoptosis_set_thresholds(5000.0, 8000.0);
    let (_, r, _) = app.ana.apop.clone().unwrap();
    let s = app.session.sample(0);
    let late = (0..s.n_events).filter(|&i| s.events[i * 4 + 2] as f64 >= 5000.0 && s.events[i * 4 + 3] as f64 >= 8000.0).count();
    assert_eq!(r.counts[2], late, "counted on CD3-A x CD4-A, the channels of the result");
    assert!(app.status.contains("CD3-A") && app.status.contains("CD4-A"), "{}", app.status);
    app.ana_make_gates(analysis_view::Kind::Apoptosis).unwrap();
    let live = app.session.tree(0).find(&["Live"]).unwrap();
    let g = app.session.gate_of(0, live).unwrap();
    assert_eq!((g.x_chan.as_str(), g.y_chan.as_deref()), ("CD3-A", Some("CD4-A")));
}

#[test]
fn a_failed_cell_cycle_or_proliferation_run_clears_the_old_result() {
    let mut app = app_with(1);
    app.ana.cycle_channel = "CD3-A".into();
    app.run_cell_cycle();
    app.ana.restrict = vec!["Nope".into()];
    app.run_cell_cycle();
    assert!(app.ana.cycle.is_none() && app.ana.cycle_src.is_none());
    app.run_proliferation();
    assert!(app.ana.prolif.is_none());
}

fn gate_all(app: &mut App) {
    for si in 0..app.session.samples().len() {
        let g = sf_gating::Gate::rectangle("CD3-A", "CD4-A", 5000.0, 20_000.0, 5000.0, 20_000.0).unwrap();
        app.session.paste_gate(si, sf_gating::GateTree::ROOT, g, "DP").unwrap();
        let g = sf_gating::Gate::rectangle("CD3-A", "CD4-A", -1000.0, 5000.0, -1000.0, 5000.0).unwrap();
        app.session.paste_gate(si, sf_gating::GateTree::ROOT, g, "DN").unwrap();
    }
}

#[test]
fn a_classifier_or_matrix_that_cannot_run_is_an_error_not_the_previous_result() {
    let mut app = app_with(6);
    gate_all(&mut app);
    let ok = app.run_tool("classify_samples", &j(r#"{"groups":{"A":[0,1,2],"B":[3,4,5]}}"#));
    assert!(!ok.is_error, "{}", ok.text);
    assert!(app.xs.class.is_some());
    let one = app.run_tool("classify_samples", &j(r#"{"samples":[0]}"#));
    assert!(one.is_error && one.text.contains("at least 2"), "one sample cannot be classified, and the old result is not returned: {}", one.text);
    assert!(app.xs.class.is_none());
    // the cross-sample matrix: a run that stops early leaves no matrix behind
    assert!(!app.run_tool("cross_sample_matrix", &j("{}")).is_error);
    app.xs.sel = vec![false; 6];
    app.run_cross_sample();
    assert!(app.xs.matrix.is_none() && app.xs.drift.is_none());
}

#[test]
fn kinetics_never_measures_another_channel_than_the_one_asked_for() {
    let mut app = App::new();
    let mut rng = Rng::new(9);
    let mk = |names: &[&str], rng: &mut Rng| -> LoadedSample {
        let events = (0..1500).flat_map(|i| [i as f32 * 0.01, (rng.next_f64() * 1000.0) as f32, (rng.next_f64() * 1000.0) as f32]).collect();
        LoadedSample::synthetic("k.fcs", names, vec![262_144.0; 3], events)
    };
    // sample 0 has no Fluo-4 channel; samples 1 and 2 do
    app.session.add_sample(mk(&["Time", "FITC-A", "PE-A"], &mut rng));
    app.session.add_sample(mk(&["Time", "Fluo4-A", "PE-A"], &mut rng));
    app.session.add_sample(mk(&["Time", "Fluo4-A", "PE-A"], &mut rng));
    app.set_headless();
    let ok = app.run_tool("run_kinetics", &j(r#"{"samples":[1,2],"channel":"Fluo4-A"}"#));
    assert!(!ok.is_error, "{}", ok.text);
    assert_eq!(app.cmp.k_channel, "Fluo4-A", "kept although sample 0 lacks it");
    assert_eq!(app.cmp.k_result.as_ref().unwrap().channel, "Fluo4-A");
    // a sample without the channel among the chosen ones is an error that names it
    let bad = app.run_tool("run_kinetics", &j(r#"{"samples":[1,0],"channel":"Fluo4-A"}"#));
    assert!(bad.is_error && bad.text.contains("sample 0 (k.fcs) has no such channel"), "{}", bad.text);
    // the screen keeps the choice too
    app.cmp.k_channel = "Fluo4-A".into();
    app.cmp.k_sel = vec![false, true, true];
    app.run_kinetics();
    assert_eq!(app.cmp.k_channel, "Fluo4-A");
}

#[test]
fn pooling_again_drops_the_old_map_so_exports_and_colours_never_mix_events() {
    let mut app = app_with(2);
    let run = |app: &mut App, name: &str, input: &str| {
        let out = app.run_tool(name, &j(input));
        assert!(!out.is_error, "{name}: {}", out.text);
        out
    };
    run(&mut app, "run_dim_reduction", r#"{"markers":["CD3-A","CD4-A"],"events_per_sample":300,"method":"umap","n_neighbors":10,"seed":1}"#);
    run(&mut app, "wait_for_job", "{}");
    assert!(app.disc.emb.is_some());
    // clustering with new pooling arguments pools other events: the map of the old events must go
    run(&mut app, "run_clustering", r#"{"method":"kmeans","k":2,"seed":3,"events_per_sample":500}"#);
    run(&mut app, "wait_for_job", "{}");
    assert!(app.disc.emb.is_none(), "the map belonged to the previous pooled events");
    let dir = std::env::temp_dir().join(format!("sf-science-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("pooled.csv");
    run(&mut app, "export_map", &format!(r#"{{"path":{}}}"#, Json::Str(path.display().to_string()).write()));
    let csv = std::fs::read_to_string(&path).unwrap();
    assert!(csv.starts_with("sample,event,cluster,cluster_name,") && csv.lines().count() == 1001, "{}", &csv[..200.min(csv.len())]);
    // a map and clusters of different events (as before the fix) are refused, never indexed out of bounds
    let input = app.disc.input.clone().unwrap();
    let mut short = input.clone();
    std::sync::Arc::make_mut(&mut short.rows).truncate(10);
    app.disc.emb = Some(crate::embed::Embedding { input: short, xy: vec![0.0; 20].into(), quality: None });
    let e = app.run_tool("export_map", &j(&format!(r#"{{"path":{}}}"#, Json::Str(path.display().to_string()).write())));
    assert!(e.is_error && e.text.contains("other pooled events"), "{}", e.text);
    let v = app.run_tool("view_map", &j(r#"{"color_by":"cluster"}"#));
    assert!(v.is_error, "{}", v.text);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_boolean_on_all_samples_is_made_on_all_or_on_none() {
    let mut app = app_with(3);
    gate_all(&mut app);
    // sample 2 already has a population with the new name
    let g = sf_gating::Gate::rectangle("FSC-A", "SSC-A", 0.0, 1.0, 0.0, 1.0).unwrap();
    app.session.paste_gate(2, sf_gating::GateTree::ROOT, g, "DP or DN").unwrap();
    let undo_before: Vec<bool> = (0..3).map(|i| app.session.can_undo(i)).collect();
    let pops = vec![vec!["DP".to_string()], vec!["DN".to_string()]];
    let r = app.make_boolean(&[0, 1, 2], &[], boolean_view::Op::Or, &pops, Some("DP or DN"), false);
    assert!(r.as_ref().is_err_and(|e| e.contains("sample 2") && e.contains("Nothing was made")), "{r:?}");
    for i in 0..2 {
        assert!(app.session.tree(i).find(&["DP or DN"]).is_none(), "sample {i} was taken back");
        assert!(!app.session.can_redo(i));
    }
    assert_eq!((0..3).map(|i| app.session.can_undo(i)).collect::<Vec<_>>(), undo_before);
    // with a free name it is made everywhere, one undo step per sample
    let ok = app.make_boolean(&[0, 1, 2], &[], boolean_view::Op::Or, &pops, Some("Either"), false).unwrap();
    assert_eq!(ok.lines().count(), 3, "{ok}");
}

#[test]
fn approving_rules_that_fail_part_way_leaves_no_half_made_populations() {
    use sf_core::discovery::{Clause, Rule};
    let mut app = app_with(2);
    app.disc.sel = vec![true, true];
    app.disc.features = vec![("CD3-A".into(), true), ("CD4-A".into(), true)];
    app.disc.per_sample = 500;
    assert!(app.disc_pool_only(), "{}", app.status);
    let input = app.disc.input.clone().unwrap();
    let th: std::collections::BTreeMap<String, f64> = [("CD3-A".to_string(), input.request.transform.apply(5000.0)), ("CD4-A".to_string(), input.request.transform.apply(5000.0))].into();
    let rule = |name: &str| Rule { name: name.into(), clauses: vec![Clause { channel: "CD3-A".into(), positive: true }] };
    // the second rule has no usable name: the whole approval is refused and the first rule's population is not left
    let r = crate::embed::approve_rules(&mut app.session, &input, &[rule("CD3 high"), rule("  ")], &[true, true], &th, crate::embed::Scope::Embedded);
    assert!(r.is_err(), "{:?}", r.map(|a| a.populations));
    for i in 0..2 {
        assert!(app.session.tree(i).find(&["CD3 high"]).is_none() && !app.session.can_undo(i), "sample {i}");
    }
    let ok = crate::embed::approve_rules(&mut app.session, &input, &[rule("CD3 high")], &[true], &th, crate::embed::Scope::Embedded).unwrap();
    assert_eq!((ok.populations, ok.samples), (2, 2));
}

#[test]
fn editing_a_spillover_keeps_the_non_negative_mode_and_a_workspace_remembers_it() {
    use sf_core::compensation::Mode;
    let mut app = app_with(2);
    let m = crate::sample::CompInfo { detectors: vec!["CD3-A".into(), "CD4-A".into()], spill: vec![1.0, 0.1, 0.05, 1.0], source: "t".into() };
    app.session.set_compensation(0, &m, Mode::NonNegative).unwrap();
    app.session.set_compensation(1, &m, Mode::Standard).unwrap();
    let r = app.run_tool("set_spillover", &j(r#"{"sample":0,"from":"CD3-A","into":"CD4-A","percent":12}"#));
    assert!(!r.is_error, "{}", r.text);
    assert_eq!(app.session.sample(0).comp_mode, Mode::NonNegative, "{}", r.text);
    assert_eq!(app.session.sample(1).comp_mode, Mode::Standard);
    let s0 = app.session.sample(0);
    let ci = s0.channel_index("Comp-CD4-A").unwrap();
    assert!((0..s0.n_events).all(|r| s0.events[r * s0.channels.len() + ci] >= 0.0), "still non-negative");
    // saved and opened again: the same mode
    let doc = app.session.to_workspace_json();
    app.session.clear_compensation(0);
    app.session.apply_workspace_json(&doc).unwrap();
    assert_eq!(app.session.sample(0).comp_mode, Mode::NonNegative);
}
