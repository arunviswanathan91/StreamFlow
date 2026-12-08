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
    let (right, head_y) = (canvas.right() + 9.0, canvas.top() - 8.0 - 14.0);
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
    let key = egui::Id::new("ws_tool_widths");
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
        ctx.data(|d| d.get_temp::<[f32; 5]>(egui::Id::new("ws_tool_widths"))).expect("toolbar drawn")[0]
    };
    let (short, long) = (head("a.fcs"), head(LONG));
    assert!((long - short).abs() < 2.0, "toolbar head {long} with a long name, {short} with a short one");
}
