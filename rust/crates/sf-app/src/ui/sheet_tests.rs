//! Every sheet, opened where the user opens it, filled in, pressed and read, on small made-up samples. SF_SHEETS
//! names a folder: every sheet is then also drawn there, light and dark.

use super::sheet::Work;
use super::{theme, App};
use crate::sample::LoadedSample;
use eframe::egui::{self, Pos2, Rect};
use sf_core::json::Json;
use sf_core::rng::Rng;

fn j(s: &str) -> Json {
    Json::parse(s).unwrap()
}

struct Desk {
    app: App,
    ctx: egui::Context,
    snap: super::snapshot::Snapshotter,
    t: f64,
    tall: f32,
}

impl Desk {
    fn new(app: App) -> Desk {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        Desk { app, ctx, snap: Default::default(), t: 1.0, tall: 900.0 }
    }

    fn frame(&mut self) -> egui::FullOutput {
        self.t += 0.05;
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1440.0, self.tall))), time: Some(self.t), ..Default::default() };
        let app = &mut self.app;
        let o = self.ctx.run(input, |c| app.show(c));
        self.snap.update(&o.textures_delta);
        o
    }

    fn words(&mut self) -> String {
        self.frame();
        self.frame().shapes.iter().filter_map(|s| if let egui::Shape::Text(t) = &s.shape { Some(t.galley.text().to_string()) } else { None }).collect::<Vec<_>>().join("\n")
    }

    /// Press the open sheet's button and wait for its answer.
    fn press(&mut self, w: Work) -> crate::assist::ToolOutput {
        self.app.press_sheet(w);
        self.settle();
        let a = self.app.sheets.kept[&w].answer.as_ref().unwrap_or_else(|| panic!("{w:?}: no answer: {}", self.app.status));
        a.out.clone()
    }

    fn settle(&mut self) {
        let start = std::time::Instant::now();
        while start.elapsed().as_secs() < 240 {
            self.frame();
            let training = self.app.sheets.kept.values().any(|s| s.on.contains("training") || s.on.contains("started") || s.on.contains("job"));
            if !self.app.is_busy() && self.app.sheets.replaying.is_none() && !training {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("still busy: {}", self.app.status);
    }

    /// Nothing an agent's answer says to agents reaches the user, and the sheet draws.
    fn good(&mut self, w: Work) -> String {
        let out = self.press(w);
        assert!(!out.is_error, "{w:?}: {}", out.text);
        for t in crate::assist::tools::names().iter().filter(|t| t.contains('_')) {
            assert!(!out.text.contains(t.as_str()) && !self.app.status.contains(t.as_str()), "{w:?} names {t}:\n{}\n{}", out.text, self.app.status);
        }
        assert!(!self.app.status.contains("agent") && !out.text.contains("agent"), "{w:?}: {}\n{}", self.app.status, out.text);
        let seen = self.words();
        assert!(seen.contains(w.about().title), "{w:?} is not on screen");
        assert!(!seen.contains("The settings have changed"), "{w:?} calls its own answer old");
        if let Some(d) = std::env::var_os("SF_SHEETS") {
            println!("==== {w:?}\n{}\n[status] {}\n", out.text, self.app.status);
            self.picture(&std::path::PathBuf::from(d), &format!("{w:?}"));
        }
        out.text
    }

    fn picture(&mut self, dir: &std::path::Path, name: &str) {
        std::fs::create_dir_all(dir).unwrap();
        for dark in [false, true] {
            self.app.theme_choice = if dark { theme::Choice::Dark } else { theme::Choice::Light };
            let mut o = self.frame();
            for _ in 0..4 {
                o = self.frame();
            }
            let rgba = self.snap.render(&self.ctx, &o, 1440, 900);
            super::snapshot::write_png(&dir.join(format!("{name}-{}.png", if dark { "dark" } else { "light" })), 1440, 900, &rgba).unwrap();
        }
    }

    fn undo(&mut self) {
        for i in 0..self.app.session.samples().len() {
            while self.app.session.can_undo(i) && self.app.session.tree(i).self_and_descendants(sf_gating::GateTree::ROOT).unwrap().len() > 3 {
                self.app.do_undo(i);
            }
        }
    }
}

const CH: [&str; 6] = ["FSC-A", "SSC-A", "FITC-A", "PE-A", "APC-A", "BV421-A"];

/// Four samples: T cells (CD3), a third of them CD4 with CD25; the last two have more CD25.
fn ungated() -> App {
    let mut app = App::new();
    for k in 0..4u64 {
        let mut r = Rng::new(11 + k);
        let mut z = move || (0..12).map(|_| r.next_f64()).sum::<f64>() - 6.0;
        let pos = |z: f64, on: bool| if on { 12_000.0 * (0.35 * z).exp() } else { 150.0 + 180.0 * z };
        let ev = (0..3000usize)
            .flat_map(|i| {
                let t = i % 2 == 0;
                let cd4 = t && i % 3 == 0;
                let cd25 = cd4 && i % 12 < if k < 2 { 2 } else { 8 };
                let rare = i % 100 == 1;
                [90_000.0 + 9000.0 * z(), 40_000.0 + 6000.0 * z(), pos(z(), t), pos(z(), cd4 || rare), pos(z(), cd25), pos(z(), rare || t && !cd4)].map(|v| v as f32)
            })
            .collect();
        app.session.add_sample(LoadedSample::synthetic(&format!("{}{k}.fcs", if k < 2 { "rest" } else { "stim" }), &CH, vec![262_144.0; 6], ev));
    }
    app
}

/// The same with their panel, gates and two groups.
fn samples() -> App {
    let mut app = ungated();
    let run = |app: &mut App, t: &str, a: &str| {
        let o = app.run_tool(t, &j(a));
        assert!(!o.is_error, "{t}: {}", o.text);
    };
    app.set_headless();
    run(&mut app, "set_panel", r#"{"markers":{"FITC-A":"CD3","PE-A":"CD4","APC-A":"CD25","BV421-A":"CD8"}}"#);
    run(&mut app, "create_gate", r#"{"parent":[],"name":"T cells","type":"interval","x_channel":"FITC-A","x_min":2000,"x_max":200000}"#);
    run(&mut app, "create_gate", r#"{"parent":["T cells"],"name":"CD4+","type":"interval","x_channel":"PE-A","x_min":2000,"x_max":200000}"#);
    run(&mut app, "apply_to_samples", r#"{"population":["T cells"]}"#);
    run(&mut app, "apply_to_samples", r#"{"population":["T cells","CD4+"]}"#);
    run(&mut app, "create_sample_group", r#"{"name":"rest","samples":[0,1]}"#);
    run(&mut app, "create_sample_group", r#"{"name":"stim","samples":[2,3]}"#);
    app.ai.headless = false;
    app
}

fn path(p: &[&str]) -> Vec<String> {
    p.iter().map(|s| s.to_string()).collect()
}

#[test]
fn a_population_can_be_asked_everything_an_agent_can() {
    let mut d = Desk::new(samples());
    let cd4 = path(&["T cells", "CD4+"]);
    let t = path(&["T cells"]);

    d.app.open_sheet(Work::Together, 0, t.clone());
    assert!(d.good(Work::Together).contains("CD4"));
    d.app.open_sheet(Work::Rare, 0, vec![]);
    d.good(Work::Rare);
    d.app.open_sheet(Work::Edges, 0, vec![]);
    d.good(Work::Edges);
    d.app.open_sheet(Work::AgainstControl, 2, cd4.clone());
    let s = d.app.sheets.kept.get_mut(&Work::AgainstControl).unwrap();
    s.num.insert("control", 0.0);
    s.chan = "APC-A".into();
    d.good(Work::AgainstControl);
    d.app.open_sheet(Work::PooledCut, 0, t.clone());
    d.app.sheets.kept.get_mut(&Work::PooledCut).unwrap().chan = "APC-A".into();
    d.good(Work::PooledCut);
    d.app.open_sheet(Work::Channels, 0, vec![]);
    d.good(Work::Channels);
    d.app.open_sheet(Work::HowMany, 0, vec![]);
    assert!(d.good(Work::HowMany).contains("400"));
    d.app.open_sheet(Work::Scales, 0, vec![]);
    d.app.sheets.kept.get_mut(&Work::Scales).unwrap().rules = vec![j(r#"{"condition":"contains","value":"PE","transform":{"kind":"arcsinh","cofactor":150}}"#)];
    d.good(Work::Scales);

    // no spreading measured, no matrix in the files: the sheet says what is missing instead of failing
    for (w, why) in [(Work::VirtualFmo, "single stains"), (Work::FromFile, "carries its own matrix"), (Work::ImageFeatures, "Link images"), (Work::ClusterTree, "Run Clustering")] {
        d.app.open_sheet(w, 0, vec![]);
        assert!(d.words().contains(why), "{w:?}");
        assert!(d.app.sheet_input(w, &d.app.sheets.kept[&w]).is_err());
    }
}

#[test]
fn an_answer_can_be_kept_as_populations_and_taken_back() {
    let mut d = Desk::new(samples());
    let cd4 = path(&["T cells", "CD4+"]);
    let has = |d: &Desk, i: usize, start: &str| {
        let t = d.app.session.tree(i);
        t.self_and_descendants(sf_gating::GateTree::ROOT).unwrap().into_iter().filter(|n| t.name(*n).is_ok_and(|x| x.starts_with(start))).count()
    };
    let keep = |d: &mut Desk, w: Work, more: &[(&str, Json)]| {
        d.app.run_sheet(w, more);
        d.settle();
        let a = &d.app.sheets.kept[&w].answer.as_ref().unwrap().out;
        assert!(!a.is_error, "{w:?}: {}", a.text);
    };
    let yes = || Json::Bool(true);

    d.app.open_sheet(Work::Sorter, 0, cd4.clone());
    d.good(Work::Sorter);
    assert_eq!(has(&d, 0, "HyFi-"), 0, "nothing is added before it is asked for");
    keep(&mut d, Work::Sorter, &[("apply", yes()), ("all_samples", yes())]);
    assert!(has(&d, 0, "HyFi-") > 0 && has(&d, 3, "HyFi-") > 0);
    d.undo();

    d.app.open_sheet(Work::Refine, 0, cd4.clone());
    d.good(Work::Refine);
    keep(&mut d, Work::Refine, &[("make_population", yes())]);
    assert_eq!((has(&d, 0, "DAFi"), has(&d, 3, "DAFi")), (1, 1));
    d.undo();

    d.app.open_sheet(Work::MoveEdges, 0, cd4.clone());
    d.good(Work::MoveEdges);
    keep(&mut d, Work::MoveEdges, &[("apply", yes())]);
    d.app.open_sheet(Work::Candidates, 0, path(&["T cells"]));
    let s = d.app.sheets.kept.get_mut(&Work::Candidates).unwrap();
    s.pops = vec![path(&["T cells"]), cd4.clone()];
    d.good(Work::Candidates);

    d.app.open_sheet(Work::NameCells, 0, path(&["T cells"]));
    d.app.sheets.kept.get_mut(&Work::NameCells).unwrap().rows = vec![["Helper".into(), String::new(), "CD4+ CD8-".into()], ["Killer".into(), String::new(), "CD4- CD8+".into()]];
    d.good(Work::NameCells);
    keep(&mut d, Work::NameCells, &[("make_populations", yes())]);
    assert!(has(&d, 2, "GMC: Helper") == 1 && has(&d, 2, "GMC: Killer") == 1);
    d.undo();

    d.app.open_sheet(Work::Trajectory, 0, path(&["T cells"]));
    let s = d.app.sheets.kept.get_mut(&Work::Trajectory).unwrap();
    for m in s.marks.iter_mut() {
        m.1 = m.0 == "PE-A" || m.0 == "APC-A";
    }
    s.on.insert("marker");
    s.chan = "PE-A".into();
    d.good(Work::Trajectory);
    keep(&mut d, Work::Trajectory, &[("create_populations", yes())]);
    assert_eq!(has(&d, 0, "Pseudotime"), 5);
}

#[test]
fn groups_of_samples_are_searched_and_matched() {
    let mut d = Desk::new(samples());
    d.app.open_sheet(Work::EveryPopulation, 0, vec![]);
    d.good(Work::EveryPopulation);
    d.app.open_sheet(Work::MarkerPaths, 0, path(&["T cells"]));
    d.good(Work::MarkerPaths);
    d.app.open_sheet(Work::MatchSamples, 0, path(&["T cells"]));
    d.good(Work::MatchSamples);
}

#[test]
fn a_formula_channel_is_made_shown_and_removed() {
    let mut d = Desk::new(samples());
    let id = d.app.open_tab(0, sf_gating::GateTree::ROOT).unwrap();
    d.app.open_sheet_here(Work::Formula);
    assert!(d.words().contains("Write a formula."));
    let s = d.app.sheets.kept.get_mut(&Work::Formula).unwrap();
    s.txt.insert("expr", "asinh([CD25], 150) - asinh([CD4], 150)".into());
    s.txt.insert("name", "CD25 over CD4".into());
    d.good(Work::Formula);
    assert!((0..4).all(|i| d.app.session.sample(i).channel_index("Fx-CD25 over CD4").is_some()));
    assert!(d.app.session.window(id).is_some());
    let log = d.app.journal.iter().map(|x| x.1.clone()).filter(|x| x.contains("Fx-")).collect::<Vec<_>>().join("\n");
    assert!(log.contains("Fx-CD25 over CD4") && !log.contains("Agent"), "{log}");
}

#[test]
fn tubes_of_a_bead_array_are_read_off_the_curve() {
    let mut app = App::new();
    let concs = [0.0, 0.0, 0.0, 10.0, 30.0, 100.0, 300.0, 1000.0, 3000.0, 10_000.0, 200.0];
    for (k, c) in concs.iter().enumerate() {
        let m = (10.0 + 5000.0 * c / (400.0 + c)) * [1.0, 1.02, 0.98][k % 3];
        let ev = (0..400).flat_map(|i| [if i % 2 == 0 { 50_000.0 } else { 1000.0 }, (m * (0.9 + 0.2 * (i / 2) as f64 / 199.0)) as f32]).collect();
        app.session.add_sample(LoadedSample::synthetic(&format!("tube{k}.fcs"), &["APC-A", "PE-A"], vec![262_144.0; 2], ev));
    }
    let o = app.run_tool("create_gate", &j(r#"{"sample":0,"parent":[],"name":"IL-2","type":"interval","x_channel":"APC-A","x_min":20000,"x_max":100000}"#));
    assert!(!o.is_error, "{}", o.text);
    app.run_tool("apply_to_samples", &j(r#"{"sample":0,"population":["IL-2"]}"#));
    let mut d = Desk::new(app);
    d.app.open_sheet(Work::Beads, 0, vec![]);
    let s = d.app.sheets.kept.get_mut(&Work::Beads).unwrap();
    s.chan = "PE-A".into();
    assert_eq!(s.pops, vec![path(&["IL-2"])], "the bead populations are ticked already");
    for (k, c) in concs.iter().enumerate().take(10) {
        s.tubes[k][0] = c.to_string();
    }
    s.tubes[10][1] = "10".into();
    let t = d.good(Work::Beads);
    assert!(t.contains("tube10") && d.app.bead_curves.len() == 1, "{t}");
    d.app.sheets.kept.get_mut(&Work::Beads).unwrap().tubes[4][0] = "thirty".into();
    assert!(d.words().contains("thirty is not a number"));
}

#[test]
fn spillover_from_tube_pairs_goes_into_the_editor_not_the_samples() {
    let mut app = App::new();
    for (k, pe) in [3000.0f32, 100.0].into_iter().enumerate() {
        let ev = (0..500).flat_map(|i| [pe + i as f32 * 0.1, 50.0 + 0.1 * pe + i as f32 * 0.01]).collect();
        app.session.add_sample(LoadedSample::synthetic(&format!("p{k}.fcs"), &["PE-A", "APC-A"], vec![262_144.0; 2], ev));
    }
    app.comp.matrix = Some(crate::sample::CompInfo::identity(vec!["PE-A".into(), "APC-A".into()]));
    let mut d = Desk::new(app);
    d.app.open_sheet(Work::Spill, 0, vec![]);
    d.app.sheets.kept.get_mut(&Work::Spill).unwrap().chan = "PE-A".into();
    let t = d.good(Work::Spill);
    assert!(t.contains("PE-A into APC-A = 10.00 %"), "{t}");
    let found = super::sheet_forms::spill_found(&t);
    d.app.spill_into_matrix(&found);
    assert!((d.app.comp.matrix.as_ref().unwrap().spill[1] - 0.1).abs() < 1e-3);
    assert!(d.app.session.sample(0).comp.is_none());
}

#[test]
fn a_certificate_is_saved_checked_and_earlier_steps_run_again() {
    let dir = std::env::temp_dir().join(format!("sf-sheets-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut d = Desk::new(samples());
    // the log of what was done, then the same steps on the same samples without gates
    let log = dir.join("log.md");
    let q = |p: &std::path::Path| Json::Str(p.display().to_string());
    let o = d.app.run_as_user("save_analysis_log", &Json::obj().with("path", q(&log)));
    assert!(!o.is_error, "{}", o.text);
    let mut again = Desk::new(ungated());
    again.app.open_sheet(Work::Replay, 0, vec![]);
    again.app.sheets.kept.get_mut(&Work::Replay).unwrap().txt.insert("path", log.display().to_string());
    let t = again.good(Work::Replay);
    assert!(t.contains("ran"), "{t}");
    assert!((0..4).all(|i| again.app.session.tree(i).find(&["T cells"]).is_some()), "{t}");

    // a certificate names files, so a made-up sample has none: the sheet passes the reason on
    d.app.open_sheet(Work::CheckCertificate, 0, vec![]);
    assert!(d.words().contains("Choose the certificate."));
    d.app.sheets.kept.get_mut(&Work::CheckCertificate).unwrap().txt.insert("path", log.display().to_string());
    assert!(d.press(Work::CheckCertificate).is_error);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cell_images_are_measured_sorted_and_searched_from_the_window() {
    use crate::imaging::fixture;
    let dir = std::env::temp_dir().join(format!("sf-sheet-img-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut app = App::new();
    app.session.add_sample(LoadedSample::from_fcs(&fixture::make(&dir, 40, 25, &[7])).unwrap());
    let o = app.run_as_user("link_images", &Json::obj().with("path", Json::Str(dir.join("images").display().to_string())));
    assert!(!o.is_error, "{}", o.text);
    let mut d = Desk::new(app);
    d.app.open_sheet(Work::ImageFeatures, 0, vec![]);
    d.good(Work::ImageFeatures);
    for (name, lo, hi) in [("Elongated", 0.6, 1.0), ("Round", 0.0, 0.6)] {
        let g = d.app.run_tool("create_gate", &j(&format!(r#"{{"parent":[],"name":"{name}","type":"interval","x_channel":"Img-Ch3-Eccentricity","x_min":{lo},"x_max":{hi}}}"#)));
        assert!(!g.is_error, "{}", g.text);
    }
    d.app.open_sheet(Work::TrainImages, 0, vec![]);
    assert_eq!(d.app.sheets.kept[&Work::TrainImages].pops.len(), 2, "the gated populations are ticked already");
    d.app.sheets.kept.get_mut(&Work::TrainImages).unwrap().txt.insert("name", "shape".into());
    d.good(Work::TrainImages);
    d.app.open_sheet(Work::ClassifyImages, 0, vec![]);
    d.good(Work::ClassifyImages);
    let n = d.app.session.tree(0).find(&["shape: Elongated"]).unwrap();
    assert!(d.app.session.count(0, n) >= 19);
    d.app.pick_event(0, 0);
    d.app.open_sheet(Work::SimilarCells, 0, vec![]);
    d.good(Work::SimilarCells);
    d.app.run_sheet(Work::SimilarCells, &[("population_name", Json::Str("Like it".into()))]);
    d.settle();
    assert!(d.app.session.tree(0).find(&["Like it"]).is_some());

    // a certificate of this work, and the same file checked against it
    let cert = dir.join("certificate.json");
    d.app.open_sheet(Work::Certificate, 0, vec![]);
    d.app.sheets.kept.get_mut(&Work::Certificate).unwrap().txt.insert("path", cert.display().to_string());
    d.app.run_sheet(Work::Certificate, &[]);
    d.settle();
    assert!(!d.app.sheets.kept[&Work::Certificate].answer.as_ref().unwrap().out.is_error && cert.is_file());
    d.app.open_sheet(Work::CheckCertificate, 0, vec![]);
    d.app.sheets.kept.get_mut(&Work::CheckCertificate).unwrap().txt.insert("path", cert.display().to_string());
    d.good(Work::CheckCertificate);

    // on the pictures themselves: the training runs beside the window and its report comes back to the sheet
    d.app.open_sheet(Work::TrainImages, 0, vec![]);
    let s = d.app.sheets.kept.get_mut(&Work::TrainImages).unwrap();
    s.txt.insert("name", "eyes".into());
    s.on.insert("deep");
    s.num.insert("epochs", 1.0);
    d.good(Work::TrainImages);
    assert!(d.app.session.images.deep_models.contains_key("eyes"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_sorted_plate_and_a_virtual_fmo_open_from_their_places() {
    let mut app = samples();
    app.session.spread = Some(crate::session::Spread { detectors: vec!["FITC-A".into(), "PE-A".into()], values: vec![0.0, 1.5, 0.2, 0.0], source: "the single stains".into() });
    let ev = (0..20).flat_map(|i| [1000.0 + i as f32, 100.0 * i as f32]).collect();
    let mut sorted = LoadedSample::synthetic("sort plate1.fcs", &["FSC-A", "PE-A"], vec![262_144.0; 2], ev);
    let locs: Vec<String> = (0..12).map(|c| format!("0,{c}")).chain(["1,0".to_string(), "1,1".to_string()]).collect();
    sorted.keywords.insert("INDEX SORTING LOCATIONS".into(), locs.join(";"));
    sorted.keywords.insert("INDEX SORTING DEVICE TYPE".into(), "96 Well - U bottom".into());
    app.session.add_sample(sorted);
    let mut d = Desk::new(app);
    d.app.open_sheet(Work::VirtualFmo, 0, path(&["T cells"]));
    d.app.sheets.kept.get_mut(&Work::VirtualFmo).unwrap().chan = "PE-A".into();
    d.good(Work::VirtualFmo);
    d.app.open_sheet(Work::Wells, 4, vec![]);
    d.good(Work::Wells);
    assert!(d.app.sheets.kept[&Work::Wells].answer.as_ref().unwrap().tex.is_some(), "the plate is drawn");
    // turned and counted from 1 by hand: the window can say what an agent can
    let s = d.app.sheets.kept.get_mut(&Work::Wells).unwrap();
    s.txt.insert("order", "column_row".into());
    let t = d.good(Work::Wells);
    assert!(t.contains("\nA2\t12\t"), "{t}");
    // a file whose channel holds the well number
    let mut slot = LoadedSample::synthetic("slots.fcs", &["FSC-A", "Slot"], vec![262_144.0; 2], vec![5.0, 1.0, 6.0, 13.0, 7.0, 0.0]);
    slot.keywords.insert("$CYT".into(), "other".into());
    d.app.session.add_sample(slot);
    let mut d = Desk::new(d.app);
    d.app.open_sheet(Work::Wells, 5, vec![]);
    let s = d.app.sheets.kept.get_mut(&Work::Wells).unwrap();
    assert!(s.t("order").is_empty(), "another file starts from what it says itself");
    s.txt.insert("where", "one".into());
    s.txt.insert("well_parameter", "Slot".into());
    let t = d.good(Work::Wells);
    assert!(t.contains("\nA1\t0\t") && t.contains("\nB1\t1\t") && t.contains("Compare a few wells"), "{t}");
    assert!(d.words().contains("The sorter's own record") || d.words().contains("A channel with the well number"));
}

/// Real index-sorted files (public; kept beside the test assets, not in the repository): the wells the window shows
/// against the sorter's keywords and the published well tables.
#[test]
fn real_index_sorted_files_give_their_wells() {
    let Ok(base) = std::env::var("STREAMFLOW_TEST_ASSETS") else { return };
    let dir = std::path::Path::new(&base).parent().unwrap().join("index-sort-files");
    if !dir.is_dir() {
        return;
    }
    let mut app = App::new();
    let aria = [("E18_02", 90), ("E18_03", 90), ("E18_04", 59), ("E18_C1", 90)];
    let plates = [("Plate1_96w", 93, 8), ("Plate2_384w", 420, 16)];
    for (f, _) in aria {
        app.session.load_fcs(&dir.join("scifer").join(format!("{f}.fcs"))).unwrap();
    }
    for (f, ..) in plates {
        app.session.load_fcs(&dir.join("astrios").join(format!("{f}.fcs"))).unwrap();
    }
    let mut d = Desk::new(app);
    // (well, event) rows of the answer
    let rows = |o: &crate::assist::ToolOutput| -> Vec<(String, usize)> {
        o.data.as_ref().unwrap().get("wells").and_then(Json::as_arr).unwrap().iter().flat_map(|w| {
            let name = w.get("well").and_then(Json::as_str).unwrap().to_string();
            w.get("events").and_then(Json::as_arr).unwrap().iter().map(move |e| (name.clone(), e.get("event").and_then(Json::as_f64).unwrap() as usize)).collect::<Vec<_>>()
        }).collect()
    };
    for (si, (f, n)) in aria.iter().enumerate() {
        d.app.open_sheet(Work::Wells, si, vec![]);
        d.app.sheets.kept.get_mut(&Work::Wells).unwrap().sample = si;
        let o = d.press(Work::Wells);
        assert!(!o.is_error && !o.text.contains("Note:") && !o.text.contains("Compare a few"), "{f}: {}", o.text);
        let got = rows(&o);
        assert_eq!(got.len(), *n, "{f}");
        // the sorter's list, read here on its own: event i went to the i-th "row,column", from 0
        let kw = &d.app.session.sample(si).keywords;
        let list: String = (1..=9).filter_map(|i| kw.get(&format!("INDEX SORTING LOCATIONS_{i}"))).map(|s| s.as_str()).collect();
        for (e, t) in list.split(';').filter(|t| !t.trim().is_empty()).enumerate() {
            let (r, c) = t.split_once(',').unwrap();
            let well = format!("{}{}", (b'A' + r.trim().parse::<u8>().unwrap()) as char, c.trim().parse::<usize>().unwrap() + 1);
            assert!(got.contains(&(well.clone(), e)), "{f}: event {e} should be in {well}");
        }
    }
    if let Some(dir) = std::env::var_os("SF_SHEETS") {
        std::fs::write(std::path::Path::new(&dir).join("Wells-aria.png"), d.app.sheets.kept[&Work::Wells].answer.as_ref().unwrap().out.png.as_ref().unwrap()).unwrap();
    }
    for (i, (f, n, nrows)) in plates.iter().enumerate() {
        let si = 4 + i;
        d.app.open_sheet(Work::Wells, si, vec![]);
        d.app.sheets.kept.get_mut(&Work::Wells).unwrap().sample = si;
        let o = d.press(Work::Wells);
        assert!(!o.is_error, "{f}: {}", o.text);
        assert_eq!(o.data.as_ref().unwrap().get("rows").and_then(Json::as_f64), Some(*nrows as f64));
        // well, time and first signal of every published row; their times above 2^31 wrapped round when written
        let sm = d.app.session.sample(si);
        let nc = sm.channels.len();
        let mut got: Vec<(String, f64, f64)> = rows(&o).into_iter().map(|(w, e)| (w, sm.events[e * nc] as f64, sm.events[e * nc + 2] as f64)).collect();
        assert_eq!(got.len(), *n, "{f}");
        let table = std::fs::read_to_string(dir.join("astrios").join(format!("{f}_index.csv"))).unwrap();
        for l in table.lines().skip(1).filter(|l| !l.trim().is_empty()) {
            let c: Vec<&str> = l.split(',').collect();
            let (w, t, v) = (c[0].replace(' ', ""), c[1].parse::<f64>().unwrap(), c[3].parse::<f64>().unwrap());
            let near = |a: f64, b: f64| (a - b).abs() <= 1.0 + b.abs() * 1e-6;
            // the app shows seconds: ticks of $TIMESTEP = 10 ns
            let time = |s: f64, ticks: f64| (s - ticks * 1e-8).abs() <= 1e-7 + ticks * 1e-14;
            let k = got.iter().position(|g| g.0 == w && (time(g.1, t) || time(g.1, t + 2147483649.0)) && near(g.2, v));
            got.swap_remove(k.unwrap_or_else(|| panic!("{f}: no cell in {w} at {t}")));
        }
        assert!(got.is_empty(), "{f}: {} cells not in the table", got.len());
    }
}

#[test]
fn clusters_are_read_as_phenotypes() {
    let mut app = samples();
    app.ai.headless = true;
    for (t, a) in [("run_clustering", r#"{"population":["T cells"],"markers":["CD3","CD4","CD25","CD8"],"k":4}"#), ("wait_for_job", "{}")] {
        let o = app.run_tool(t, &j(a));
        assert!(!o.is_error, "{t}: {}", o.text);
    }
    app.ai.headless = false;
    let mut d = Desk::new(app);
    d.app.open_sheet(Work::ClusterTree, 0, vec![]);
    let s = d.app.sheets.kept.get_mut(&Work::ClusterTree).unwrap();
    s.rows = vec![["Helper".into(), String::new(), "CD4+".into()], ["Active".into(), "Helper".into(), "CD25+".into()]];
    s.on.insert("groups");
    assert!(d.good(Work::ClusterTree).contains("Active"));
}

#[test]
fn a_table_with_several_columns_asks_which_make_groups() {
    let mut app = ungated();
    let p = std::env::temp_dir().join(format!("sf-groups2-{}.csv", std::process::id()));
    std::fs::write(&p, "file,arm,day\nrest0.fcs,rest,1\nrest1.fcs,rest,2\nstim2.fcs,stim,1\nstim3.fcs,stim,2\n").unwrap();
    app.groups_from_table(&p);
    assert!(app.session.groups.is_empty(), "nothing is made before the columns are chosen");
    let cols: Vec<String> = app.dlg.mgr.table.clone().unwrap().1.into_iter().map(|c| c.0).collect();
    assert_eq!(cols, ["arm", "day"]);
    app.groups_from_columns(&p, Some(vec!["day".into()]));
    let _ = std::fs::remove_file(&p);
    assert_eq!(app.session.groups.iter().map(|g| g.name.clone()).collect::<Vec<_>>(), ["1", "2"], "{}", app.status);
}

#[test]
fn a_sample_can_be_taken_out_and_the_others_keep_everything() {
    let mut app = samples();
    let names: Vec<String> = app.session.samples().iter().map(|s| s.name.clone()).collect();
    app.run_tool("create_sample_group", &j(r#"{"name":"pair","samples":[0,2]}"#));
    let before: Vec<Vec<usize>> = (0..names.len()).map(|s| app.session.evaluation(s).unwrap().counts.clone()).collect();
    let n = app.session.tree(1).children(sf_gating::GateTree::ROOT).unwrap()[0];
    app.session.open_population(1, n).unwrap();
    app.file.path = Some("C:/work/run.sfw".into());
    let said = app.take_out(0).unwrap();
    assert!(said.contains(&names[0]) && said.contains(&format!("{} sample", names.len() - 1)), "{said}");
    assert_eq!(app.session.samples().iter().map(|s| s.name.clone()).collect::<Vec<_>>(), names[1..]);
    for s in 0..names.len() - 1 {
        assert_eq!(app.session.evaluation(s).unwrap().counts, before[s + 1], "{}", names[s + 1]);
    }
    assert_eq!(app.session.member_indices("pair"), [1], "the third sample is the second now");
    assert_eq!(app.session.windows.iter().map(|w| w.sample).collect::<Vec<_>>(), [0], "its graph is still open");
    assert_eq!(app.file.path.as_deref(), Some(std::path::Path::new("C:/work/run.sfw")));
    let doc = app.workspace_content().write();
    let at = doc.find(&format!("\"{}\"", names[0]));
    assert!(at.is_none(), "still saved: …{}…", &doc[at.unwrap().saturating_sub(120)..][..200]);
    assert!(app.take_out(99).is_err());
}

#[test]
fn undo_reaches_the_last_gating_step_from_any_screen() {
    let mut app = samples();
    let pops = |a: &App, s: usize| a.session.tree(s).self_and_descendants(sf_gating::GateTree::ROOT).unwrap().len();
    app.set_module(crate::ui::Module::Statistics);
    let (a, b) = (pops(&app, 0), pops(&app, 1));
    let g = sf_gating::Gate::new(sf_gating::GateKind::Interval, &app.session.sample(0).channels[0].clone(), None, vec![0.0, 1.0], vec![]).unwrap();
    app.session.paste_gate(0, 0, g.clone(), "One").unwrap();
    app.session.paste_gate(1, 0, g, "Two").unwrap();
    assert_eq!(app.undo_sample(false), Some(1), "the newest step first");
    app.do_undo(1);
    assert_eq!((pops(&app, 0), pops(&app, 1), app.undo_sample(false)), (a + 1, b, Some(0)));
    app.do_undo(0);
    assert_eq!((pops(&app, 0), app.undo_sample(true)), (a, Some(0)), "and done again in the order they were made");
    app.set_module(crate::ui::Module::PanelDesigner);
    assert_eq!(app.undo_sample(false), None, "the panel has nothing to do with the gates");
}

#[test]
fn groups_come_from_a_table_and_bead_values_become_a_channel() {
    let mut app = ungated();
    let p = std::env::temp_dir().join(format!("sf-groups-{}.csv", std::process::id()));
    std::fs::write(&p, "file,arm\nrest0.fcs,rest\nrest1.fcs,rest\nstim2.fcs,stim\nstim3.fcs,stim\n").unwrap();
    app.groups_from_table(&p);
    let _ = std::fs::remove_file(&p);
    assert_eq!(app.session.groups.len(), 2, "{}", app.status);
    assert!(!app.status.contains("agent"), "{}", app.status);
    let o = app.run_as_user("create_formula_channel", &j(r#"{"name":"MEF PE-A","expression":"10^0.301029995 * [PE-A]^1.0"}"#));
    assert!(!o.is_error, "{}", o.text);
    let s = app.session.sample(0);
    let (a, b) = (s.channel_index("PE-A").unwrap(), s.channel_index("Fx-MEF PE-A").unwrap());
    let row = (0..s.n_events).find(|&i| s.events[i * s.channels.len() + a] > 100.0).unwrap() * s.channels.len();
    assert!((s.events[row + b] / s.events[row + a] - 2.0).abs() < 1e-3);
}

/// Every sheet has a button or a menu line somewhere in the window.
#[test]
fn every_sheet_can_be_reached_from_a_screen_or_a_menu() {
    use super::Module;
    let mut d = Desk::new(samples());
    let dir = std::env::var_os("SF_SHEETS").map(std::path::PathBuf::from);
    let mut seen = String::new();
    // tall enough that nothing is scrolled out of sight
    d.tall = 2400.0;
    for m in [Module::Compensation, Module::Clustering, Module::Assays, Module::StatsComparison, Module::CrossSample, Module::AnalysisLog, Module::Spectral, Module::Qc] {
        d.app.set_module(m);
        // the clusters' own panel is folded until it is wanted
        d.app.set_dock(super::docks::Side::Right, true);
        seen += &d.words();
    }
    d.tall = 900.0;
    d.app.set_module(crate::ui::Module::Workstation);
    d.app.open_tab(0, sf_gating::GateTree::ROOT).unwrap();
    d.frame();
    let click = |d: &mut Desk, at: Pos2| {
        for down in [true, false] {
            d.t += 0.05;
            let events = vec![egui::Event::PointerMoved(at), egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: down, modifiers: Default::default() }];
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1440.0, 900.0))), time: Some(d.t), events, ..Default::default() };
            let app = &mut d.app;
            let o = d.ctx.run(input, |c| app.show(c));
            d.snap.update(&o.textures_delta);
        }
    };
    for menu in ["Plot", "Samples"] {
        let o = d.frame();
        let at = o.shapes.iter().find_map(|s| if let egui::Shape::Text(t) = &s.shape { (t.galley.text() == menu && t.pos.y < 30.0).then(|| t.pos + egui::vec2(6.0, 6.0)) } else { None }).unwrap();
        click(&mut d, at);
        seen += &d.words();
        if let Some(p) = &dir {
            d.picture(p, &format!("menu-{menu}"));
        }
        click(&mut d, at);
    }
    for t in ["Spillover without single stains", "Are the single stains good references", "Cluster phenotype tree", "Name cells from a marker table", "Order cells along a change", "Bead array", "How many events to record", "Test every population", "Which marker combination separates the groups", "Match cell groups across samples", "Certificate…", "Check a certificate…", "Run earlier work again…", "New channel from a formula…", "Cells on the edge of the plot…", "Scales for new workspaces…", "What each channel is…"] {
        assert!(seen.contains(t), "no way to {t}");
    }
}

/// Every option of every command behind a sheet has a control in it: a field, a button under the answer, a line in
/// "More settings", or the other place named in `OTHERWISE`.
#[test]
fn every_option_of_a_sheets_command_can_be_set_in_the_window() {
    use super::sheet_more::{more_of, OTHERWISE};
    let forms = include_str!("sheet_forms.rs").replace("\r\n", "\n");
    let mut missing = Vec::new();
    for w in Work::ALL {
        let tool = w.about().tool;
        // the arms of this sheet in the source of the forms
        let name = format!("Work::{w:?}");
        let mut arms = String::new();
        let mut inside = false;
        for l in forms.lines() {
            if l.starts_with("            Work::") || l.starts_with("            _ =>") || l == "        }" || l == "        })" {
                inside = l.split(" =>").next().unwrap().split('|').any(|p| p.trim() == name);
            }
            if inside {
                arms.push_str(l);
            }
        }
        let more: Vec<&str> = [false, true].iter().flat_map(|&d| more_of(w, d)).map(|m| m.key).collect();
        for k in crate::assist::tools::options(tool) {
            if !arms.contains(&format!("\"{k}\"")) && !more.contains(&k.as_str()) && !OTHERWISE.iter().any(|o| o.0 == tool && o.1 == k) {
                missing.push(format!("{tool}: {k}"));
            }
        }
        for k in more {
            assert!(crate::assist::tools::options(tool).iter().any(|o| o == k), "{tool} has no option {k}");
        }
    }
    assert!(missing.is_empty(), "only an agent can set {missing:#?}");
}

#[test]
fn more_settings_reach_the_command_and_only_when_changed() {
    let mut d = Desk::new(samples());
    d.app.open_sheet(Work::Together, 0, path(&["T cells"]));
    let input = |d: &Desk, w: Work| d.app.sheet_input(w, &d.app.sheets.kept[&w]);
    d.frame();
    let plain = input(&d, Work::Together).unwrap();
    assert!(plain.get("thresholds").is_none() && plain.get("min_events").is_none(), "nothing is sent that was not changed");
    let chan = plain.get("markers").and_then(Json::as_arr).unwrap()[0].as_str().unwrap().to_string();
    let s = d.app.sheets.kept.get_mut(&Work::Together).unwrap();
    s.on.insert("more open");
    s.extra.insert("min_events", Json::num(3.0));
    s.extra.insert("thresholds", Json::Null);
    s.extra_rows.insert("thresholds", vec![(String::new(), String::new(), 0.0)]);
    assert!(input(&d, Work::Together).unwrap_err().contains("Positive from"), "an open row is asked for");
    d.app.sheets.kept.get_mut(&Work::Together).unwrap().extra_rows.insert("thresholds", vec![(chan.clone(), String::new(), 250.0)]);
    let o = input(&d, Work::Together).unwrap();
    assert_eq!(o.get("thresholds").and_then(|t| t.get(&chan)).and_then(Json::as_f64), Some(250.0));
    assert_eq!(o.get("min_events").and_then(Json::as_f64), Some(3.0));
    // the section opens on a fresh window, says what was changed, and the command takes it
    d.ctx = egui::Context::default();
    d.ctx.set_pixels_per_point(1.0);
    d.snap = Default::default();
    let t = d.good(Work::Together);
    assert!(t.contains("250"), "{t}");
    let seen = d.words();
    assert!(seen.contains("More settings (2 changed)") && seen.contains("Report from"), "{seen}");
}

/// Every setting is on screen once its section is opened.
fn more_drawn(part: usize, of: usize) {
    use super::sheet_more::more_of;
    let mut d = Desk::new(samples());
    d.tall = 2400.0;
    for w in Work::ALL.into_iter().skip(part).step_by(of) {
        d.app.open_sheet(w, 0, path(&["T cells"]));
        for deep in [false, true] {
            let list = more_of(w, deep);
            if list.is_empty() || (deep && w != Work::TrainImages) {
                continue;
            }
            let s = d.app.sheets.kept.get_mut(&w).unwrap();
            s.on.insert("more open");
            if deep {
                s.on.insert("deep");
            }
            let seen = d.words();
            for m in list {
                assert!(seen.contains(m.label), "{w:?}: {} is not drawn", m.label);
            }
            if let Some(p) = std::env::var_os("SF_SHEETS") {
                d.picture(&std::path::PathBuf::from(p), &format!("more-{w:?}{}", if deep { "-deep" } else { "" }));
            }
        }
    }
}

/// Every command an agent has: a window with every option, or the place in the app where it is done.
#[test]
fn every_command_and_every_option_has_its_place_in_the_window() {
    use super::sheet_full::{ELSEWHERE, FULL};
    use super::sheet_more::OTHERWISE;
    let mut missing = Vec::new();
    for f in FULL {
        let rows: Vec<&str> = (f.rows)().iter().map(|m| m.key).chain(f.then.iter().map(|t| t.1)).collect();
        let takes = crate::assist::tools::options(f.tool);
        for k in &takes {
            if k != "overwrite" && !rows.contains(&k.as_str()) && !OTHERWISE.iter().any(|o| o.0 == f.tool && o.1 == k) {
                missing.push(format!("{}: {k}", f.tool));
            }
        }
        for k in rows.iter().chain(f.need) {
            assert!(takes.iter().any(|o| o == k), "{} has no option {k}", f.tool);
        }
        assert!(FULL.iter().filter(|g| g.tool == f.tool).count() == 1 && !f.why.contains('_'), "{}", f.tool);
    }
    for t in crate::assist::tools::names() {
        let sheet = Work::ALL.iter().any(|w| w.about().tool == t) || FULL.iter().any(|f| f.tool == t);
        if !sheet && !ELSEWHERE.iter().any(|e| e.0 == t) {
            missing.push(t);
        }
    }
    assert!(missing.is_empty(), "only an agent can reach {missing:#?}");
    // the places named for the others are places: every step of a path is written somewhere in the window
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/ui");
    let source: String = std::fs::read_dir(dir).unwrap().filter_map(|e| Some(e.ok()?.path())).filter(|p| p.extension().is_some_and(|x| x == "rs") && !p.ends_with("sheet_full.rs") && !p.to_string_lossy().contains("tests")).map(|p| std::fs::read_to_string(p).unwrap()).collect();
    let names = crate::assist::tools::names();
    for (tool, place) in ELSEWHERE {
        assert!(names.iter().any(|n| n == tool), "{tool} is no command");
        assert!(!place.contains("F2"), "{tool}");
        if place.contains('▸') {
            for step in place.split(['▸', ';']).map(str::trim).filter(|s| !s.starts_with("a population's") && !s.starts_with('%')) {
                assert!(source.contains(step), "{tool}: nothing in the window is called '{step}'");
            }
        }
    }
}

/// Two groups that alphabetical order would turn round, facts about the samples, and a few cells in each window.
fn told() -> App {
    let mut a = samples();
    let n = a.session.samples().len();
    let put = |a: &mut App, c: &str, v: &dyn Fn(usize) -> String| {
        let m = (0..n).map(|i| (a.session.sample(i).name.clone(), v(i))).collect();
        a.session.about.push((c.to_string(), m));
    };
    put(&mut a, "donor", &|i| format!("{}", i % 2 + 1));
    put(&mut a, "day", &|i| format!("{}", i / 2 * 7));
    put(&mut a, "dose", &|i| format!("{}", [0.0, 1.0, 10.0, 100.0][i % 4]));
    put(&mut a, "state", &|i| if i < n / 2 { "rested".into() } else { "active".into() });
    a
}

#[test]
fn what_is_written_about_the_samples_reaches_the_commands() {
    let mut d = Desk::new(told());
    let w = Work::full("check_robustness").unwrap();
    d.app.open_sheet(w, 0, path(&["T cells"]));
    d.frame();
    let set = |d: &mut Desk, w: Work, k: &'static str, v: &str| {
        d.app.sheets.kept.get_mut(&w).unwrap().extra.insert(k, j(v));
    };
    set(&mut d, w, "groups", r#"{"by":"state","on":["rested","active"]}"#);
    set(&mut d, w, "subjects", r#"{"column":"donor"}"#);
    let i = d.app.sheet_input(w, &d.app.sheets.kept[&w]).unwrap();
    let g = i.get("groups").and_then(Json::as_arr).unwrap();
    assert_eq!(g[0].get("name").and_then(Json::as_str), Some("rested"), "the first one ticked stays the reference");
    assert_eq!(i.get("subjects").and_then(|s| s.get("1")).and_then(Json::as_str), Some("2"), "a donor's number is a name");
    // and the command keeps that order
    assert_eq!(d.app.parse_groups(&i, 2).unwrap()[0].0, "rested");
    // doses are numbers, visits need both columns
    let w = Work::full("fit_dose_response").unwrap();
    d.app.open_sheet(w, 0, path(&["T cells"]));
    set(&mut d, w, "doses", r#"{"column":"dose"}"#);
    let i = d.app.sheet_input(w, &d.app.sheets.kept[&w]).unwrap();
    assert_eq!(i.get("doses").and_then(|s| s.get("2")).and_then(Json::as_f64), Some(10.0));
    set(&mut d, w, "doses", r#"{"column":"state"}"#);
    assert!(d.app.sheet_input(w, &d.app.sheets.kept[&w]).unwrap_err().contains("numbers"));
    // the table is kept with the workspace, draws, and can be filled from a file
    let doc = d.app.session.to_workspace_json();
    let mut back = samples();
    back.session.apply_workspace_json(&doc).unwrap();
    assert_eq!(back.session.about, d.app.session.about);
    d.app.sheets.open = None;
    d.app.about.open = true;
    let seen = d.words();
    assert!(seen.contains("About the samples") && seen.contains("From the file names"), "{seen}");
    if let Some(p) = std::env::var_os("SF_SHEETS") {
        d.picture(&std::path::PathBuf::from(p), "about");
    }
    let name = back.session.sample(1).name.clone();
    assert!(back.facts_from_table(&format!("file,age\n{name},34\nother.fcs,2\n")).unwrap().contains("1 of"));
    assert_eq!(back.fact(1, "age").as_deref(), Some("34"));
}

/// Every full window opens with its own fields on screen, all of them once the section is opened, and those that need
/// nothing more give an answer without a command's name in it.
fn full_drawn(part: usize, of: usize) {
    use super::sheet_full::FULL;
    let mut d = Desk::new(told());
    d.tall = 2400.0;
    for (i, f) in FULL.iter().enumerate().skip(part).step_by(of) {
        let w = Work::Full(i);
        d.app.open_sheet(w, 0, path(&["T cells"]));
        d.app.sheets.kept.get_mut(&w).unwrap().on.insert("more open");
        let seen = d.words();
        assert!(seen.contains(f.title), "{}", f.tool);
        let mut left: Vec<&str> = (f.rows)().iter().map(|m| m.label).filter(|l| !seen.contains(l)).collect();
        if let Some(k) = super::sheet_full::decides(f.tool) {
            // the others come with the choice they belong to
            let picks = (f.rows)().into_iter().find(|m| m.key == k).map(|m| if let super::sheet_more::Kind::Pick(p) = m.kind { p } else { &[] }).unwrap();
            for p in picks {
                d.app.sheets.kept.get_mut(&w).unwrap().extra.insert(k, Json::Str(p.0.into()));
                let seen = d.words();
                left.retain(|l| !seen.contains(l));
            }
            d.app.sheets.kept.get_mut(&w).unwrap().extra.remove(k);
            d.frame();
        }
        assert!(left.is_empty(), "{}: {left:?} not drawn", f.tool);
        if let Some(p) = std::env::var_os("SF_SHEETS") {
            d.picture(&std::path::PathBuf::from(p), &format!("full-{}", f.tool));
        }
        // what is still needed is said in the window's words
        if let Err(e) = d.app.sheet_input(w, &d.app.sheets.kept[&w]) {
            assert!(e.starts_with("Choose \""), "{}: {e}", f.tool);
        }
    }
}

#[test]
fn the_full_windows_give_their_answers() {
    let mut d = Desk::new(told());
    let chan = super::discover_view::default_features(d.app.session.sample(0))[0].clone();
    let c = chan.as_str();
    let groups = r#"{"by":"state","on":["rested","active"]}"#;
    let runs: Vec<(&str, Vec<(&'static str, String)>)> = vec![
        ("compare_groups", vec![("groups", groups.into()), ("test", "\"parametric\"".into()), ("subjects", r#"{"column":"donor"}"#.into())]),
        ("compare_samples", vec![]),
        ("check_batches", vec![("batches", r#"{"by":"day","on":["0","7"]}"#.into())]),
        ("run_longitudinal", vec![("timepoints", r#"{"subject":"donor","time":"day"}"#.into())]),
        ("channel_summary", vec![("channels", format!("[\"{c}\"]"))]),
        ("population_stats", vec![("populations", r#"[["T cells"]]"#.into()), ("metrics", r#"["count","median"]"#.into()), ("channels", format!("[\"{c}\"]"))]),
        ("create_gate", vec![("type", "\"interval\"".into()), ("x_channel", format!("\"{c}\"")), ("x_min", "\"100\"".into()), ("x_max", "\"5000\"".into()), ("name", "\"by numbers\"".into())]),
        ("create_boolean", vec![("expression", "\"not CD4+\"".into())]),
        ("suggest_transform", vec![]),
        ("run_qc", vec![("kinetic", "true".into()), ("method", "\"streamflow\"".into())]),
        ("run_clustering", vec![("method", "\"kmeans\"".into()), ("k", "\"3\"".into()), ("events_per_sample", "300".into())]),
        ("differential_state", vec![("groups", groups.into()), ("covariates", r#"["donor"]"#.into()), ("markers", format!("[\"{c}\"]"))]),
        ("gate_from_cluster", vec![("cluster", "1".into())]),
        ("describe_clusters", vec![]),
    ];
    for (tool, set) in runs {
        let w = Work::full(tool).unwrap();
        d.app.open_sheet(w, 0, path(&["T cells"]));
        let s = d.app.sheets.kept.get_mut(&w).unwrap();
        for (k, v) in set {
            s.extra.insert(k, j(&v));
        }
        let t = d.good(w);
        println!("== {tool}\n{t}\n");
        match tool {
            "run_clustering" => assert!(!d.app.sheets.kept[&w].on.contains("job") && t.contains("Cluster"), "{t}"),
            "create_gate" => assert!(d.app.session.tree(0).find(&["T cells", "by numbers"]).is_some()),
            _ => {}
        }
    }
}

#[test]
fn every_more_setting_is_drawn_open_1() {
    more_drawn(0, 3);
}

#[test]
fn every_more_setting_is_drawn_open_2() {
    more_drawn(1, 3);
}

#[test]
fn every_more_setting_is_drawn_open_3() {
    more_drawn(2, 3);
}

#[test]
fn every_full_window_opens_and_shows_every_setting_1() {
    full_drawn(0, 4);
}

#[test]
fn every_full_window_opens_and_shows_every_setting_2() {
    full_drawn(1, 4);
}

#[test]
fn every_full_window_opens_and_shows_every_setting_3() {
    full_drawn(2, 4);
}

#[test]
fn every_full_window_opens_and_shows_every_setting_4() {
    full_drawn(3, 4);
}

// ---- what a number does, under its field (tells.rs) -----------------------------------------------------------

/// Four tubes with a negative and a positive half in CD3 and CD4; the third has only 400 cells, the last is the FMO CD4.
fn tubes_told() -> Desk {
    let mut app = App::new();
    app.set_headless();
    for (k, (name, n)) in [("a.fcs", 4000), ("b.fcs", 3000), ("c.fcs", 400), ("FMO CD4.fcs", 3000)].iter().enumerate() {
        let mut rng = Rng::new(90 + k as u64);
        let mut two = |i: usize, off: bool| if i % 2 == 0 || off { (rng.next_f64() * 400.0 - 200.0) as f32 } else { (8000.0 + rng.next_f64() * 9000.0) as f32 };
        let events = (0..*n).flat_map(|i| [i as f32, 60_000.0 + (i % 977) as f32 * 40.0, two(i, false), two(i / 2, k == 3)]).collect();
        app.session.add_sample(LoadedSample::synthetic(name, &["Time", "FSC-A", "CD3-A", "CD4-A"], vec![262_144.0; 4], events));
    }
    Desk::new(app)
}

fn said_under(d: &mut Desk, w: Work, set: &[(&'static str, Json)]) -> String {
    d.tall = 2400.0;
    let s = d.app.sheets.kept.get_mut(&w).unwrap();
    s.on.insert("more open");
    for (k, v) in set {
        s.extra.insert(k, v.clone());
    }
    for _ in 0..12 {
        d.frame();
    }
    d.words().replace('\n', " ")
}

#[test]
fn the_count_under_a_gate_is_the_gate_the_button_makes() {
    let mut d = tubes_told();
    for c in ["CD3-A", "CD4-A"] {
        d.app.session.set_marker(c, Some(c.trim_end_matches("-A")));
    }
    let w = Work::full("create_gate").unwrap();
    d.app.open_sheet(w, 0, vec![]);
    let t = |s: &str| Json::Str(s.into());
    let said = said_under(&mut d, w, &[("type", t("rectangle")), ("name", t("Both")), ("x_channel", t("CD3-A")), ("y_channel", t("CD4-A")), ("x_min", t("9000")), ("x_max", t("15000")), ("y_min", t("8500")), ("y_max", t("16000"))]);
    let out = d.press(w);
    assert!(!out.is_error, "{}", out.text);
    let n = d.app.session.tree(0).find(&["Both"]).unwrap();
    let k = d.app.session.count(0, n);
    assert!(k > 100, "{k}");
    assert!(said.contains(&format!("The gate so far: {k} cells, {}% of all events.", super::tells::pct(k as f64 / 40.0))), "{k}: {said}");
    assert!(said.contains("In its control tubes: 0 in FMO CD4"), "{said}");
    // one edge alone: the cells above it, as statistics count them
    let above = d.app.session.population_values(0, sf_gating::GateTree::ROOT, "CD4-A").unwrap().iter().filter(|v| **v >= 8500.0).count();
    let below = d.app.session.population_values(0, sf_gating::GateTree::ROOT, "CD4-A").unwrap().iter().filter(|v| **v < 16_000.0).count();
    assert!(said.contains(&format!("{} of 4,000 cells below", super::shell::thousands(below))), "{below}: {said}");
    assert!(said.contains(&format!("{} of 4,000 cells above", super::shell::thousands(above))), "{above}: {said}");
}

#[test]
fn a_window_says_what_the_samples_can_give() {
    let mut d = tubes_told();
    let map = Work::full("run_dim_reduction").unwrap();
    d.app.open_sheet(map, 0, vec![]);
    let said = said_under(&mut d, map, &[("events_per_sample", Json::num(1000.0))]);
    // the FMO tube is not ticked for a map: it is not counted here either, and the command takes what is said
    assert!(said.contains("2,400 cells in all.") && said.contains("1 of 3 samples have fewer: c (400)."), "{said}");

    // two groups of three: the exact test cannot go below 0.1
    let mut d = tubes_told();
    for k in 0..2 {
        d.app.session.add_sample(LoadedSample::synthetic(&format!("x{k}.fcs"), &["Time", "FSC-A", "CD3-A", "CD4-A"], vec![262_144.0; 4], vec![1.0; 400]));
    }
    d.app.run_tool("create_sample_group", &j(r#"{"name":"rested","samples":[0,1,2]}"#));
    d.app.run_tool("create_sample_group", &j(r#"{"name":"active","samples":[3,4,5]}"#));
    let w = Work::full("compare_groups").unwrap();
    d.app.open_sheet(w, 0, vec![]);
    let said = said_under(&mut d, w, &[("groups", j(r#"{"by":"","on":["rested","active"]}"#))]);
    let few = "a test by ranks cannot go below p";
    assert!(said.contains(&format!("With 3 against 3 samples {few} = 0.1 (unless values are equal): too few samples for 0.05.")), "{said}");
    let said = said_under(&mut d, w, &[("test", Json::Str("parametric".into()))]);
    assert!(!said.contains(few), "{said}");
    let w = Work::full("compare_composition").unwrap();
    d.app.open_sheet(w, 0, vec![]);
    let said = said_under(&mut d, w, &[("groups", j(r#"{"by":"","on":["rested","active"]}"#))]);
    assert!(said.contains("can be split in only 10 different ways: p stays near 0.1 or above"), "{said}");
}

#[test]
fn doses_an_event_and_the_sample_list_say_what_is_there() {
    let mut d = Desk::new(told());
    let w = Work::full("fit_dose_response").unwrap();
    d.app.open_sheet(w, 0, path(&["T cells"]));
    let said = said_under(&mut d, w, &[("doses", j(r#"{"column":"dose"}"#))]);
    assert!(said.contains("3 doses and untreated samples, 1 to 100.") && !said.contains("Nothing between"), "{said}");
    for v in d.app.session.about.iter_mut().filter(|c| c.0 == "dose").flat_map(|c| c.1.values_mut()).filter(|v| *v == "10") {
        *v = "2".into();
    }
    let said = said_under(&mut d, w, &[]);
    assert!(said.contains("Nothing between 2 and 100"), "{said}");
    let w = Work::full("get_event_image").unwrap();
    d.app.open_sheet(w, 0, vec![]);
    let said = said_under(&mut d, w, &[("event", Json::Str("99999999".into()))]);
    assert!(said.contains("The events of this file are numbered from 0 to"), "{said}");
    assert!(said_under(&mut d, w, &[("event", Json::Str("3".into()))]).contains("This event has no picture."));
    // the bars beside the samples are the shares the statistics give
    d.app.tells.pop = path(&["T cells"]);
    let ctx = d.ctx.clone();
    let mut v = vec![];
    for _ in 0..20 {
        let _ = ctx.run(Default::default(), |c| v = d.app.sample_shares(c));
    }
    for (s, v) in v.iter().enumerate() {
        let n = d.app.session.tree(s).find(&["T cells"]).unwrap();
        let share = 100.0 * d.app.session.count(s, n) as f64 / d.app.session.sample(s).n_events as f64;
        assert!(v.0.map_or(true, |x| (x - share).abs() < 0.01), "sample {s}: {v:?} against {share}");
    }
    assert!(v.iter().all(|x| x.0.is_some()), "{v:?}");
}

#[test]
fn the_cleaning_shown_is_the_cleaning_done() {
    let mut app = App::new();
    app.set_headless();
    let mut rng = Rng::new(5);
    // the signal moves for 6% of the run
    let mut bell = || (0..12).map(|_| rng.next_f64()).sum::<f64>() - 6.0;
    let events = (0..100_000).flat_map(|i| [i as f32, (50_000.0 + 5000.0 * bell()) as f32, (150.0 * (2.5 + 0.35 * bell() + if (40_000..46_000).contains(&i) { 1.5 } else { 0.0 }).sinh()) as f32]).collect();
    app.session.add_sample(LoadedSample::synthetic("run.fcs", &["Time", "FSC-A", "CD3-A"], vec![262_144.0; 3], events));
    let mut d = Desk::new(app);
    let w = Work::full("run_qc").unwrap();
    d.app.open_sheet(w, 0, vec![]);
    let start = std::time::Instant::now();
    let said = loop {
        let said = said_under(&mut d, w, &[("method", Json::Str("peacoqc".into())), ("mad", Json::num(5.0))]);
        if said.contains("would go") && !said.contains("Working out") || start.elapsed().as_secs() > 60 {
            break said;
        }
        std::thread::sleep(std::time::Duration::from_millis(60));
    };
    if let Some(p) = std::env::var_os("SF_SHEETS") {
        d.tall = 900.0;
        d.picture(&std::path::PathBuf::from(p), "cleaning");
    }
    let vals: Vec<Vec<f64>> = super::assistant_qc::peacoqc_channels(d.app.session.sample(0)).into_iter().map(|c| c.1).collect();
    let r = sf_core::peacoqc::clean(&vals, &sf_core::peacoqc::Options { mad: 5.0, ..Default::default() }).unwrap();
    assert!(r.removed_pct() > 5.0);
    assert!(said.contains(&format!("run: {}% of the events would go", super::tells::pct(r.removed_pct()))), "{} : {said}", r.removed_pct());
}
