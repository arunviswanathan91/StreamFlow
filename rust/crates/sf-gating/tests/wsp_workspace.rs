//! Import a real FlowJo workspace from the test-data folder and compare every population's event count with the
//! count FlowJo itself saved in the file. The data are not in the repository: see `sf_fcs::test_assets`. The
//! test takes the first workspace it finds under `<assets>/workspace files/*/` that has FCS files beside it, so
//! nothing here names an experiment. It skips (loudly) when there is none.
//!
//! What this establishes (and what it does not): geometry, transforms (linear/biex), compensation and tree
//! structure are right when user-drawn gates land within ~2 % of FlowJo's counts across well over a hundred
//! populations. FlowJo is not bit-reproducible from the file: its gates carry `gateResolution="256"` (a 256x256
//! raster), which exact point-in-polygon cannot copy.

use sf_fcs::Fcs;
use sf_gating::wsp::parse_wsp;
use sf_gating::{EventView, GateTree};
use std::path::PathBuf;

/// `(folder, workspace file)` of the first usable workspace.
fn workspace() -> Option<(PathBuf, PathBuf)> {
    let root = sf_fcs::test_assets().join("workspace files");
    let mut folders: Vec<PathBuf> = std::fs::read_dir(root).ok()?.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.is_dir()).collect();
    folders.sort();
    for folder in folders {
        let mut files: Vec<PathBuf> = std::fs::read_dir(&folder).ok()?.filter_map(|e| e.ok().map(|e| e.path())).collect();
        files.sort();
        let has_fcs = files.iter().any(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("fcs")));
        if let Some(wsp) = files.iter().find(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("wsp"))) {
            if has_fcs {
                return Some((folder.clone(), wsp.clone()));
            }
        }
    }
    None
}

struct Row {
    sample: String,
    path: String,
    got: u64,
    want: u64,
    auto: bool,
}

fn compare_all() -> Option<(usize, usize, Vec<Row>)> {
    let (dir, wsp) = workspace()?;
    let text = std::fs::read_to_string(wsp).ok()?;
    let samples = parse_wsp(&text).unwrap();
    let (mut rows, mut checked) = (Vec::new(), 0);
    for s in &samples {
        let Some(file) = &s.file_name else { continue };
        let Ok(fcs) = Fcs::read(dir.join(file)) else { continue };
        checked += 1;
        let channels: Vec<String> = fcs.params.iter().map(|p| p.name.clone()).collect();
        let (view, names) = s.build_view(&fcs.events, &channels).unwrap_or_else(|e| panic!("{}: {e}", s.name));
        let ev = s.tree.evaluate(&EventView::new(&view, names.len(), &names).unwrap()).unwrap();
        assert!(ev.warnings.is_empty(), "{}: {:?}", s.name, ev.warnings);
        assert_eq!(s.flowjo_counts[&GateTree::ROOT] as usize, fcs.n_events, "{}: total events", s.name);
        for (&id, &want) in &s.flowjo_counts {
            if id != GateTree::ROOT {
                rows.push(Row { sample: s.name.clone(), path: s.tree.path(id).unwrap().join(" > "), got: ev.counts[id] as u64, want, auto: s.auto_gates.contains(&id) });
            }
        }
    }
    Some((samples.len(), checked, rows))
}

fn rel(r: &Row) -> f64 {
    (r.got as f64 - r.want as f64).abs() / r.want.max(1) as f64
}

#[test]
fn imported_user_gates_reproduce_flowjos_saved_counts() {
    let Some((n_samples, checked, rows)) = compare_all() else {
        eprintln!("SKIPPED: no FlowJo workspace with FCS files under the test-data folder (set STREAMFLOW_TEST_ASSETS)");
        return;
    };
    assert!(checked >= 30, "only {checked} of {n_samples} samples had their FCS file");
    let user: Vec<&Row> = rows.iter().filter(|r| !r.auto).collect();
    // KNOWN OUTLIER: in the workspace this was developed on, one single-stain control disagrees with FlowJo on one
    // gate by about 44 % under either orientation of the shared matrix, while the same matrix reproduces the 30+
    // experimental samples to ~0.3 % (FlowKit gives the same number as this importer for that tube, so FlowJo
    // evidently compensated it differently). At most ONE sample may be set aside for that, and only when it is
    // off by more than 20 %, so the exclusion cannot widen unnoticed.
    let worst = user.iter().filter(|r| r.want >= 200).max_by(|a, b| rel(a).total_cmp(&rel(b))).filter(|r| rel(r) > 0.20).map(|r| r.sample.clone());
    let kept: Vec<&&Row> = user.iter().filter(|r| Some(&r.sample) != worst.as_ref()).collect();
    let bad: Vec<String> = kept.iter().filter(|r| rel(r) > 0.02 && r.want >= 200).map(|r| format!("{} / {}: got {}, FlowJo {} ({:.1}%)", r.sample, r.path, r.got, r.want, rel(r) * 100.0)).collect();
    let mean: f64 = kept.iter().map(|r| rel(r)).sum::<f64>() / kept.len() as f64;
    eprintln!("{checked} of {n_samples} samples, {} user-gate populations, mean |diff| {:.3}%, {} beyond 2%{}", kept.len(), mean * 100.0, bad.len(), worst.map_or(String::new(), |w| format!("; set aside: {w}")));
    for b in &bad {
        eprintln!("  {b}");
    }
    assert!(kept.len() >= 150, "{} user-gate populations", kept.len());
    assert!(mean < 0.005, "mean relative difference {:.3}% is too large", mean * 100.0);
    // known limitation, kept visible rather than hidden: a handful of single-stain control tubes
    assert!(bad.len() <= 6, "unexpected disagreements with FlowJo:\n{}", bad.join("\n"));
}

#[test]
fn flowjos_own_auto_gates_are_reported_not_trusted() {
    let Some((_, _, rows)) = compare_all() else { return };
    let auto = rows.iter().filter(|r| r.auto).count();
    assert!(auto > 0, "FlowJo's automatic gates should be flagged userDefined=0");
    eprintln!("{auto} FlowJo auto-generated populations (not asserted)");
}
