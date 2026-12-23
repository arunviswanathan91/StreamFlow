//! Layout regressions from the testing round of 2026-12-05: long names must never widen a panel or draw over
//! their neighbours, a dock keeps the width it is dragged to, a graph never paints outside its tile, and a graph
//! tile's close button closes it. Run at a laptop size (1366 x 768).

use super::docks::Side;
use super::*;
use crate::sample::LoadedSample;
use eframe::egui::{Pos2, Rect};
use sf_core::rng::Rng;

const LONG: &str = "batch1_PBMC_IC_flow_controls_A1_unstim_HC_1_unmixed_live_bcells_with_a_very_long_tail_name.fcs";

fn laptop() -> Rect {
    Rect::from_min_size(Pos2::ZERO, egui::vec2(1366.0, 768.0))
}

fn app_named(name: &str) -> App {
    let mut app = App::new();
    let mut rng = Rng::new(7);
    let n = 2000;
    let events = (0..n).flat_map(|_| [(rng.next_f64() * 200_000.0) as f32, (rng.next_f64() * 100_000.0) as f32, (rng.next_f64() * 20_000.0) as f32]).collect();
    app.session.add_sample(LoadedSample::synthetic(name, &["FSC-A", "SSC-A", "CD3-A"], vec![262_144.0; 3], events));
    app
}

thread_local! {
    static CLOCK: std::cell::Cell<f64> = const { std::cell::Cell::new(1.0) };
}

fn run(app: &mut App, ctx: &egui::Context, events: Vec<egui::Event>) -> egui::FullOutput {
    let t = CLOCK.with(|c| {
        c.set(c.get() + 0.05);
        c.get()
    });
    ctx.run(egui::RawInput { screen_rect: Some(laptop()), time: Some(t), events, ..Default::default() }, |c| app.show(c))
}

fn settle(app: &mut App, ctx: &egui::Context) {
    for _ in 0..4 {
        run(app, ctx, vec![]);
    }
}

fn dock_rect(ctx: &egui::Context, m: Module, side: Side) -> Rect {
    egui::containers::panel::PanelState::load(ctx, egui::Id::new(("dock", m, side))).expect("dock drawn").rect
}

fn press(pos: Pos2, pressed: bool) -> egui::Event {
    egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() }
}

#[test]
fn a_long_sample_name_never_widens_the_populations_dock() {
    let ctx = egui::Context::default();
    let mut short = app_named("a.fcs");
    settle(&mut short, &ctx);
    let w_short = dock_rect(&ctx, Module::Workstation, Side::Left).width();
    let ctx = egui::Context::default();
    let mut long = app_named(LONG);
    long.open_tab(0, GateTree::ROOT).unwrap();
    settle(&mut long, &ctx);
    let w_long = dock_rect(&ctx, Module::Workstation, Side::Left).width();
    assert!((w_long - w_short).abs() < 1.0, "the dock is {w_long} wide with a long sample name, {w_short} with a short one");
}

#[test]
fn a_dock_keeps_the_width_it_is_dragged_to() {
    let ctx = egui::Context::default();
    let mut app = app_named(LONG);
    settle(&mut app, &ctx);
    let before = dock_rect(&ctx, Module::Workstation, Side::Left);
    let edge = Pos2::new(before.right(), before.center().y);
    let to = edge - egui::vec2(70.0, 0.0);
    run(&mut app, &ctx, vec![egui::Event::PointerMoved(edge)]);
    run(&mut app, &ctx, vec![press(edge, true)]);
    for k in 1..=7 {
        run(&mut app, &ctx, vec![egui::Event::PointerMoved(edge - egui::vec2(10.0 * k as f32, 0.0))]);
    }
    run(&mut app, &ctx, vec![press(to, false)]);
    settle(&mut app, &ctx);
    let after = dock_rect(&ctx, Module::Workstation, Side::Left).width();
    assert!((after - (before.width() - 70.0)).abs() < 3.0, "dragged from {} to {}, but the dock is {after}", before.width(), before.width() - 70.0);
}

#[test]
fn a_graph_tile_close_button_closes_the_graph() {
    let ctx = egui::Context::default();
    let mut app = app_named(LONG);
    let id = app.open_tab(0, GateTree::ROOT).unwrap();
    settle(&mut app, &ctx);
    let canvas = app.ws.graphs[&id].canvas_rect.expect("graph drawn");
    // the tile: header 28 high above the body; the body's panel has an 8-point margin and the body a 1-point inset
    // (the channels' curves may stand right of the plot, so the tile's edge is read from its header)
    let head = ctx.read_response(egui::Id::new(("tile_drag", id))).expect("header drawn").rect;
    let (right, head_y) = (head.right(), canvas.top() - 8.0 - 14.0);
    let mut x = right - 8.0;
    while x > right - 40.0 && app.session.window(id).is_some() {
        let at = Pos2::new(x, head_y);
        run(&mut app, &ctx, vec![egui::Event::PointerMoved(at)]);
        run(&mut app, &ctx, vec![press(at, true)]);
        run(&mut app, &ctx, vec![press(at, false)]);
        x -= 3.0;
    }
    assert!(app.session.window(id).is_none(), "clicking the close button of the tile did not close the graph");
}

#[test]
fn a_graph_paints_only_inside_the_clip_it_is_given() {
    let ctx = egui::Context::default();
    let mut app = app_named("a.fcs");
    let id = app.open_tab(0, GateTree::ROOT).unwrap();
    settle(&mut app, &ctx);
    // a tile scrolled half out of view: room for the whole graph, but only its lower half visible
    let room = Rect::from_min_size(Pos2::new(200.0, 100.0), egui::vec2(600.0, 500.0));
    let visible = Rect::from_min_max(Pos2::new(200.0, 350.0), room.max);
    let out = ctx.run(egui::RawInput { screen_rect: Some(laptop()), ..Default::default() }, |c| {
        egui::CentralPanel::default().frame(egui::Frame::none()).show(c, |ui| {
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(room));
            child.set_clip_rect(visible);
            app.graph_view(&mut child, c, id, false);
        });
    });
    let outside: Vec<String> = out
        .shapes
        .iter()
        .filter(|s| !matches!(s.shape, egui::Shape::Noop) && s.clip_rect.top() < visible.top() - 0.5 && s.clip_rect.is_positive() && s.shape.visual_bounding_rect().intersects(s.clip_rect))
        .map(|s| format!("{:?} clipped to {:?}", s.shape.visual_bounding_rect(), s.clip_rect))
        .collect();
    assert!(outside.is_empty(), "shapes clipped to {outside:?}, above the visible part {visible:?}");
}

#[test]
fn middle_elision_keeps_both_ends_and_fits() {
    let ctx = egui::Context::default();
    let _ = ctx.run(egui::RawInput::default(), |c| {
        egui::CentralPanel::default().show(c, |ui| {
            let font = egui::FontId::proportional(13.0);
            assert_eq!(theme::elide_middle(ui, "CD3+", &font, 200.0), "CD3+");
            let s = theme::elide_middle(ui, LONG, &font, 160.0);
            let w = ui.fonts(|f| f.layout_no_wrap(s.clone(), font.clone(), egui::Color32::WHITE).size().x);
            assert!(w <= 160.0, "{s} is {w} wide");
            assert!(s.starts_with("batch1") && s.ends_with(".fcs") && s.contains('…'), "{s}");
        });
    });
}

#[test]
fn distinct_names_keep_the_part_that_tells_samples_apart() {
    let names: Vec<String> = ["batch1_PBMC_IC_flow_controls_A1_unstim_HC_1_unmixed_live_bcells.fcs", "batch1_PBMC_IC_flow_controls_A2_unstim_HC_2_unmixed_live_bcells.fcs", "batch1_PBMC_IC_flow_controls_B3_stim_D_1_unmixed_live_bcells.fcs"].iter().map(|s| s.to_string()).collect();
    assert_eq!(theme::distinct_names(&names), vec!["A1_unstim_HC_1", "A2_unstim_HC_2", "B3_stim_D_1"]);
    // a shared run of characters inside a word is not cut
    let n2: Vec<String> = ["Specimen_002_8006-wga_P1_005.fcs", "Specimen_002_8007-wga_P1_004.fcs"].iter().map(|s| s.to_string()).collect();
    assert_eq!(theme::distinct_names(&n2), vec!["8006-wga_P1_005", "8007-wga_P1_004"]);
    // one sample, or names that would be emptied, stay whole
    assert_eq!(theme::distinct_names(&["a.fcs".to_string()]), vec!["a"]);
    assert_eq!(theme::distinct_names(&["x.fcs".to_string(), "x.fcs".to_string()]), vec!["x", "x"]);
}

/// S08-1: the graph toolbar decides what fits from the widths measured on the last frame. When a part has grown
/// since, the frame overflows; it must ask for another frame so the row is laid out again, and the widths settle.
#[test]
fn a_toolbar_part_that_grew_gets_the_row_laid_out_again() {
    let ctx = egui::Context::default();
    let mut app = app_named(LONG);
    app.open_tab(0, GateTree::ROOT).unwrap();
    settle(&mut app, &ctx);
    let key = egui::Id::new(("ws_tool_widths", false));
    let real: [f32; 5] = ctx.data(|d| d.get_temp(key)).expect("toolbar drawn");
    // stale widths, as if every part had been narrower on the last frame
    ctx.data_mut(|d| d.insert_temp(key, real.map(|w| w * 0.5)));
    let out = run(&mut app, &ctx, vec![]);
    let delay = out.viewport_output.get(&egui::ViewportId::ROOT).map(|v| v.repaint_delay).unwrap();
    assert_eq!(delay, std::time::Duration::ZERO, "no new frame asked for after the toolbar's parts were measured wider");
    settle(&mut app, &ctx);
    let a: [f32; 5] = ctx.data(|d| d.get_temp(key)).unwrap();
    run(&mut app, &ctx, vec![]);
    let b: [f32; 5] = ctx.data(|d| d.get_temp(key)).unwrap();
    assert!(a.iter().zip(&b).all(|(x, y)| (x - y).abs() <= 0.5), "the widths keep changing: {a:?} then {b:?}");
}

/// S08-1: the sample picker keeps its width whatever the sample's name: a long name used to widen the toolbar's head
/// by hundreds of points and push Export under the edge.
#[test]
fn a_long_sample_name_never_widens_the_graph_toolbar() {
    let head = |name: &str| {
        let ctx = egui::Context::default();
        let mut app = app_named(name);
        app.open_tab(0, GateTree::ROOT).unwrap();
        settle(&mut app, &ctx);
        ctx.data(|d| d.get_temp::<[f32; 5]>(egui::Id::new(("ws_tool_widths", false)))).expect("toolbar drawn")[0]
    };
    let (short, long) = (head("a.fcs"), head(LONG));
    assert!((long - short).abs() < 2.0, "toolbar head {long} with a long name, {short} with a short one");
}

/// The place of a panel's text on screen; `None` when it is scrolled out of view or not there.
fn text_y(out: &egui::FullOutput, text: &str, inside: Rect) -> Option<f32> {
    fn find(s: &egui::Shape, text: &str) -> Option<Pos2> {
        match s {
            egui::Shape::Text(t) if t.galley.text() == text => Some(t.pos),
            egui::Shape::Vec(v) => v.iter().find_map(|s| find(s, text)),
            _ => None,
        }
    }
    out.shapes.iter().filter_map(|s| find(&s.shape, text)).find(|p| inside.contains(*p)).map(|p| p.y)
}

#[test]
fn a_panel_returns_to_its_place_when_its_content_comes_back() {
    let ctx = egui::Context::default();
    let offset = std::cell::Cell::new(0.0_f32);
    let frame = |rows: usize, wheel: f32| {
        let at = Pos2::new(100.0, 100.0);
        let mut events = vec![egui::Event::PointerMoved(at)];
        if wheel != 0.0 {
            events.push(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0.0, wheel), modifiers: Default::default() });
        }
        let t = CLOCK.with(|c| {
            c.set(c.get() + 0.05);
            c.get()
        });
        let _ = ctx.run(egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(300.0, 300.0))), time: Some(t), events, ..Default::default() }, |c| {
            egui::CentralPanel::default().show(c, |ui| {
                let out = super::theme::panel_scroll(ui, |ui| {
                    for k in 0..rows {
                        ui.label(format!("row {k}"));
                    }
                });
                offset.set(egui::scroll_area::State::load(ui.ctx(), out.id).unwrap().offset.y);
            });
        });
    };
    let many = |rows: usize, wheel: f32| {
        frame(rows, wheel);
        for _ in 0..12 {
            frame(rows, 0.0);
        }
    };
    many(100, 0.0);
    many(100, -400.0);
    let left = offset.get();
    assert!(left > 300.0, "scrolled to {left}");
    // the content is gone for a while, then comes back
    many(3, 0.0);
    assert_eq!(offset.get(), 0.0);
    many(100, 0.0);
    assert!((offset.get() - left).abs() < 1.0, "left at {left}, came back to {}", offset.get());
    // a little shorter, then the user scrolls up there: the new place counts
    many(20, 0.0);
    many(20, 40.0);
    let moved = offset.get();
    many(100, 0.0);
    assert!((offset.get() - moved).abs() < 1.0, "the user moved it to {moved}, it went to {}", offset.get());
}

/// Clicking a cluster on the map selects it, colours by cluster, and approving makes exactly it a population; the
/// setup panel stays where it was scrolled to while the clusters are made again.
#[test]
fn a_cluster_is_selected_by_clicking_it_on_the_map() {
    let ctx = egui::Context::default();
    let mut app = App::new();
    let mut rng = Rng::new(5);
    // two groups far apart
    let events = (0..1200).flat_map(|i| (0..4).map(|_| (if i % 3 == 0 { 20_000.0 } else { 100.0 } * (0.8 + 0.4 * rng.next_f64())) as f32).collect::<Vec<_>>()).collect();
    app.session.add_sample(LoadedSample::synthetic("a.fcs", &["CD3-A", "CD4-A", "CD8-A", "CD19-A"], vec![262_144.0; 4], events));
    app.set_module(Module::DimReduction);
    settle(&mut app, &ctx);
    app.disc.per_sample = 1200;
    let wait = |app: &mut App, done: &dyn Fn(&App) -> bool| {
        let t = std::time::Instant::now();
        while !done(app) {
            assert!(t.elapsed().as_secs() < 90, "timed out: {}", app.status);
            std::thread::sleep(std::time::Duration::from_millis(20));
            run(app, &ctx, vec![]);
        }
    };
    app.disc_run_embedding();
    wait(&mut app, &|a| a.disc.emb.is_some());
    app.disc.k = 2;
    app.disc_run_clustering();
    wait(&mut app, &|a| a.disc.clus.is_some());
    settle(&mut app, &ctx);
    let emb = app.disc.emb.clone().unwrap();
    let click = |app: &mut App, at: Pos2, ctrl: bool| {
        let modifiers = if ctrl { egui::Modifiers { ctrl: true, command: true, ..Default::default() } } else { Default::default() };
        for events in [vec![egui::Event::PointerMoved(at)], vec![egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers }], vec![egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers }]] {
            let t = CLOCK.with(|c| {
                c.set(c.get() + 0.2);
                c.get()
            });
            let _ = ctx.run(egui::RawInput { screen_rect: Some(laptop()), time: Some(t), events, modifiers, ..Default::default() }, |c| app.show(c));
        }
    };
    let place = |app: &App, i: usize| Mapper { rect: app.disc.plot_rect.unwrap(), range: app.disc.range.unwrap() }.to_screen((emb.xy[2 * i], emb.xy[2 * i + 1]));
    let labels = app.disc.clus.as_ref().unwrap().labels.clone();
    for i in [0usize, 1] {
        let (want, at) = (labels[i].unwrap(), place(&app, i));
        click(&mut app, at, false);
        assert_eq!(app.disc.look.sel, (0..2).map(|c| c == want).collect::<Vec<_>>(), "event {i}: {}", app.status);
        assert_eq!(app.disc.picked, vec![false, false], "looking decides nothing");
    }
    let at = place(&app, 0);
    click(&mut app, at, true);
    assert_eq!(app.disc.look.sel, vec![true, true]);
    // empty ground lets go
    let corner = app.disc.plot_rect.unwrap().right_bottom() - egui::vec2(3.0, 3.0);
    click(&mut app, corner, false);
    assert_eq!(app.disc.look.sel, vec![false, false], "{}", app.status);
    // the colour chosen for the map stays through a click
    app.disc.color = super::discover_view::ColorBy::Sample;
    let at = place(&app, 0);
    click(&mut app, at, false);
    assert_eq!(app.disc.color, super::discover_view::ColorBy::Sample);
    app.disc_tick(&[labels[0].unwrap()], true);
    let n = app.disc.clus.as_ref().unwrap().counts[labels[0].unwrap()];
    app.disc_approve_clusters(crate::embed::Scope::Embedded);
    let kids = app.session.tree(0).children(GateTree::ROOT).unwrap().to_vec();
    assert_eq!(kids.len(), 1, "{}", app.status);
    assert_eq!(app.session.count(0, kids[0]), n);
}

/// Names decide, looks do not: one name on two clusters is one population, a typed name outlives the naming method, a
/// rename reaches the tree, and Ctrl+Z takes each step back.
#[test]
fn a_name_makes_a_population_and_every_step_can_be_undone() {
    let ctx = egui::Context::default();
    let mut app = App::new();
    let mut rng = Rng::new(8);
    for f in ["a.fcs", "b.fcs"] {
        let events = (0..900).flat_map(|i| { let c = i % 3; [0, 1, 2].map(|m| if m == c { 9_000.0 } else { 300.0 }).map(|v: f64| (v * (0.9 + 0.2 * rng.next_f64())) as f32) }).collect();
        app.session.add_sample(LoadedSample::synthetic(f, &["CD3-A", "CD4-A", "CD8-A"], vec![262_144.0; 3], events));
    }
    app.set_module(Module::Clustering);
    settle(&mut app, &ctx);
    app.disc.per_sample = 300;
    app.disc.k = 3;
    app.disc.cluster_method = crate::embed::ClusterMethod::KMeans;
    app.disc_run_clustering();
    let t = std::time::Instant::now();
    while app.disc.clus.is_none() || app.disc.stability.is_none() || app.cluster_share(&[0], crate::embed::Scope::FullFile).iter().any(|s| s.1.is_none()) {
        assert!(t.elapsed().as_secs() < 90, "timed out: {}", app.status);
        std::thread::sleep(std::time::Duration::from_millis(20));
        settle(&mut app, &ctx);
    }
    // the setup folds away once there is a result, and stability came without being asked for
    assert!(!app.dock_open(Side::Left));
    assert!(app.disc.stability.as_ref().unwrap().stab.jaccard.iter().all(|j| *j > 0.75));
    // whole files: every event of the file is counted, 300 per cluster in each sample
    assert_eq!(app.cluster_share(&[0], crate::embed::Scope::FullFile), vec![(0, Some((300, 900))), (1, Some((300, 900)))]);
    let auto = app.disc.names.clone();
    app.disc_name(&[0], "T cells");
    app.disc_name(&[1], "T cells");
    assert_eq!(app.disc_ready(), vec![0, 1], "a name ticks the cluster: {}", app.status);
    app.disc.name_method = crate::embed::NameMethod::GlobalMedian;
    app.disc_rename();
    assert_eq!((app.disc.names[0].as_str(), app.disc.names[1].as_str()), ("T cells", "T cells"), "a typed name stays");
    app.disc.name_method = crate::embed::NameMethod::ZScore;
    app.disc_rename();
    app.disc_undo(false);
    assert_eq!((app.disc.names[1].clone(), app.disc_ready()), (auto[1].clone(), vec![0]));
    app.disc_undo(true);
    assert_eq!(app.disc_ready(), vec![0, 1]);
    app.disc_approve_clusters(crate::embed::Scope::FullFile);
    let kids = |app: &App, s: usize| app.session.tree(s).children(GateTree::ROOT).unwrap().iter().map(|&n| app.session.tree(s).name(n).unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!((kids(&app, 0), kids(&app, 1)), (vec!["T cells".to_string()], vec!["T cells".to_string()]), "{}", app.status);
    let node = app.session.tree(1).children(GateTree::ROOT).unwrap()[0];
    assert_eq!(app.session.count(1, node), 600);
    assert!(app.disc_ready().is_empty() && app.disc_placed(0).is_some());
    // renaming one of its clusters renames the population, in every sample
    app.disc_name(&[1], "Lymphocytes");
    assert_eq!((kids(&app, 0), kids(&app, 1)), (vec!["Lymphocytes".to_string()], vec!["Lymphocytes".to_string()]), "{}", app.status);
    assert_eq!(app.disc.names[0], "Lymphocytes");
    // a third cluster given that name joins it, the earlier two stay in
    app.disc_name(&[2], "Lymphocytes");
    app.disc.picked = vec![false, false, true];
    app.disc_approve_clusters(crate::embed::Scope::FullFile);
    let node = app.session.tree(1).children(GateTree::ROOT).unwrap()[0];
    assert_eq!((kids(&app, 1).len(), app.session.count(1, node)), (1, 900), "{}", app.status);
    // back through: the third, then the rename, then the approval, in every sample at once
    app.disc_undo(false);
    let node = app.session.tree(1).children(GateTree::ROOT).unwrap()[0];
    assert_eq!(app.session.count(1, node), 600);
    app.disc_undo(false);
    app.disc_undo(false);
    assert_eq!(kids(&app, 0), vec!["T cells".to_string()], "{}", app.status);
    app.disc_undo(false);
    assert!(kids(&app, 0).is_empty() && kids(&app, 1).is_empty(), "{}", app.status);
    assert!(app.disc_placed(0).is_none(), "out of the tree, so it can be approved again");
    settle(&mut app, &ctx);
}

/// The line round a cluster holds most of its events and leaves the other cluster out.
#[test]
fn the_outline_goes_round_the_cluster_and_no_other() {
    let mut rng = Rng::new(2);
    let xy: Vec<f64> = (0..2000).flat_map(|i| { let c = if i % 2 == 0 { -5.0 } else { 5.0 }; [c + rng.next_f64() * 2.0, rng.next_f64() * 2.0] }).collect();
    let o = super::cluster_look::outline(&xy, &|i| i % 2 == 0);
    assert!(!o.is_empty());
    assert!(o.iter().flatten().all(|p| p.0 < 0.0), "the line stays on its own side");
    // even-odd test against the line's segments
    let inside = |x: f64, y: f64| o.iter().filter(|[a, b]| (a.1 > y) != (b.1 > y) && x < a.0 + (y - a.1) / (b.1 - a.1) * (b.0 - a.0)).count() % 2 == 1;
    let n = (0..2000).step_by(2).filter(|&i| inside(xy[2 * i], xy[2 * i + 1])).count();
    assert!((850..=1000).contains(&n), "{n} of 1000");
}

/// The sidebar the user is working in must not jump when an option is chosen: scrolled down, the clusters of the
/// Discovery dock vanish (a new map) and come back, and the text under the pointer is where it was.
#[test]
fn the_discovery_sidebar_keeps_its_place_when_the_clusters_come_back() {
    let ctx = egui::Context::default();
    let mut app = App::new();
    let mut rng = Rng::new(5);
    let events = (0..600 * 4).map(|_| (rng.next_f64() * 9_000.0) as f32).collect();
    app.session.add_sample(LoadedSample::synthetic("a.fcs", &["CD3-A", "CD4-A", "CD8-A", "CD19-A"], vec![262_144.0; 4], events));
    app.set_module(Module::Clustering);
    app.set_dock(Side::Right, true);
    settle(&mut app, &ctx);
    app.disc.k = 12;
    app.disc_run_clustering();
    let t = std::time::Instant::now();
    while app.disc.clus.is_none() {
        assert!(t.elapsed().as_secs() < 90, "timed out: {}", app.status);
        std::thread::sleep(std::time::Duration::from_millis(20));
        run(&mut app, &ctx, vec![]);
    }
    settle(&mut app, &ctx);
    let dock = dock_rect(&ctx, Module::Clustering, Side::Right);
    let at = Pos2::new(dock.center().x, dock.bottom() - 30.0);
    run(&mut app, &ctx, vec![egui::Event::PointerMoved(at)]);
    for _ in 0..6 {
        run(&mut app, &ctx, vec![egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0.0, -120.0), modifiers: Default::default() }]);
    }
    let mut out = run(&mut app, &ctx, vec![]);
    for _ in 0..12 {
        out = run(&mut app, &ctx, vec![]);
    }
    let mark = "MARKER RULES";
    let before = text_y(&out, mark, dock);
    let kept = app.disc.clus.take();
    for _ in 0..4 {
        out = run(&mut app, &ctx, vec![]);
    }
    let without = text_y(&out, mark, dock);
    app.disc.clus = kept;
    for _ in 0..4 {
        out = run(&mut app, &ctx, vec![]);
    }
    assert!(before.is_some(), "the section is not on screen after scrolling");
    assert_ne!(before, without, "the panel did not get shorter, so this tests nothing");
    assert_eq!(text_y(&out, mark, dock), before, "the sidebar jumped");
}
