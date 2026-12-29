//! Headless UI tests: real egui frames and real pointer / keyboard events over the real layout.

use super::*;
use crate::drawing::{Shape, Tool};
use crate::sample::LoadedSample;
use eframe::egui::{Pos2, Rect};
use sf_core::rng::Rng;
use sf_core::scale::ScaleSpec;
use sf_gating::{Gate, GateKind, GateTree, NodeKind};
use workstation::Tab;
use crate::embed;
use crate::layout_doc::LayerRole;

#[path = "picture_tests.rs"]
mod pictures;
#[path = "windows_tests.rs"]
mod own_windows;
#[path = "classic_tests.rs"]
pub(super) mod classic;

fn app_with_sample() -> App {
    let mut app = App::new();
    let mut rng = Rng::new(3);
    let n = 3000;
    let events = (0..n).flat_map(|_| [(rng.next_f64() * 200_000.0) as f32, (rng.next_f64() * 100_000.0) as f32, (rng.next_f64() * 20_000.0 - 500.0) as f32, (rng.next_f64() * 20_000.0 - 500.0) as f32]).collect();
    app.session.add_sample(LoadedSample::synthetic("t.fcs", &["FSC-A", "SSC-A", "CD3-A", "CD4-A"], vec![262_144.0; 4], events));
    app
}

thread_local! {
    static CLOCK: std::cell::Cell<f64> = const { std::cell::Cell::new(1.0) };
}

fn screen() -> Rect {
    Rect::from_min_size(Pos2::ZERO, egui::vec2(1500.0, 900.0))
}

fn frame(app: &mut App, ctx: &egui::Context) -> egui::FullOutput {
    let input = egui::RawInput { screen_rect: Some(screen()), ..Default::default() };
    ctx.run(input, |c| app.show(c))
}

/// One frame with events; the clock advances so egui can recognise double clicks.
fn pointer(app: &mut App, ctx: &egui::Context, events: Vec<egui::Event>) {
    let now = ctx.input(|i| i.time);
    let t = CLOCK.with(|c| {
        c.set((c.get() + 0.04).max(now + 0.01)); // plain frames advance egui's clock too; never go backwards
        c.get()
    });
    let input = egui::RawInput { screen_rect: Some(screen()), time: Some(t), events, ..Default::default() };
    let _ = ctx.run(input, |c| app.show(c));
}

fn button(pos: Pos2, pressed: bool) -> egui::Event {
    egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() }
}

fn key(key: egui::Key, ctrl: bool, shift: bool) -> egui::Event {
    let m = egui::Modifiers { ctrl, command: ctrl, shift, ..Default::default() };
    egui::Event::Key { key, physical_key: Some(key), pressed: true, repeat: false, modifiers: m }
}

fn settle(app: &mut App, ctx: &egui::Context) {
    for _ in 0..3 {
        frame(app, ctx);
    }
}

/// Open the root population and make the tab ready, returning (window id, plot rect).
fn ready_tab(app: &mut App, ctx: &egui::Context) -> (u64, Rect) {
    let w = app.open_tab(0, GateTree::ROOT).unwrap();
    settle(app, ctx);
    let plot = app.ws.graphs[&w].plot_rect.expect("plot drawn");
    (w, plot)
}

fn children(app: &App) -> Vec<usize> {
    app.session.tree(0).children(GateTree::ROOT).unwrap().to_vec()
}

#[test]
fn mapper_round_trips_and_flips_y() {
    let m = Mapper { rect: Rect::from_min_max(Pos2::new(10.0, 20.0), Pos2::new(110.0, 220.0)), range: crate::density::Range { x0: 0.0, x1: 10.0, y0: -5.0, y1: 5.0 } };
    assert_eq!(m.to_screen((0.0, -5.0)), Pos2::new(10.0, 220.0), "data bottom-left is the screen bottom-left");
    assert_eq!(m.to_screen((10.0, 5.0)), Pos2::new(110.0, 20.0));
    for p in [(3.3, 1.2), (0.0, 0.0), (9.9, -4.9)] {
        let back = m.to_data(m.to_screen(p));
        assert!((back.0 - p.0).abs() < 1e-4 && (back.1 - p.1).abs() < 1e-4, "{p:?} -> {back:?}");
    }
}

#[test]
fn every_module_renders_with_and_without_data() {
    let ctx = egui::Context::default();
    let mut empty = App::new();
    let mut loaded = app_with_sample();
    loaded.open_tab(0, GateTree::ROOT).unwrap();
    for (_, items) in Module::GROUPS {
        for &m in items.iter() {
            empty.set_module(m);
            loaded.set_module(m);
            for _ in 0..2 {
                frame(&mut empty, &ctx);
                let out = frame(&mut loaded, &ctx);
                assert!(!out.shapes.is_empty(), "{m:?} drew nothing");
            }
        }
    }
    // each module has a unique label and icon-bearing nav entry
    let all: Vec<Module> = Module::GROUPS.iter().flat_map(|(_, i)| i.iter().copied()).collect();
    let labels: std::collections::HashSet<&str> = all.iter().map(|m| m.label()).collect();
    assert_eq!((all.len(), labels.len()), (21, 21));
}

#[test]
fn no_toolbar_tool_hides_under_the_panel_buttons_at_any_window_width() {
    // the module's tools sit left of the panel / focus / theme buttons; whatever does not fit folds into More
    // instead of running under them. Every screen, with and without data, from the smallest window up.
    let ctx = egui::Context::default();
    let mut empty = App::new();
    let mut loaded = app_with_sample();
    loaded.open_tab(0, GateTree::ROOT).unwrap();
    let mut folded = 0;
    for wpx in [960.0, 1100.0, 1280.0, 1440.0, 1920.0] {
        let input = || egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(wpx, 900.0))), ..Default::default() };
        for (_, items) in Module::GROUPS {
            for &m in items.iter() {
                for app in [&mut empty, &mut loaded] {
                    app.set_module(m);
                    let mut out = None;
                    for _ in 0..3 {
                        out = Some(ctx.run(input(), |c| app.show(c)));
                    }
                    assert!(app.toolbar_overflow < 0.5, "{m:?} at {wpx} px: the toolbar runs {:.0} px under the panel buttons", app.toolbar_overflow);
                    if m == Module::Workstation && !app.session.samples().is_empty() {
                        let text = drawn_text(out.as_ref().unwrap());
                        if text.iter().any(|t| t == "More") {
                            folded += 1;
                        } else {
                            assert!(text.iter().any(|t| t == "Export"), "at {wpx} px Export is neither in the row nor under More");
                        }
                    }
                }
            }
        }
    }
    assert!(folded >= 1, "a narrow window folds the Workstation's tail into More");
}

#[test]
fn nothing_on_any_screen_runs_under_a_panel_edge() {
    // every screen with all its panels open, from the smallest window up: no text cut by the edge of the area it
    // sits in, and no widget wider than the part of it that can be seen (horizontally; vertical scrolling is fine)
    fn cut_text(s: &egui::Shape, clip: Rect, acc: &mut Vec<String>) {
        match s {
            egui::Shape::Text(t) if t.angle == 0.0 => {
                let r = t.visual_bounding_rect();
                if r.right() > clip.right() + 2.0 && r.left() < clip.right() - 2.0 || r.left() < clip.left() - 2.0 && r.right() > clip.left() + 2.0 {
                    acc.push(format!("text {:?} at x {:.0}..{:.0}, its area ends at {:.0}", t.galley.text().chars().take(50).collect::<String>(), r.left(), r.right(), clip.right()));
                }
            }
            egui::Shape::Vec(v) => v.iter().for_each(|s| cut_text(s, clip, acc)),
            _ => {}
        }
    }
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    app.open_tab(0, GateTree::ROOT).unwrap();
    let mut found = Vec::new();
    for wpx in [960.0, 1280.0, 1490.0] {
        for (_, items) in Module::GROUPS {
            for &m in items.iter() {
                app.set_module(m);
                for side in [docks::Side::Left, docks::Side::Right, docks::Side::Bottom] {
                    if app.has_dock(side).is_some() {
                        app.set_dock(side, true);
                    }
                }
                let mut out = None;
                for _ in 0..3 {
                    out = Some(ctx.run(egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(wpx, 900.0))), ..Default::default() }, |c| app.show(c)));
                }
                let mut acc = Vec::new();
                let out = out.unwrap();
                for c in &out.shapes {
                    cut_text(&c.shape, c.clip_rect, &mut acc);
                }
                // the failure names the text inside an overrunning widget, so the culprit can be found without a debugger
                let texts_in = |r: Rect| -> String { out.shapes.iter().filter_map(|c| if let egui::Shape::Text(t) = &c.shape { r.expand(2.0).contains(t.visual_bounding_rect().center()).then(|| t.galley.text().chars().take(40).collect::<String>()) } else { None }).collect::<Vec<_>>().join(" | ") };
                ctx.viewport(|v| {
                    for (_, ws) in v.this_pass.widgets.layers() {
                        for w in ws {
                            let (r, seen) = (w.rect, w.interact_rect);
                            // (the window-wide panel senses reach a few points past the window: not content)
                            if r.width() > 4.0 && r.width() < wpx && seen.height() > 0.0 && (seen.right() < r.right() - 2.0 || seen.left() > r.left() + 2.0) {
                                acc.push(format!("widget at x {:.0}..{:.0}, y {:.0}: only {:.0}..{:.0} visible [{}]", r.left(), r.right(), r.top(), seen.left(), seen.right(), texts_in(r)));
                            }
                        }
                    }
                });
                found.extend(acc.into_iter().map(|a| format!("{m:?} at {wpx} px: {a}")));
            }
        }
    }
    found.dedup();
    assert!(found.is_empty(), "cut off:
{}", found.join("
"));
}

#[test]
fn the_navigation_rail_collapses_and_expands_without_losing_the_module() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    app.set_module(Module::Statistics);
    settle(&mut app, &ctx);
    app.nav_expanded = false;
    for _ in 0..12 {
        frame(&mut app, &ctx);
    }
    assert_eq!(app.module(), Module::Statistics);
    // names come back from View; Ctrl+B now folds the left panel and leaves the module and the bar alone
    app.nav_expanded = true;
    app.set_module(Module::Workstation);
    let before = app.ws.pops_open;
    pointer(&mut app, &ctx, vec![key(egui::Key::B, true, false)]);
    assert_eq!(app.ws.pops_open, !before, "Ctrl+B folds / opens the populations panel");
    assert!(app.nav_expanded);
    for _ in 0..12 {
        frame(&mut app, &ctx);
    }
}

#[test]
fn the_3d_scatter_draws_a_cloud_turns_with_a_drag_and_zooms_with_the_wheel() {
    let ctx = egui::Context::default();
    let mut app = marker_app();
    app.set_module(Module::Scatter3d);
    settle(&mut app, &ctx);
    assert_eq!(app.s3d.chans, ["CD3-A".to_string(), "CD4-A".into(), "CD8-A".into()], "the first three fluorescence channels");
    let cl = app.s3d.cloud.as_ref().unwrap().1.as_ref().expect("a cloud").clone();
    assert_eq!((cl.pts.len(), cl.total), (1500, 1500));
    assert!(cl.pts.iter().all(|p| p.iter().all(|v| (-0.56..=0.56).contains(v))), "inside the unit cube");
    let r = app.s3d.rect.unwrap();
    let yaw = app.s3d.yaw;
    drag(&mut app, &ctx, r.center(), r.center() + egui::vec2(80.0, 0.0));
    assert!((app.s3d.yaw - yaw - 0.8).abs() < 0.2, "turned by the drag: {} -> {}", yaw, app.s3d.yaw);
    let zoom = app.s3d.zoom;
    pointer(&mut app, &ctx, vec![egui::Event::PointerMoved(r.center()), egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0.0, 120.0), modifiers: Default::default() }]);
    for _ in 0..10 {
        pointer(&mut app, &ctx, vec![]);
    }
    assert!(app.s3d.zoom > zoom, "zoomed in: {zoom} -> {}", app.s3d.zoom);
    // a population the sample lacks says so instead of drawing something else
    app.s3d.path = vec!["Nope".into()];
    settle(&mut app, &ctx);
    assert!(app.s3d.cloud.as_ref().unwrap().1.is_err());
}

#[test]
fn the_longitudinal_screen_plots_one_line_per_subject() {
    let ctx = egui::Context::default();
    let mut app = three_sample_app();
    let (w, _) = ready_tab(&mut app, &ctx);
    app.session.commit_shape(w, &Shape::Rect { x0: 0.0, x1: 100_000.0, y0: 0.0, y1: 200_000.0 }, "Left").unwrap();
    app.set_module(Module::Longitudinal);
    settle(&mut app, &ctx);
    assert_eq!(app.long.assigns.len(), 3);
    app.long.path = vec!["Left".into()];
    for (s, (subj, t)) in [("M1", "0"), ("M1", "14"), ("M2", "0")].iter().enumerate() {
        app.long.assigns[s] = crate::longitudinal::Assign { subject: subj.to_string(), time: t.to_string() };
    }
    app.run_longitudinal();
    settle(&mut app, &ctx);
    let (lines, notes, what) = app.long.result.clone().unwrap();
    assert!(notes.is_empty(), "{notes:?}");
    assert_eq!(what, "% of total");
    assert_eq!(lines.iter().map(|l| (l.subject.as_str(), l.points.len())).collect::<Vec<_>>(), vec![("M1", 2), ("M2", 1)]);
    // about half of each sample's events are left of 100 000 on FSC-A
    assert!(lines.iter().flat_map(|l| &l.points).all(|p| (p.value - 50.0).abs() < 5.0));
    // a channel statistic without a channel is refused, not guessed
    app.long.metric = crate::stats_table::Metric::Median;
    app.long.channel.clear();
    app.run_longitudinal();
    assert!(app.status.contains("Choose a channel"), "{}", app.status);
}

#[test]
fn a_graph_window_can_use_the_biex_and_log_scales() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    let (w, _) = ready_tab(&mut app, &ctx);
    let biex = ScaleSpec::Biex { neg: 0.0, width: -10.0, pos: 4.42, max: 262_144.0 };
    let log = ScaleSpec::Log { offset: 262_144.0 / 10f64.powf(4.5), decades: 4.5 };
    for s in [&biex, &log] {
        let t = s.build().expect("the default parameters are valid");
        assert!(t.forward(1000.0) < t.forward(10_000.0) && t.forward(10_000.0) < t.forward(100_000.0), "increasing");
    }
    {
        let win = app.session.window_mut(w).unwrap();
        win.x_chan = "CD3-A".into();
        win.y_chan = "CD4-A".into();
        win.x_scale = biex.clone();
        win.y_scale = log.clone();
    }
    app.ws.graphs.get_mut(&w).unwrap().refit = true;
    settle(&mut app, &ctx);
    // every event is drawn: on FlowJo's log scale values below the lowest one pile up at the bottom of the axis
    assert_eq!(app.ws.graphs[&w].shown, 3000);
    let t = log.build().unwrap();
    assert_eq!(t.forward(-500.0), 0.0);
    assert_eq!(t.forward(-500.0), t.forward(262_144.0 / 10f64.powf(4.5)));
}

#[test]
fn a_population_further_down_is_backgated_on_a_parent_plot() {
    let ctx = egui::Context::default();
    let mut app = two_sample_app();
    let (w, _) = ready_tab(&mut app, &ctx);
    let g = app.session.commit_shape(w, &Shape::Rect { x0: 0.0, x1: 100_000.0, y0: 0.0, y1: 50_000.0 }, "Small").unwrap();
    let n_small = app.session.count(0, g);
    settle(&mut app, &ctx);
    assert_eq!(app.ws.graphs[&w].bg_shown, 0, "nothing backgated yet");
    app.ws.graphs.get_mut(&w).unwrap().backgate = Some(vec!["Small".into()]);
    settle(&mut app, &ctx);
    let shown = app.ws.graphs[&w].bg_shown;
    assert!(shown > 0 && shown <= n_small, "{shown} of {n_small}");
    assert!(shown as f64 >= 0.95 * n_small as f64, "nearly all of the population lies in the parent's view: {shown} of {n_small}");
    // stepping to the other sample (arrow key) keeps the backgate by population path
    pointer(&mut app, &ctx, vec![key(egui::Key::ArrowRight, false, false)]);
    assert_eq!(app.session.window(w).unwrap().sample, 1);
    settle(&mut app, &ctx);
    let n1 = app.session.count(1, app.session.tree(1).find(&["Small"]).expect("drawn on all samples"));
    let shown1 = app.ws.graphs[&w].bg_shown;
    assert!(shown1 as f64 >= 0.95 * n1 as f64 && shown1 <= n1, "{shown1} of {n1}");
}

#[test]
fn opening_a_population_creates_a_tab_with_a_density_texture_and_gates_are_drawn() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    let (w, _) = ready_tab(&mut app, &ctx);
    assert_eq!(app.ws.tab, Tab::Graph(w));
    assert!(app.ws.graphs[&w].tex.is_some(), "density texture built");
    assert!(app.ws.graphs[&w].shown > 2000, "most of the 3000 events are inside the auto range");
    app.session.commit_shape(w, &Shape::Rect { x0: 0.0, x1: 100_000.0, y0: 0.0, y1: 50_000.0 }, "G").unwrap();
    let before = app.ws.graphs[&w].key;
    settle(&mut app, &ctx);
    assert_ne!(app.ws.graphs[&w].key, before, "gating invalidates the cached texture");
    // scaled fluorescence axes, then dot plot and histogram
    {
        let win = app.session.window_mut(w).unwrap();
        win.x_chan = "CD3-A".into();
        win.y_chan = "CD4-A".into();
        win.x_scale = ScaleSpec::Logicle { t: 262_144.0, w: 0.5, m: 4.5, a: 0.0 };
        win.y_scale = ScaleSpec::Arcsinh { cofactor: 150.0 };
    }
    app.ws.graphs.get_mut(&w).unwrap().refit = true;
    settle(&mut app, &ctx);
    assert!(app.ws.graphs[&w].range.unwrap().is_valid());
    for kind in crate::density::PlotKind::ALL {
        app.session.window_mut(w).unwrap().kind = kind;
        app.ws.graphs.get_mut(&w).unwrap().refit = true;
        settle(&mut app, &ctx);
    }
}

#[test]
fn a_deep_gating_chain_renders_in_the_tree_panel_without_recursion() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    let mut w = app.session.open_population(0, GateTree::ROOT).unwrap();
    for i in 0..400 {
        let node = app.session.commit_shape(w, &Shape::Rect { x0: -1e9, x1: 1e9, y0: -1e9, y1: 1e9 }, &format!("L{i}")).unwrap();
        app.session.close_window(w);
        w = app.session.open_population(0, node).unwrap();
    }
    settle(&mut app, &ctx);
    assert_eq!(app.session.tree(0).len(), 401);
    let first = app.session.tree(0).children(GateTree::ROOT).unwrap()[0];
    app.ws.collapsed.insert((0, first));
    frame(&mut app, &ctx);
    // the breadcrumb of the deepest population lists every ancestor
    assert_eq!(app.session.breadcrumb(0, app.session.window(w).unwrap().node).len(), 401);
}

#[test]
fn deleting_a_population_with_an_open_tab_does_not_break_the_next_frame() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    let w = app.session.open_population(0, GateTree::ROOT).unwrap();
    let g = app.session.commit_shape(w, &Shape::Rect { x0: 0.0, x1: 1e5, y0: 0.0, y1: 1e5 }, "G").unwrap();
    app.open_tab(0, g).unwrap();
    settle(&mut app, &ctx);
    app.session.delete(0, g).unwrap();
    settle(&mut app, &ctx);
    assert_eq!(app.session.windows.len(), 1);
    assert_eq!(app.ws.tab, Tab::Graph(w), "focus falls back to a tab that still exists");
}

/// Real egui pointer events over the real layout: drag with the Rectangle tool, then click vertices and a
/// closing double click for a polygon, a click for a quadrant, a drag for an interval and an ellipse.
#[test]
fn every_gate_tool_creates_its_gate_through_the_real_event_path() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    let (w, plot) = ready_tab(&mut app, &ctx);
    let range = app.ws.graphs[&w].range.unwrap();
    let map = Mapper { rect: plot, range };
    let at = |fx: f32, fy: f32| Pos2::new(plot.left() + fx * plot.width(), plot.top() + fy * plot.height());
    let set_tool = |app: &mut App, t: Tool| app.session.window_mut(w).unwrap().tool = t;

    // rectangle
    set_tool(&mut app, Tool::Rectangle);
    settle(&mut app, &ctx);
    let (a, b) = (at(0.25, 0.75), at(0.60, 0.30));
    pointer(&mut app, &ctx, vec![egui::Event::PointerMoved(a)]);
    pointer(&mut app, &ctx, vec![button(a, true)]);
    pointer(&mut app, &ctx, vec![egui::Event::PointerMoved(Pos2::new((a.x + b.x) / 2.0, (a.y + b.y) / 2.0))]);
    pointer(&mut app, &ctx, vec![egui::Event::PointerMoved(b)]);
    pointer(&mut app, &ctx, vec![button(b, false)]);
    frame(&mut app, &ctx);
    let kids = children(&app);
    assert_eq!(kids.len(), 1, "one rectangle gate was created; status: {}", app.status);
    assert_eq!(app.session.window(w).unwrap().tool, Tool::Pointer, "after a gate is drawn the pointer is back, so a double click opens it");
    let g = match app.session.tree(0).kind(kids[0]).unwrap() {
        NodeKind::Gate(g) => g.clone(),
        k => panic!("{k:?}"),
    };
    let (da, db) = (map.to_data(a), map.to_data(b));
    let tol = (range.x1 - range.x0) * 0.02;
    assert!((g.xs.iter().cloned().fold(f64::INFINITY, f64::min) - da.0.min(db.0)).abs() < tol, "x0 {:?} vs {:?}", g.xs, (da, db));
    assert!((g.ys.iter().cloned().fold(f64::NEG_INFINITY, f64::max) - da.1.max(db.1)).abs() < (range.y1 - range.y0) * 0.02);
    assert!(app.session.count(0, kids[0]) > 0 && app.session.count(0, kids[0]) < 3000);

    // polygon: three clicks, then a closing double click on the last spot
    set_tool(&mut app, Tool::Polygon);
    frame(&mut app, &ctx);
    for p in [at(0.1, 0.9), at(0.9, 0.9), at(0.5, 0.4)] {
        pointer(&mut app, &ctx, vec![egui::Event::PointerMoved(p)]);
        pointer(&mut app, &ctx, vec![button(p, true)]);
        pointer(&mut app, &ctx, vec![button(p, false)]);
    }
    assert!(app.session.window(w).unwrap().drawing.is_active(), "vertices are being collected");
    let last = at(0.5, 0.2);
    pointer(&mut app, &ctx, vec![egui::Event::PointerMoved(last)]);
    for _ in 0..2 {
        pointer(&mut app, &ctx, vec![button(last, true)]);
        pointer(&mut app, &ctx, vec![button(last, false)]);
    }
    frame(&mut app, &ctx);
    let kids = children(&app);
    assert_eq!(kids.len(), 2, "polygon created; status: {}", app.status);
    assert!(matches!(app.session.tree(0).kind(kids[1]).unwrap(), NodeKind::Gate(Gate { kind: GateKind::Polygon, .. })));

    // interval and ellipse: drags
    for (tool, kind_is) in [(Tool::Interval, GateKind::Interval), (Tool::Ellipse, GateKind::Ellipse)] {
        set_tool(&mut app, tool);
        frame(&mut app, &ctx);
        let (a, b) = (at(0.3, 0.5), at(0.5, 0.7));
        pointer(&mut app, &ctx, vec![egui::Event::PointerMoved(a)]);
        pointer(&mut app, &ctx, vec![button(a, true)]);
        pointer(&mut app, &ctx, vec![egui::Event::PointerMoved(b)]);
        pointer(&mut app, &ctx, vec![button(b, false)]);
        frame(&mut app, &ctx);
        let last = *children(&app).last().unwrap();
        assert!(matches!(app.session.tree(0).kind(last).unwrap(), NodeKind::Gate(g) if g.kind == kind_is), "{tool:?} did not create a {kind_is:?}; status: {}", app.status);
    }

    // quadrant: a single click makes four populations that partition the parent
    let before = children(&app).len();
    set_tool(&mut app, Tool::Quadrant);
    frame(&mut app, &ctx);
    let c = at(0.5, 0.5);
    pointer(&mut app, &ctx, vec![egui::Event::PointerMoved(c)]);
    pointer(&mut app, &ctx, vec![button(c, true)]);
    pointer(&mut app, &ctx, vec![button(c, false)]);
    frame(&mut app, &ctx);
    let kids = children(&app);
    assert_eq!(kids.len(), before + 4, "status: {}", app.status);
    let quads: Vec<usize> = kids[before..].to_vec();
    assert_eq!(quads.iter().map(|&q| app.session.count(0, q)).sum::<usize>(), 3000);
    assert_eq!(app.session.window(w).unwrap().tool, Tool::Pointer, "and after quadrants too");
    assert!(app.session.log.is_empty(), "{:?}", app.session.log);
}

#[test]
fn keyboard_shortcuts_select_tools_undo_redo_and_delete_a_gate() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    let (w, _) = ready_tab(&mut app, &ctx);
    pointer(&mut app, &ctx, vec![key(egui::Key::R, false, false)]);
    assert_eq!(app.session.window(w).unwrap().tool, Tool::Rectangle);
    pointer(&mut app, &ctx, vec![key(egui::Key::Q, false, false)]);
    assert_eq!(app.session.window(w).unwrap().tool, Tool::Quadrant);
    pointer(&mut app, &ctx, vec![key(egui::Key::N, false, false)]);
    assert_eq!(app.session.window(w).unwrap().tool, Tool::Pointer);

    let g = app.session.commit_shape(w, &Shape::Rect { x0: 0.0, x1: 1e5, y0: 0.0, y1: 1e5 }, "A").unwrap();
    settle(&mut app, &ctx);
    pointer(&mut app, &ctx, vec![key(egui::Key::Z, true, false)]);
    assert!(children(&app).is_empty(), "Ctrl+Z removed the gate");
    pointer(&mut app, &ctx, vec![key(egui::Key::Y, true, false)]);
    assert_eq!(children(&app).len(), 1, "Ctrl+Y brought it back");
    pointer(&mut app, &ctx, vec![key(egui::Key::Z, true, true)]);
    assert_eq!(children(&app).len(), 1, "Ctrl+Shift+Z is redo (nothing left to redo), it must not undo");
    pointer(&mut app, &ctx, vec![key(egui::Key::Z, true, false)]);
    assert!(children(&app).is_empty());
    pointer(&mut app, &ctx, vec![key(egui::Key::Z, true, true)]);
    assert_eq!(children(&app).len(), 1, "Ctrl+Shift+Z redoes what Ctrl+Z undid");
    pointer(&mut app, &ctx, vec![key(egui::Key::Z, true, false)]);
    let _ = g;
    // Delete removes the selected child gate
    let g2 = app.session.commit_shape(w, &Shape::Rect { x0: 0.0, x1: 1e5, y0: 0.0, y1: 1e5 }, "B").unwrap();
    app.session.selected = Some((0, g2));
    settle(&mut app, &ctx);
    pointer(&mut app, &ctx, vec![key(egui::Key::Delete, false, false)]);
    assert!(children(&app).is_empty(), "Delete removed the selected gate; status: {}", app.status);
    assert!(app.session.can_undo(0));
}

#[test]
fn ctrl_c_and_ctrl_v_copy_a_gate_with_its_children_to_another_sample() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    let mut rng = Rng::new(9);
    let events = (0..2000).flat_map(|_| [(rng.next_f64() * 200_000.0) as f32, (rng.next_f64() * 100_000.0) as f32, 1.0, 2.0]).collect();
    app.session.add_sample(LoadedSample::synthetic("u.fcs", &["FSC-A", "SSC-A", "CD3-A", "CD4-A"], vec![262_144.0; 4], events));
    let (w, _) = ready_tab(&mut app, &ctx);
    let g = app.session.commit_shape(w, &Shape::Rect { x0: 0.0, x1: 1e5, y0: 0.0, y1: 5e4 }, "Cells").unwrap();
    app.session.paste_gate(0, g, Gate::rectangle("FSC-A", "SSC-A", 0.0, 5e4, 0.0, 5e4).unwrap(), "Small").unwrap();
    app.session.selected = Some((0, g));
    settle(&mut app, &ctx);
    pointer(&mut app, &ctx, vec![egui::Event::Copy]);
    let (clip, name) = app.ws.gate_clip.clone().expect("Ctrl+C copied the selected gate");
    assert_eq!(name, "Cells");
    assert!(matches!(clip.kind, GateKind::Rectangle));
    assert_eq!(app.ws.gate_clip_below.len(), 1, "the gate below it goes with it");
    // to the second sample, then paste
    pointer(&mut app, &ctx, vec![key(egui::Key::ArrowRight, false, false)]);
    assert_eq!(app.session.window(w).unwrap().sample, 1);
    // the drawn gate went to every sample (the default), so the paste sits beside it as "Cells (2)", never over it
    assert!(app.session.tree(1).find(&["Cells", "Small"]).is_none(), "the child was only on sample 1");
    pointer(&mut app, &ctx, vec![egui::Event::Paste("StreamFLOW gate: Cells".into())]);
    let t = app.session.tree(1).clone();
    let pasted = t.find(&["Cells (2)"]).expect("pasted under All Events of sample 2");
    assert!(t.find(&["Cells (2)", "Small"]).is_some(), "with its child; status: {}", app.status);
    let drawn = t.find(&["Cells"]).unwrap();
    assert_eq!(app.session.count(1, pasted), app.session.count(1, drawn), "the same gate");
    pointer(&mut app, &ctx, vec![egui::Event::Paste("x".into())]);
    assert!(app.session.tree(1).find(&["Cells (3)"]).is_some());
    pointer(&mut app, &ctx, vec![key(egui::Key::Z, true, false)]);
    assert!(app.session.tree(1).find(&["Cells (3)"]).is_none(), "Ctrl+Z undoes a paste");
    assert!(app.session.tree(1).find(&["Cells (2)", "Small"]).is_some(), "one Ctrl+Z took back one whole paste, child included, and nothing more");
}

#[test]
fn arrow_keys_hop_between_samples_keeping_the_population_path() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    let mut rng = Rng::new(9);
    let events = (0..2000).flat_map(|_| [(rng.next_f64() * 200_000.0) as f32, (rng.next_f64() * 100_000.0) as f32, 1.0, 2.0]).collect();
    app.session.add_sample(LoadedSample::synthetic("u.fcs", &["FSC-A", "SSC-A", "CD3-A", "CD4-A"], vec![262_144.0; 4], events));
    let (w, _) = ready_tab(&mut app, &ctx);
    pointer(&mut app, &ctx, vec![key(egui::Key::ArrowRight, false, false)]);
    assert_eq!(app.session.window(w).unwrap().sample, 1);
    assert_eq!(app.ws.tree_sample, 1, "the populations panel follows");
    pointer(&mut app, &ctx, vec![key(egui::Key::ArrowLeft, false, false)]);
    assert_eq!(app.session.window(w).unwrap().sample, 0);
    pointer(&mut app, &ctx, vec![key(egui::Key::ArrowLeft, false, false)]);
    assert_eq!(app.session.window(w).unwrap().sample, 0, "no sample before the first");
}

#[test]
fn statistics_compensation_export_and_overview_screens_render_on_loaded_data() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    let (w, _) = ready_tab(&mut app, &ctx);
    app.session.commit_shape(w, &Shape::Rect { x0: 0.0, x1: 1e5, y0: 0.0, y1: 1e5 }, "P").unwrap();
    // Overview with a selected population
    app.ws.tab = Tab::Overview;
    settle(&mut app, &ctx);
    assert!(!app.ws.graphs.is_empty());
    for m in [Module::Statistics, Module::Compensation, Module::Export, Module::AnalysisLog, Module::DimReduction] {
        app.set_module(m);
        settle(&mut app, &ctx);
    }
    // the compensation screen starts from identity over the area channels and can be applied programmatically
    let info = app.session.sample(0).clone();
    assert_eq!(info.channels.len(), 4);
}

/// The real FlowJo workspace, imported through the app: 39 samples' gating trees on biex / linear axes with
/// FlowJo's compensation, checked against the counts FlowJo itself saved.
#[test]
fn importing_the_real_flowjo_workspace_reproduces_flowjos_counts() {
    let dir = sf_fcs::test_assets().join("workspace files/ARUN COCULTURE 29102024");
    let wsp = dir.join("31-Oct-2024.wsp");
    let Ok(text) = std::fs::read_to_string(&wsp) else {
        eprintln!("SKIPPED: fixture workspace not found");
        return;
    };
    let mut session = Session::new();
    let rep = session.import_wsp(&text, &dir).unwrap();
    eprintln!("{}", rep.summary());
    assert!(rep.imported.len() >= 30, "only {} samples imported", rep.imported.len());
    assert!(rep.populations > 150 && rep.compared > 150, "{} populations, {} compared", rep.populations, rep.compared);
    assert!(rep.mean_diff_pct < 1.0, "mean difference to FlowJo's counts {:.3}%", rep.mean_diff_pct);
    // the trees came with the scales and the compensation, and every population opens in a tab at any depth
    let i = session.samples().iter().position(|s| s.comp.is_some()).expect("a compensated sample");
    assert!(session.sample(i).channel_index("Comp-PE-Cy7-A").is_some());
    let deepest = session.tree(i).self_and_descendants(GateTree::ROOT).unwrap().into_iter().max_by_key(|&n| session.tree(i).depth(n).unwrap()).unwrap();
    assert!(session.tree(i).depth(deepest).unwrap() >= 4, "the CD8- Live chain is 4+ levels deep");
    let w = session.open_population(i, deepest).unwrap();
    assert!(session.window_points(w).is_ok());
    assert!(session.windows.len() == 1);
}

#[test]
fn the_app_shows_an_import_summary_and_renders_after_it() {
    let dir = sf_fcs::test_assets().join("workspace files/ARUN COCULTURE 29102024");
    let wsp = dir.join("31-Oct-2024.wsp");
    if !wsp.exists() {
        eprintln!("SKIPPED: fixture workspace not found");
        return;
    }
    let ctx = egui::Context::default();
    let mut app = App::new();
    app.import_flowjo_path(&wsp);
    assert!(app.status.starts_with("Imported "), "{}", app.status);
    assert!(app.status.contains("agree with FlowJo's saved counts"), "{}", app.status);
    settle(&mut app, &ctx);
    // open the first sample's deepest population from the tree and render it
    let si = app.session.samples().iter().position(|s| s.comp.is_some()).unwrap();
    let nodes = app.session.tree(si).self_and_descendants(GateTree::ROOT).unwrap();
    let deepest = *nodes.iter().max_by_key(|&&n| app.session.tree(si).depth(n).unwrap()).unwrap();
    app.open_tab(si, deepest).unwrap();
    settle(&mut app, &ctx);
    assert!(app.ws.graphs.values().any(|g| g.tex.is_some()));
}

#[test]
fn the_statistics_module_computes_a_table_for_the_selected_samples() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    let (w, _) = ready_tab(&mut app, &ctx);
    app.session.commit_shape(w, &Shape::Rect { x0: 0.0, x1: 1e5, y0: 0.0, y1: 1e5 }, "P").unwrap();
    app.set_module(Module::Statistics);
    settle(&mut app, &ctx);
    app.stats.channel = "CD3-A".into();
    let rows = app.compute_statistics();
    assert_eq!(rows, 2, "All Events and P");
    let t = app.stats.table.as_ref().unwrap();
    assert!(t.metrics.contains(&crate::stats_table::Metric::Median));
    let csv = crate::stats_table::to_csv(t);
    assert!(csv.lines().count() == 3 && csv.starts_with("Sample,Population,Count"), "{csv}");
    settle(&mut app, &ctx); // the table renders
    // nothing selected -> a clear message, not an empty table
    app.stats.selected.iter_mut().for_each(|s| *s = false);
    assert_eq!(app.compute_statistics(), 0);
    assert!(app.status.contains("at least one sample"));
}

// ---- discovery, spectral and compensation screens ----------------------------------------------------------

/// Two samples of four phenotypes over four markers (raw units ~ 180 x the display value).
fn marker_app() -> App {
    let centres = [[5.0, 5.0, 0.0, 0.0], [5.0, 0.0, 5.0, 0.0], [5.0, 5.0, 0.0, 5.0], [0.0, 0.0, 0.0, 0.0]];
    let mut app = App::new();
    for (k, name) in ["a.fcs", "b.fcs"].iter().enumerate() {
        let mut rng = Rng::new(40 + k as u64);
        let mut ev = Vec::new();
        for i in 0..1500 {
            let c = i % 4;
            for m in 0..4 {
                let (u1, u2) = (rng.next_f64().max(1e-300), rng.next_f64());
                let z = (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos();
                ev.push(((centres[c][m] + 0.5 * z) * 150.0 * 1.2 + 40.0) as f32);
            }
        }
        app.session.add_sample(LoadedSample::synthetic(name, &["CD3-A", "CD4-A", "CD8-A", "FoxP3-A"], vec![1e5; 4], ev));
    }
    app
}

fn wait_for(app: &mut App, ctx: &egui::Context, what: &str, done: impl Fn(&App) -> bool) {
    // up to 2 minutes: a debug-build embedding shares the CPU with the rest of the suite (returns as soon as done)
    for _ in 0..4800 {
        frame(app, ctx);
        if done(app) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    panic!("timed out waiting for {what}; status: {}", app.status);
}

#[test]
fn dim_reduction_runs_in_the_background_colours_clusters_and_approves_populations() {
    let ctx = egui::Context::default();
    let mut app = marker_app();
    app.set_module(Module::DimReduction);
    settle(&mut app, &ctx);
    assert_eq!(app.disc.features.iter().filter(|(_, on)| *on).count(), 4, "all four markers are chosen by default");
    app.disc.per_sample = 600;
    app.disc_run_embedding();
    assert!(app.disc.is_busy(), "the embedding runs on a worker thread");
    frame(&mut app, &ctx); // the interface keeps rendering while it runs
    wait_for(&mut app, &ctx, "the embedding", |a| a.disc.emb.is_some());
    assert_eq!(app.disc.emb.as_ref().unwrap().input.n(), 1200);
    for color in [discover_view::ColorBy::Sample, discover_view::ColorBy::Marker(0), discover_view::ColorBy::Density] {
        app.disc.color = color;
        settle(&mut app, &ctx);
    }
    // clusters
    app.disc.k = 4;
    app.disc_run_clustering();
    wait_for(&mut app, &ctx, "the clustering", |a| a.disc.clus.is_some());
    let names = app.disc.names.clone();
    assert_eq!(names.len(), 4);
    app.disc.color = discover_view::ColorBy::Cluster;
    app.disc.picked = vec![true; 4];
    settle(&mut app, &ctx);
    // approve into whole-file populations
    app.disc_approve_clusters(embed::Scope::FullFile);
    assert!(app.status.contains("whole files"), "{}", app.status);
    let kids = app.session.tree(0).children(GateTree::ROOT).unwrap().len();
    assert_eq!(kids, 4);
    let covered: usize = app.session.tree(0).children(GateTree::ROOT).unwrap().to_vec().into_iter().map(|n| app.session.count(0, n)).sum();
    assert_eq!(covered, 1500, "every event of the file is assigned to a cluster population");
    assert!(app.session.undo(0));
    assert!(app.session.tree(0).children(GateTree::ROOT).unwrap().is_empty());
    // nothing picked -> a clear message
    app.disc.picked = vec![false; 4];
    app.disc_approve_clusters(embed::Scope::Embedded);
    assert!(app.status.contains("Tick the clusters"));
}

/// How long the window stands still while the clusters of a real saved experiment are approved (STREAMFLOW_APPROVE_SFW).
#[test]
#[ignore = "needs a saved experiment with clusters"]
fn the_longest_frame_while_approving() {
    let Ok(path) = std::env::var("STREAMFLOW_APPROVE_SFW") else { return };
    let ctx = egui::Context::default();
    let mut app = App::new();
    app.set_headless();
    app.open_workspace_path(std::path::Path::new(&path)).unwrap();
    app.set_module(Module::DimReduction);
    let step = |app: &mut App, worst: &mut f64| {
        let t = std::time::Instant::now();
        frame(app, &ctx);
        *worst = worst.max(t.elapsed().as_secs_f64() * 1e3);
        std::thread::sleep(std::time::Duration::from_millis(5));
    };
    let mut open = 0.0;
    (0..5).for_each(|_| step(&mut app, &mut open));
    let all: Vec<usize> = (0..app.disc.clus.as_ref().unwrap().n_clusters).collect();
    let t0 = std::time::Instant::now();
    app.approve_soon(all.clone());
    let press = t0.elapsed().as_secs_f64() * 1e3;
    let (mut wait, mut last) = (0.0f64, 0.0f64);
    while app.approval_waits() {
        wait = wait.max(last);
        last = 0.0;
        step(&mut app, &mut last);
    }
    let total = t0.elapsed().as_secs_f64();
    let mut after = 0.0;
    (0..20).for_each(|_| step(&mut app, &mut after));
    eprintln!("first frames {open:.0} ms; press {press:.1} ms; longest frame while waiting {wait:.0} ms; frame that adds them {last:.0} ms; longest after {after:.0} ms; all done after {total:.1} s; {}", app.status);
    assert!(app.status.contains("whole files"));
}

/// The Approve button never holds the window: the whole files are placed on another thread, the populations come when
/// that is done, and they are the ones a direct approval gives.
#[test]
fn the_approve_button_places_whole_files_in_the_background() {
    let ctx = egui::Context::default();
    let mut app = marker_app();
    app.set_module(Module::DimReduction);
    settle(&mut app, &ctx);
    app.disc.per_sample = 600;
    app.disc_run_embedding();
    wait_for(&mut app, &ctx, "the embedding", |a| a.disc.emb.is_some());
    app.disc.k = 4;
    app.disc.cluster_method = embed::ClusterMethod::PhenoGraph;
    app.disc_run_clustering();
    let n = |a: &App| a.session.tree(0).children(GateTree::ROOT).unwrap().len();
    wait_for(&mut app, &ctx, "the clustering", |a| a.disc.clus.is_some());
    // pressed before a single file is placed: nothing happens yet, and Stop leaves it at that
    let all: Vec<usize> = (0..app.disc.clus.as_ref().unwrap().n_clusters).collect();
    app.disc.look.forget_whole();
    app.approve_soon(all.clone());
    assert!(app.approval_waits() && n(&app) == 0);
    app.disc.look.stop_waiting();
    wait_for(&mut app, &ctx, "the files", |a| a.whole_ready());
    settle(&mut app, &ctx);
    assert_eq!(n(&app), 0, "stopped");
    // the same again, looking at another screen meanwhile
    app.disc.look.forget_whole();
    app.approve_soon(all.clone());
    assert!(app.approval_waits() && n(&app) == 0);
    app.set_module(Module::Workstation);
    wait_for(&mut app, &ctx, "the approval", |a| !a.approval_waits());
    let rows = |a: &mut App| -> Vec<Vec<usize>> {
        let kids = a.session.tree(0).children(GateTree::ROOT).unwrap().to_vec();
        kids.into_iter().map(|k| a.session.population_rows(0, k).unwrap().into_iter().collect()).collect()
    };
    let soon = rows(&mut app);
    assert_eq!(soon.len(), all.len(), "{}", app.status);
    assert!(app.status.contains("whole files"), "{}", app.status);
    assert!(app.session.undo(0));
    assert_eq!(n(&app), 0, "one Undo takes them back");
    app.disc.look.placed.fill(None);
    app.disc.look.forget_whole();
    assert!(app.approve_now(&all, embed::Scope::FullFile), "{}", app.status);
    assert_eq!(rows(&mut app), soon);
}

#[test]
fn rules_name_and_approve_and_a_drawn_region_becomes_a_population() {
    let ctx = egui::Context::default();
    let mut app = marker_app();
    app.set_module(Module::DimReduction);
    settle(&mut app, &ctx);
    app.disc.per_sample = 500;
    app.disc_run_embedding();
    wait_for(&mut app, &ctx, "the embedding", |a| a.disc.emb.is_some());
    app.disc.rules.push(discover_view::RuleUi { name: "Treg".into(), clauses: vec![("CD3-A".into(), true), ("CD4-A".into(), true), ("FoxP3-A".into(), true)] });
    app.disc.rules.push(discover_view::RuleUi { name: "CD8 T".into(), clauses: vec![("CD3-A".into(), true), ("CD8-A".into(), true)] });
    app.disc.color = discover_view::ColorBy::Rule(0);
    settle(&mut app, &ctx);
    // no threshold is set by itself: a rule on markers without one matches nothing (never a silent guess)
    let input = app.disc.input.clone().unwrap();
    assert!(app.disc.thresholds.is_empty());
    let none = embed::rule_membership(&input, &[sf_core::discovery::Rule { name: "Treg".into(), clauses: vec![sf_core::discovery::Clause { channel: "CD3-A".into(), positive: true }] }], &app.disc.thresholds);
    assert!(none[0].iter().all(|m| !m));
    // the user presses 'auto' on each marker
    for (j, f) in input.request.features.iter().enumerate() {
        app.disc.thresholds.insert(f.clone(), sf_core::stats::otsu(&input.column(j)));
    }
    app.disc_approve_rules(embed::Scope::FullFile);
    let treg = app.session.count(0, app.session.tree(0).find(&["Treg"]).unwrap());
    assert!((treg as f64 - 375.0).abs() < 25.0, "a quarter of 1500 events are Treg: {treg}");
    // drag a rectangle over the whole embedding with the real event path -> everything pooled becomes a region
    app.disc.tool = Tool::Rectangle;
    settle(&mut app, &ctx);
    let plot = app.disc.plot_rect.expect("embedding drawn");
    let (a, b) = (Pos2::new(plot.left() + 4.0, plot.top() + 4.0), Pos2::new(plot.right() - 4.0, plot.bottom() - 4.0));
    pointer(&mut app, &ctx, vec![egui::Event::PointerMoved(a)]);
    pointer(&mut app, &ctx, vec![button(a, true)]);
    pointer(&mut app, &ctx, vec![egui::Event::PointerMoved(b)]);
    pointer(&mut app, &ctx, vec![button(b, false)]);
    frame(&mut app, &ctx);
    assert!(app.status.contains("Region 1"), "{}", app.status);
    let region = app.session.count(0, app.session.tree(0).find(&["Region 1"]).unwrap());
    assert_eq!(region, 500, "all pooled events of sample 0 fall inside a full-plot rectangle");
}

#[test]
fn the_map_is_coloured_by_hand_gated_populations_and_follows_gate_changes() {
    let ctx = egui::Context::default();
    let mut app = marker_app();
    // gate CD3+ CD4+ cells in sample 0 (two of its four cell types: half its events)
    let w = app.open_tab(0, GateTree::ROOT).unwrap();
    settle(&mut app, &ctx);
    let (xc, yc) = (app.session.window(w).unwrap().x_chan.clone(), app.session.window(w).unwrap().y_chan.clone());
    assert_eq!((xc.as_str(), yc.as_str()), ("CD3-A", "CD4-A"));
    // gate corners are in the window's display scale: convert the raw limits
    let disp = |app: &App, w: u64, x: f64, y: f64| {
        let win = app.session.window(w).unwrap();
        (win.x_scale.build().unwrap().forward(x), win.y_scale.build().unwrap().forward(y))
    };
    let ((x0, y0), (x1, y1)) = (disp(&app, w, 500.0, 500.0), disp(&app, w, 3000.0, 3000.0));
    app.session.commit_shape(w, &Shape::Rect { x0, x1, y0, y1 }, "T helper").unwrap();
    app.set_module(Module::DimReduction);
    settle(&mut app, &ctx);
    app.disc.per_sample = 400;
    app.disc_run_embedding();
    wait_for(&mut app, &ctx, "the map", |a| a.disc.emb.is_some());
    app.disc.color = discover_view::ColorBy::Population;
    settle(&mut app, &ctx);
    let (_, names, labels) = app.disc.pop_labels.clone().expect("labels computed for the map");
    assert_eq!(names, vec!["T helper"]);
    let input = app.disc.input.clone().unwrap();
    // the app draws new gates on every sample by default: one population, matched by path across both samples
    let in_gate = (0..input.n()).filter(|&i| labels[i] == Some(0)).count();
    assert!((in_gate as f64 - 400.0).abs() < 30.0, "half of the 800 pooled events: {in_gate}");
    assert!(input.rows.iter().zip(&labels).any(|(r, l)| r.0 == 1 && l.is_some()), "sample 1's events are labelled too");

    // a child gate takes over (deepest population wins), and the map follows without being made again
    let w2 = app.open_tab(0, app.session.tree(0).find(&["T helper"]).unwrap()).unwrap();
    {
        let win = app.session.window_mut(w2).unwrap();
        win.x_chan = "FoxP3-A".into();
        win.y_chan = "CD8-A".into();
    }
    let ((x0, y0), (x1, y1)) = (disp(&app, w2, 500.0, -1000.0), disp(&app, w2, 3000.0, 3000.0));
    app.session.commit_shape(w2, &Shape::Rect { x0, x1, y0, y1 }, "Treg").unwrap();
    app.set_module(Module::DimReduction);
    settle(&mut app, &ctx);
    let (_, names, labels) = app.disc.pop_labels.clone().unwrap();
    assert_eq!(names.len(), 2);
    let treg = names.iter().position(|n| n == "T helper ▸ Treg").expect("child path");
    let n_treg = labels.iter().filter(|l| **l == Some(treg)).count();
    assert!((n_treg as f64 - 200.0).abs() < 30.0, "a quarter of the pooled events: {n_treg}");
}

#[test]
fn a_map_can_be_made_on_the_logicle_scale_and_says_so() {
    let ctx = egui::Context::default();
    let mut app = marker_app();
    app.set_module(Module::DimReduction);
    settle(&mut app, &ctx);
    app.disc.logicle = true;
    app.disc.per_sample = 300;
    app.disc_run_embedding();
    wait_for(&mut app, &ctx, "the map", |a| a.disc.emb.is_some());
    let input = app.disc.input.clone().unwrap();
    assert_eq!(input.request.transform, embed::FeatureTransform::Logicle);
    // logicle puts the whole instrument range on 0..1; arcsinh(150) would give values up to ~3
    assert!(input.feats.iter().all(|v| (-0.2..=1.0).contains(v)), "logicle units");
    let s = app.session.sample(input.rows[0].0);
    let col = s.channel_index(&input.request.features[0]).unwrap();
    let raw = s.events[input.rows[0].1 as usize * s.channels.len() + col] as f64;
    assert_eq!(input.feats[0], embed::FeatureTransform::Logicle.apply(raw));
}

#[test]
fn clusters_are_named_by_marker_and_dead_cell_removal_never_takes_a_marker_channel() {
    let ctx = egui::Context::default();
    let mut app = marker_app();
    app.set_module(Module::Clustering);
    settle(&mut app, &ctx);
    // CD4-A carries the marker name "Helper" (a cluster of CD3+ CD4+ cells is named from two markers)
    app.session.set_marker("CD4-A", Some("Helper"));
    app.disc.per_sample = 500;
    app.disc.cluster_method = embed::ClusterMethod::KMeans;
    app.disc.k = 4;
    app.disc_run_clustering();
    wait_for(&mut app, &ctx, "the clustering", |a| a.disc.clus.is_some());
    settle(&mut app, &ctx);
    let names = app.disc.names.join(" | ");
    assert!(names.contains("Helper+"), "the marker name is used: {names}");
    assert!(!names.contains("CD4+"), "not the channel name: {names}");

    // none of these channels is a viability dye: ticking 'Dead cells' must not pick one, and pooling refuses
    app.disc.clean.dead = Some(crate::qc_clean::DeadSpec { channel: String::new(), threshold: None });
    assert!(!app.disc_pool_only());
    assert!(app.status.contains("viability-dye channel"), "{}", app.status);
    // a channel a sample does not have is reported, not silently skipped
    app.disc.clean.dead = Some(crate::qc_clean::DeadSpec { channel: "Zombie-A".into(), threshold: None });
    assert!(app.disc_pool_only());
    assert!(app.session.log.iter().any(|l| l.contains("has no channel Zombie-A") && l.contains("NOT removed")), "{:?}", app.session.log);
}

#[test]
fn scatter_channels_can_be_chosen_as_markers_and_min_max_scaling_is_offered() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    app.set_module(Module::Clustering);
    settle(&mut app, &ctx);
    let f = app.disc.features.clone();
    assert!(f.iter().any(|(c, on)| c == "FSC-A" && !on), "scatter offered, unticked: {f:?}");
    assert!(f.iter().any(|(c, on)| c == "CD3-A" && *on), "fluorescence ticked: {f:?}");
    assert!(f.iter().position(|(c, _)| c == "CD3-A") < f.iter().position(|(c, _)| c == "FSC-A"), "markers first");
    app.disc.minmax = true;
    app.disc.cluster_method = embed::ClusterMethod::KMeans;
    app.disc.k = 2;
    app.disc.per_sample = 500;
    app.disc_run_clustering();
    wait_for(&mut app, &ctx, "the clustering", |a| a.disc.clus.is_some());
}

#[test]
fn bayesian_and_flowgrid_clustering_run_from_the_screen_and_say_what_they_decided() {
    let ctx = egui::Context::default();
    let mut app = marker_app();
    app.set_module(Module::Clustering);
    settle(&mut app, &ctx);
    app.disc.per_sample = 1000;
    for (method, word) in [(embed::ClusterMethod::Bayesian, "offered components"), (embed::ClusterMethod::EMeans, "starts of 5 passes"), (embed::ClusterMethod::FlowGrid, "noise"), (embed::ClusterMethod::Leiden, "every community is connected"), (embed::ClusterMethod::Hdbscan, "membership strength")] {
        app.disc.cluster_method = method;
        app.disc.k = 4;
        app.disc.clus = None;
        app.disc_run_clustering();
        wait_for(&mut app, &ctx, "the clustering", |a| a.disc.clus.is_some());
        settle(&mut app, &ctx);
        let c = app.disc.clus.as_ref().unwrap();
        assert_eq!(c.actual, method);
        assert!(c.n_clusters >= 3, "{method:?}: {} clusters", c.n_clusters);
        assert!(app.status.contains(word), "{method:?}: {}", app.status);
        assert_eq!(c.confidence.is_some(), method == embed::ClusterMethod::Bayesian);
        // the Jobs tab keeps the run with the backend asked for and the one that ran, the same as run_clustering says
        let row = app.agent.jobs.last().unwrap();
        assert_eq!((row.requested.as_deref(), row.actual.as_deref(), row.by), (Some(c.requested.label()), Some(c.actual.label()), None));
        assert!(!row.fell_back());
    }
}

#[test]
fn clustering_screen_shows_the_heat_map_and_pools_on_its_own() {
    let ctx = egui::Context::default();
    let mut app = marker_app();
    app.set_module(Module::Clustering);
    settle(&mut app, &ctx);
    app.disc.per_sample = 500;
    app.disc.cluster_method = embed::ClusterMethod::PhenoGraph;
    app.disc_run_clustering(); // pools first, then clusters
    wait_for(&mut app, &ctx, "the clustering", |a| a.disc.clus.is_some());
    assert!(app.disc.input.is_some() && app.disc.emb.is_none(), "no embedding was needed");
    settle(&mut app, &ctx);
    let res = app.disc.clus.as_ref().unwrap();
    assert_eq!((res.requested, res.actual), (embed::ClusterMethod::PhenoGraph, embed::ClusterMethod::PhenoGraph));
    assert!(res.n_clusters >= 4);
    // PhenoGraph places the events that were not pooled by a vote of their nearest pooled events
    assert!(res.model.as_ref().unwrap().how().contains("nearest pooled events"));
    app.disc.picked = vec![true; res.n_clusters];
    app.disc_approve_clusters(embed::Scope::FullFile);
    assert!(app.status.contains("whole files"), "{}", app.status);
}

/// `marker_app` plus three control tubes for FoxP3: unstained (every marker negative), an FMO (FoxP3 negative,
/// the rest as in the samples) and a FoxP3 single stain (a quarter positive).
fn controls_app() -> App {
    let mut app = marker_app();
    let gauss = |rng: &mut Rng| {
        let (u1, u2) = (rng.next_f64().max(1e-300), rng.next_f64());
        (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos()
    };
    let raw = |centre: f64, z: f64| ((centre + 0.5 * z) * 150.0 * 1.2 + 40.0) as f32;
    for (k, name) in ["Unstained.fcs", "FMO FoxP3.fcs", "FoxP3 single.fcs"].iter().enumerate() {
        let mut rng = Rng::new(90 + k as u64);
        let mut ev = Vec::new();
        for i in 0..2000 {
            for m in 0..4 {
                let centre = match (k, m) {
                    (0, _) | (1, 3) => 0.0,
                    (1, _) => if i % 2 == 0 { 5.0 } else { 0.0 },
                    (2, 3) => if i % 4 == 0 { 5.0 } else { 0.0 },
                    _ => 0.0,
                };
                ev.push(raw(centre, gauss(&mut rng)));
            }
        }
        app.session.add_sample(LoadedSample::synthetic(name, &["CD3-A", "CD4-A", "CD8-A", "FoxP3-A"], vec![1e5; 4], ev));
    }
    app
}

#[test]
fn a_threshold_is_set_against_the_controls_by_auto_or_by_clicking_and_survives_a_new_pool() {
    let ctx = egui::Context::default();
    let mut app = controls_app();
    app.set_module(Module::Clustering);
    settle(&mut app, &ctx);
    // pool only the two stained samples
    app.disc.sel = vec![true, true, false, false, false];
    app.disc.per_sample = 800;
    assert!(app.disc_pool_only(), "{}", app.status);
    assert!(!app.disc.thresholds.contains_key("FoxP3-A"), "no threshold until one is set");
    assert!(app.disc.from_controls("FoxP3-A").is_none());

    app.open_positivity("FoxP3-A");
    // roles guessed from the names: the unstained tube, the only FMO tube; single stains are never guessed
    assert_eq!(&app.disc.pos.roles[2..], &[crate::positivity::Role::Unstained, crate::positivity::Role::Fmo, crate::positivity::Role::Ignore]);
    app.disc.pos.roles[4] = crate::positivity::Role::SingleStain;
    settle(&mut app, &ctx);
    let traces = app.disc.pos.traces();
    assert_eq!(traces.len(), 3, "three controls read");
    assert!(traces.iter().all(|t| t.values.len() == 2000 && t.note.is_none()));

    // Auto: the 99th percentile of the FMO (preferred to the unstained tube), in the map's units
    let fmo_vals = traces.iter().find(|t| t.role == crate::positivity::Role::Fmo).unwrap().values.clone();
    let single = traces.iter().find(|t| t.role == crate::positivity::Role::SingleStain).unwrap().values.clone();
    let (v, basis) = crate::positivity::auto_threshold(traces, crate::positivity::Auto::Percentile(99.0)).unwrap();
    assert!((v - sf_core::stats::percentile(&fmo_vals, 99.0)).abs() < 1e-12 && basis.contains("FMO FoxP3"), "{basis}");
    // about a quarter of the single stain is above it, about 1 % of the FMO
    assert!((crate::positivity::percent_above(&single, v) - 25.0).abs() < 2.0);
    assert!((crate::positivity::percent_above(&fmo_vals, v) - 1.0).abs() < 0.2);

    // a click in the middle of the plot moves the line there and says it was set by eye
    let r = app.disc.pos.plot_rect.expect("the plot is drawn");
    let (lo, hi) = app.disc.pos.plot_range;
    pointer(&mut app, &ctx, vec![egui::Event::PointerMoved(r.center()), button(r.center(), true)]);
    pointer(&mut app, &ctx, vec![button(r.center(), false)]);
    assert!((app.disc.pos.value - (lo + hi) / 2.0).abs() < (hi - lo) * 0.01, "{} vs {}", app.disc.pos.value, (lo + hi) / 2.0);
    assert!(app.disc.pos.basis.starts_with("set by eye against"), "{}", app.disc.pos.basis);

    // apply the Auto value
    app.disc.pos.value = v;
    app.disc.pos.basis = basis.clone();
    app.positivity_apply().unwrap();
    assert_eq!(app.disc.thresholds["FoxP3-A"], v);
    assert!(app.disc.thr_basis["FoxP3-A"].starts_with("controls"));
    assert_eq!(app.disc.from_controls("FoxP3-A").unwrap().basis, basis);
    settle(&mut app, &ctx);

    // a new pool with the same transform keeps it; a different transform does not (other units)
    assert!(app.disc_pool_only());
    assert_eq!(app.disc.thresholds["FoxP3-A"], v);
    app.disc.cofactor = 500.0;
    assert!(app.disc_pool_only());
    assert!(!app.disc.thresholds.contains_key("FoxP3-A"), "other units: not carried over, and nothing guessed instead");
    assert!(app.disc.from_controls("FoxP3-A").is_none());

    // without a negative control it cannot be applied
    app.open_positivity("FoxP3-A");
    app.disc.pos.roles = vec![crate::positivity::Role::Ignore; 5];
    app.disc.pos.roles[4] = crate::positivity::Role::SingleStain;
    settle(&mut app, &ctx);
    assert!(app.positivity_apply().unwrap_err().contains("unstained or FMO"));
}

#[test]
fn a_matrix_in_the_editor_is_checked_by_residual_correlation_and_a_before_after_picture() {
    let ctx = egui::Context::default();
    let mut app = App::new();
    let mut ev = Vec::new();
    for i in 0..4000 {
        let fitc = (i % 100) as f32 * 100.0;
        ev.extend([50_000.0, 20_000.0, fitc, ((i * 37) % 50) as f32 + 0.15 * fitc]);
    }
    app.session.add_sample(LoadedSample::synthetic("FITC single.fcs", &["FSC-A", "SSC-A", "FITC-A", "PE-A"], vec![262_144.0; 4], ev));
    app.set_module(Module::Compensation);
    settle(&mut app, &ctx);
    // the editor starts from the identity: the residual check finds the spill
    app.comp_run_residual(0);
    let (_, r) = app.comp.residual.clone().unwrap();
    let r = r.unwrap();
    assert_eq!(r.flagged.len(), 1);
    assert_eq!(r.flagged[0].verdict(), "under-compensated");
    settle(&mut app, &ctx);
    let before_key = app.comp_check_key(0);
    // edit the matrix by hand (FITC -> PE 15 %): the old result is marked out of date, a new run is clean
    let mut m = app.comp.matrix_for_test().unwrap();
    let k = m.detectors.len();
    let (fi, pi) = (m.detectors.iter().position(|d| d == "FITC-A").unwrap(), m.detectors.iter().position(|d| d == "PE-A").unwrap());
    m.spill[fi * k + pi] = 0.15;
    app.comp.use_matrix(m, vec![]);
    assert_ne!(app.comp_check_key(0), before_key);
    settle(&mut app, &ctx);
    app.comp_run_residual(0);
    assert!(app.comp.residual.as_ref().unwrap().1.as_ref().unwrap().flagged.is_empty());
    assert_eq!((app.comp.prev_x.as_str(), app.comp.prev_y.as_str()), ("FITC-A", "PE-A"), "the picture defaults to the first two detectors");
}

#[test]
fn compensation_is_computed_from_the_real_controls_and_applied_through_the_screen() {
    let dir = sf_fcs::test_assets().join("fcs/multi stain");
    if !dir.join("fitc alone.fcs").exists() {
        eprintln!("SKIPPED: fixtures missing");
        return;
    }
    let ctx = egui::Context::default();
    let mut app = App::new();
    let files: Vec<std::path::PathBuf> = ["fitc alone", "pe alone", "apc alone", "AF700 alone", "bv421 alone", "bv711 alone", "multistain-bv421-pe-fitc-apc-bv711-AF700"].iter().map(|n| dir.join(format!("{n}.fcs"))).collect();
    app.load_files(&files);
    assert_eq!(app.session.samples().len(), 7);
    app.set_module(Module::Compensation);
    settle(&mut app, &ctx);
    assert!(app.compensation_from_controls(), "{}", app.status);
    settle(&mut app, &ctx);
    // apply to every sample and look at the compensated channels through the session
    let m = app.comp.matrix_for_test().expect("matrix computed");
    assert_eq!(m.detectors.len(), 6);
    let failed = app.session.set_compensation_all(&m, sf_core::compensation::Mode::Standard);
    assert!(failed.is_empty(), "{failed:?}");
    assert!(app.session.sample(6).channel_index("Comp-APC-A").is_some());
    settle(&mut app, &ctx);
}

#[test]
fn spectral_screen_builds_signatures_and_unmixes_real_controls() {
    let dir = sf_fcs::test_assets().join("fcs/multi stain");
    if !dir.join("fitc alone.fcs").exists() {
        eprintln!("SKIPPED: fixtures missing");
        return;
    }
    let ctx = egui::Context::default();
    let mut app = App::new();
    let files: Vec<std::path::PathBuf> = ["fitc alone", "pe alone", "apc alone", "AF700 alone", "bv421 alone", "bv711 alone", "unstained", "multistain-bv421-pe-fitc-apc-bv711-AF700"].iter().map(|n| dir.join(format!("{n}.fcs"))).collect();
    app.load_files(&files);
    app.set_module(Module::Spectral);
    settle(&mut app, &ctx); // guesses the roles from the file names
    assert!(matches!(app.spec.roles[0], spectral_view::Assign::Single(ref l) if l == "FITC"));
    assert!(app.spec.roles[6] == spectral_view::Assign::Unstained);
    assert!(app.spec.roles[7] == spectral_view::Assign::None, "the stained sample is not a control");
    app.spec.af_k = 0;
    app.spectral_build().unwrap();
    settle(&mut app, &ctx);
    let m = app.spec.model.as_ref().unwrap();
    assert_eq!((m.f(), m.d()), (6, 6));
    assert!(m.qc.condition.is_finite());
    app.spectral_unmix(&[7]);
    settle(&mut app, &ctx);
    assert!(app.session.sample(7).channel_index("Unmix-FITC").is_some() && app.session.sample(7).channel_index("Unmix-Residual").is_some());
    assert!(app.spec.log[0].contains("median residual"), "{:?}", app.spec.log);
    // the unmixed channels are ordinary channels: they open on a plot axis and Dim. Reduction picks them up
    let w = app.session.open_population(7, GateTree::ROOT).unwrap();
    app.session.window_mut(w).unwrap().x_chan = "Unmix-FITC".into();
    app.session.window_mut(w).unwrap().y_chan = "Unmix-PE".into();
    assert!(app.session.window_points(w).unwrap().len() > 1000);
    assert!(discover_view::default_features(app.session.sample(7)).iter().all(|c| c.starts_with("Unmix-")));
    // the unmixed plot opens on request, and the non-negative method never reports a negative amount
    app.open_unmixed_plot(7, true).unwrap();
    settle(&mut app, &ctx);
    app.spec.method = sf_core::spectral::Method::Nnls;
    app.spectral_unmix(&[7]);
    settle(&mut app, &ctx);
    let smp = app.session.sample(7);
    let (d, c) = (smp.channels.len(), smp.channel_index("Unmix-FITC").unwrap());
    assert!((0..smp.n_events).all(|r| smp.events[r * d + c] >= 0.0), "NNLS: no negative FITC");
    assert!(app.spec.log[0].contains("median residual"), "{:?}", app.spec.log);
    // errors are shown, not swallowed
    app.spec.roles = vec![spectral_view::Assign::None; 8];
    assert!(app.spectral_build().unwrap_err().contains("at least two"));
}

// ---- cell cycle, proliferation, apoptosis screens ---------------------------------------------------------

#[test]
fn analysis_screens_run_on_the_real_annexin_and_dna_files_and_show_honest_results() {
    let base = sf_fcs::test_assets().join("fcs");
    if !base.join("dual stain/annexin alone.fcs").exists() {
        eprintln!("SKIPPED: fixtures missing");
        return;
    }
    let ctx = egui::Context::default();
    let mut app = App::new();
    app.load_files(&[base.join("dual stain/annexin alone.fcs"), base.join("single stain/single-stain-pe.fcs")]);
    assert_eq!(app.session.samples().len(), 2);

    // apoptosis on the Annexin file: channels guessed (FL1 = Annexin, FL2 = viability), numbers equal the engine's
    app.set_module(Module::Apoptosis);
    settle(&mut app, &ctx);
    assert_eq!((app.ana.annexin_channel.as_str(), app.ana.pi_channel.as_str()), ("FL1-A", "FL2-A"));
    app.run_apoptosis();
    let (_, r, pts) = app.ana.apop.as_ref().expect(&app.status);
    assert!((r.quadrants.live - 78.32).abs() < 0.011 && (r.quadrants.necrotic - 14.84).abs() < 0.011, "{:?}", r.quadrants);
    assert_eq!(pts.len(), r.n, "the plot shows every event, as the graphs do");
    settle(&mut app, &ctx); // the plot and tables draw
    // the same channel twice is refused with a message, not run
    app.ana.pi_channel = app.ana.annexin_channel.clone();
    app.run_apoptosis();
    assert!(app.status.contains("two different channels"), "{}", app.status);

    // cell cycle on the PI channel of the second file; the poor fit is reported, not hidden
    app.set_module(Module::CellCycle);
    app.ana.sample = 1;
    settle(&mut app, &ctx);
    assert_eq!(app.ana.cycle_channel, "PI-A");
    app.run_cell_cycle();
    let (label, r) = app.ana.cycle.as_ref().expect(&app.status);
    assert!(label.contains("single-stain-pe.fcs"));
    assert!((r.g1_pct + r.s_pct + r.g2_pct - 100.0).abs() < 1e-9);
    assert!(r.r2 < 0.8, "this PE tube is not a DNA histogram, so the screen must warn (R2 {})", r.r2);
    settle(&mut app, &ctx);
    // a population that does not exist in the sample is an error, not a silent fall back to all events
    app.ana.restrict = vec!["Nope".into()];
    app.run_cell_cycle();
    assert!(app.status.contains("does not exist"), "{}", app.status);
    assert!(app.ana.cycle.is_none());
    app.ana.restrict.clear();

    // proliferation on a channel without dilution peaks must say so or return a result, never panic
    app.set_module(Module::Proliferation);
    settle(&mut app, &ctx);
    app.ana.prolif_channel = "PI-A".into();
    app.run_proliferation();
    settle(&mut app, &ctx);
    assert!(app.ana.prolif.is_some() || !app.status.is_empty());
}

// ---- stats comparison and kinetic screens -----------------------------------------------------------------

fn multi_stain_app(n: usize) -> Option<App> {
    let dir = sf_fcs::test_assets().join("fcs/multi stain");
    let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(&dir).ok()?.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.extension().map_or(false, |x| x == "fcs")).collect();
    files.sort();
    files.truncate(n);
    if files.len() < n {
        eprintln!("SKIPPED: fixtures missing");
        return None;
    }
    let mut app = App::new();
    app.load_files(&files);
    Some(app)
}

#[test]
fn stats_comparison_screen_matches_the_tests_run_directly_and_reports_what_it_dropped() {
    let Some(mut app) = multi_stain_app(8) else { return };
    let ctx = egui::Context::default();
    app.set_module(Module::StatsComparison);
    settle(&mut app, &ctx);
    // nothing assigned: a clear message
    app.run_comparison();
    assert!(app.status.contains("at least 2 groups"), "{}", app.status);
    // two groups of four, median of the first fluorescence channel of all events
    for i in 0..8 {
        app.cmp.groups[i] = if i < 4 { "A".into() } else { "B".into() };
    }
    app.cmp.metric = crate::stats_table::Metric::COMMON.iter().position(|m| *m == crate::stats_table::Metric::Median).unwrap();
    app.run_comparison();
    let (label, c) = app.cmp.result.clone().expect(&app.status);
    assert!(label.contains("All Events") && label.contains("Median"), "{label}");
    assert_eq!(c.test, "Mann-Whitney U");
    let (a, b) = (c.groups[0].values.clone(), c.groups[1].values.clone());
    let mut all: Vec<f64> = a.iter().chain(&b).copied().collect();
    all.sort_by(|x, y| x.total_cmp(y));
    let ties = all.windows(2).any(|w| w[0] == w[1]);
    assert_eq!(c.method, if ties { "asymptotic" } else { "exact" }, "SciPy's auto rule: exact for 4 v 4 only without ties; values {all:?}");
    assert_eq!((a.len(), b.len()), (4, 4));
    let direct = sf_core::htest::mann_whitney_u(&a, &b).unwrap();
    assert_eq!(c.p, direct.p, "the screen reports exactly what the test returns on the same numbers");
    // each value really is the median of that channel in that sample
    let ch = app.cmp.channel.clone();
    let m0 = app.session.population_values(0, GateTree::ROOT, &ch).unwrap();
    assert!((a[0] - sf_core::stats::percentile(&m0, 50.0)).abs() < 1e-9);
    // the value column beside each sample shows exactly the numbers the test used
    assert_eq!(app.cmp.values.iter().take(4).map(|v| v.unwrap()).collect::<Vec<_>>(), a);
    settle(&mut app, &ctx);
    // three groups -> Kruskal-Wallis
    for i in 6..8 {
        app.cmp.groups[i] = "C".into();
    }
    app.run_comparison();
    assert!(app.cmp.result.as_ref().unwrap().1.test.starts_with("Kruskal-Wallis"));
    // a population only some samples have is reported as dropped, not treated as zero
    app.cmp.restrict = vec!["Nope".into()];
    app.run_comparison();
    assert!(app.cmp.result.is_none() && app.status.contains("at least 2 groups"), "{}", app.status);
    // pairing needs equal group sizes (three or more paired groups are a subjects x conditions table: Friedman)
    app.cmp.restrict.clear();
    app.cmp.paired = true;
    app.run_comparison();
    assert!(app.status.contains("equal group sizes"), "{}", app.status);
    for i in 0..8 {
        app.cmp.groups[i] = ["A", "B"][i % 2].into();
    }
    app.run_comparison();
    assert_eq!(app.cmp.result.as_ref().expect(&app.status).1.test, "Wilcoxon signed-rank (paired)", "two paired groups of four");
}

#[test]
fn kinetic_screen_uses_the_real_time_channel_and_names_the_samples_it_skips() {
    let Some(mut app) = multi_stain_app(6) else { return };
    let ctx = egui::Context::default();
    app.set_module(Module::Kinetic);
    settle(&mut app, &ctx);
    assert_eq!(app.cmp.k_time, "Time");
    for i in 0..6 {
        app.cmp.groups[i] = if i % 2 == 0 { "even".into() } else { "odd".into() };
    }
    app.cmp.k_bins = 40;
    app.run_kinetics();
    let run = app.cmp.k_result.as_ref().expect(&app.status);
    assert_eq!(run.series.len(), 2);
    assert_eq!(run.series[0].n_samples + run.series[1].n_samples, 6);
    assert_eq!(run.series[0].times.len(), 40);
    assert!(run.skipped.is_empty());
    assert!(run.series[0].mfi.iter().any(|v| v.is_finite()));
    settle(&mut app, &ctx);
    // a sample without a Time channel is listed as skipped, not silently dropped from the average
    app.session.add_sample(LoadedSample::synthetic("notime.fcs", &["FITC-A"], vec![1e5], vec![1.0, 2.0, 3.0]));
    settle(&mut app, &ctx);
    app.cmp.k_sel = vec![true; 7];
    app.run_kinetics();
    let run = app.cmp.k_result.as_ref().expect(&app.status);
    assert_eq!(run.skipped.len(), 1);
    assert!(run.skipped[0].starts_with("notime.fcs"), "{:?}", run.skipped);
    assert_eq!(run.series.iter().map(|s| s.n_samples).sum::<usize>(), 6);
    // a population that does not exist: skipped with the reason, not an empty curve
    app.cmp.k_time = "Time".into();
    app.cmp.restrict = vec!["Nope".into()];
    app.run_kinetics();
    assert!(app.cmp.k_result.is_none());
}

// ---- moving and resizing gates -------------------------------------------------------------------------------

fn gate_of(app: &App, node: usize) -> Gate {
    match app.session.tree(0).kind(node).unwrap() {
        NodeKind::Gate(g) => g.clone(),
        k => panic!("{k:?}"),
    }
}

/// Press at `a`, drag through a few intermediate points to `b`, release.
fn drag(app: &mut App, ctx: &egui::Context, a: Pos2, b: Pos2) {
    pointer(app, ctx, vec![egui::Event::PointerMoved(a)]);
    pointer(app, ctx, vec![button(a, true)]);
    for k in 1..=4 {
        let t = k as f32 / 4.0;
        pointer(app, ctx, vec![egui::Event::PointerMoved(Pos2::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t))]);
    }
    pointer(app, ctx, vec![button(b, false)]);
    frame(app, ctx);
}

#[test]
fn ctrl_arrows_nudge_the_selected_gate_by_a_fraction_of_the_axis_and_each_nudge_undoes() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    let (w, plot) = ready_tab(&mut app, &ctx);
    let at = |fx: f32, fy: f32| Pos2::new(plot.left() + fx * plot.width(), plot.top() + fy * plot.height());
    app.session.window_mut(w).unwrap().tool = Tool::Rectangle;
    settle(&mut app, &ctx);
    drag(&mut app, &ctx, at(0.25, 0.75), at(0.60, 0.30));
    let g = *app.session.tree(0).children(GateTree::ROOT).unwrap().last().unwrap();
    let before = gate_of(&app, g);
    // nothing selected: says so and changes nothing
    app.session.selected = None;
    app.nudge_gate(w, 0.02, 0.0, 0.0);
    assert!(app.status.contains("Select a gate"), "{}", app.status);
    assert_eq!(gate_of(&app, g), before);
    app.session.selected = Some((0, g));
    let r = app.ws.graphs[&w].range.unwrap();
    app.nudge_gate(w, 0.02, -0.004, 1.0);
    let after = gate_of(&app, g);
    for (a, b) in after.xs.iter().zip(&before.xs) {
        assert!((a - b - 0.02 * (r.x1 - r.x0)).abs() < 1e-9);
    }
    for (a, b) in after.ys.iter().zip(&before.ys) {
        assert!((a - b + 0.004 * (r.y1 - r.y0)).abs() < 1e-9);
    }
    assert!(app.status.contains("Moved"), "{}", app.status);
    assert!(app.session.undo(0));
    assert_eq!(gate_of(&app, g), before);
}

#[test]
fn a_gate_is_moved_and_resized_with_the_pointer_and_each_edit_is_one_undo_step() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    let (w, plot) = ready_tab(&mut app, &ctx);
    let range = app.ws.graphs[&w].range.unwrap();
    let map = Mapper { rect: plot, range };
    let at = |fx: f32, fy: f32| Pos2::new(plot.left() + fx * plot.width(), plot.top() + fy * plot.height());
    app.session.window_mut(w).unwrap().tool = Tool::Rectangle;
    settle(&mut app, &ctx);
    drag(&mut app, &ctx, at(0.25, 0.75), at(0.60, 0.30));
    let kid = children(&app)[0];
    let g0 = gate_of(&app, kid);
    let n0 = app.session.count(0, kid);
    app.session.window_mut(w).unwrap().tool = Tool::Pointer;
    settle(&mut app, &ctx);
    let undo_depth = |app: &App| (0..50).filter(|_| false).count() + usize::from(app.session.can_undo(0));
    assert_eq!(undo_depth(&app), 1);

    // ---- move: grab the body and drag right and up
    let (dx_px, dy_px) = (0.20 * plot.width(), -0.10 * plot.height());
    let centre = at(0.425, 0.525);
    drag(&mut app, &ctx, centre, Pos2::new(centre.x + dx_px, centre.y + dy_px));
    let g1 = gate_of(&app, kid);
    let (ddx, ddy) = (map.to_data(Pos2::new(centre.x + dx_px, centre.y + dy_px)).0 - map.to_data(centre).0, map.to_data(Pos2::new(centre.x + dx_px, centre.y + dy_px)).1 - map.to_data(centre).1);
    for (a, b) in g1.xs.iter().zip(&g0.xs) {
        assert!((a - b - ddx).abs() < 1e-6 * ddx.abs().max(1.0), "x shifted by the drag: {:?} -> {:?}", g0.xs, g1.xs);
    }
    for (a, b) in g1.ys.iter().zip(&g0.ys) {
        assert!((a - b - ddy).abs() < 1e-6 * ddy.abs().max(1.0), "y shifted by the drag: {:?} -> {:?}", g0.ys, g1.ys);
    }
    assert!(app.status.contains("events"), "{}", app.status);
    assert_ne!(app.session.count(0, kid), 0);
    // the view did not pan while a gate was being moved
    assert_eq!(app.ws.graphs[&w].range.unwrap(), range, "dragging a gate must not pan the plot");

    // ---- resize: drag the right edge handle outward
    let g1b = gate_of(&app, kid);
    let (x1, ym) = (g1b.xs.iter().cloned().fold(f64::NEG_INFINITY, f64::max), (g1b.ys[0] + g1b.ys[1]) / 2.0);
    let handle = map.to_screen((x1, ym));
    drag(&mut app, &ctx, handle, Pos2::new(handle.x + 0.15 * plot.width(), handle.y));
    let g2 = gate_of(&app, kid);
    let (old_w, new_w) = (g1b.xs[1].max(g1b.xs[0]) - g1b.xs[0].min(g1b.xs[1]), g2.xs[1] - g2.xs[0]);
    assert!(new_w > old_w * 1.3, "width grew from {old_w} to {new_w}");
    assert!((g2.xs[0] - g1b.xs[0].min(g1b.xs[1])).abs() < 1e-9, "the left edge stayed put");
    assert_eq!(g2.ys, g1b.ys, "a vertical edge does not touch y");

    // ---- each edit is one undo step, and undo restores the exact gate
    assert!(app.session.undo(0));
    assert_eq!(gate_of(&app, kid), g1b);
    assert!(app.session.undo(0));
    assert_eq!(gate_of(&app, kid), g0);
    assert_eq!(app.session.count(0, kid), n0);
    assert!(app.session.redo(0) && app.session.redo(0));
    assert_eq!(gate_of(&app, kid), g2);

    // ---- Esc cancels a drag in progress
    let before = gate_of(&app, kid);
    let c = map.to_screen(((before.xs[0] + before.xs[1]) / 2.0, (before.ys[0] + before.ys[1]) / 2.0));
    pointer(&mut app, &ctx, vec![egui::Event::PointerMoved(c)]);
    pointer(&mut app, &ctx, vec![button(c, true)]);
    pointer(&mut app, &ctx, vec![egui::Event::PointerMoved(Pos2::new(c.x + 60.0, c.y))]);
    pointer(&mut app, &ctx, vec![egui::Event::PointerMoved(Pos2::new(c.x + 90.0, c.y))]);
    pointer(&mut app, &ctx, vec![key(egui::Key::Escape, false, false)]);
    pointer(&mut app, &ctx, vec![button(Pos2::new(c.x + 90.0, c.y), false)]);
    frame(&mut app, &ctx);
    assert_eq!(gate_of(&app, kid), before, "Esc abandons the move");

    // ---- dragging empty space still pans
    let empty = at(0.9, 0.1);
    let r0 = app.ws.graphs[&w].range.unwrap();
    drag(&mut app, &ctx, empty, Pos2::new(empty.x - 80.0, empty.y + 40.0));
    let r1 = app.ws.graphs[&w].range.unwrap();
    assert!(r1.x0 > r0.x0, "the plot panned: {r0:?} -> {r1:?}");
    assert_eq!(gate_of(&app, kid), before, "the gate was not touched by a pan");
}

// ---- cross-sample and classifier screens -------------------------------------------------------------------------

#[test]
fn cross_sample_and_classifier_work_on_real_samples_with_an_applied_gate() {
    let Some(mut app) = multi_stain_app(8) else { return };
    let ctx = egui::Context::default();
    // one gate drawn on sample 0 and applied to every sample
    let w = app.open_tab(0, GateTree::ROOT).unwrap();
    settle(&mut app, &ctx);
    app.session.window_mut(w).unwrap().x_scale = ScaleSpec::Identity;
    app.session.window_mut(w).unwrap().y_scale = ScaleSpec::Identity;
    let r = app.ws.graphs[&w].range.unwrap();
    let kid = app.session.commit_shape(w, &Shape::Rect { x0: r.x0, x1: (r.x0 + r.x1) / 2.0, y0: r.y0, y1: r.y1 }, "Left half").unwrap();
    assert_eq!(app.session.apply_to_all(0, kid).unwrap(), 7);

    // nothing computed yet: a clear message
    app.set_module(Module::CrossSample);
    settle(&mut app, &ctx);
    app.xs.sel = vec![false; 8];
    app.run_cross_sample();
    assert!(app.status.contains("Tick at least one sample"), "{}", app.status);
    app.xs.sel = vec![true; 8];
    app.run_cross_sample();
    let m = app.xs.matrix.clone().expect(&app.status);
    assert_eq!((m.populations.len(), m.samples.len()), (1, 8));
    for (si, f) in m.freq[0].iter().enumerate() {
        let n = app.session.count(si, app.session.tree(si).find(&["Left half"]).unwrap()) as f64;
        assert!((f - 100.0 * n / app.session.sample(si).n_events as f64).abs() < 1e-9, "sample {si}: {f}");
    }
    assert!(app.xs.drift.as_ref().unwrap().1[0].iter().any(|v| v.is_finite()));
    for tab in [cross_view::Tab::Matrix, cross_view::Tab::Consistency, cross_view::Tab::Radar, cross_view::Tab::Drift] {
        app.xs.tab = tab;
        settle(&mut app, &ctx); // every tab draws, including the 'needs three populations' radar message
    }

    // classifier: no groups -> PCA only; then two groups of four -> forest
    app.set_module(Module::Classifier);
    settle(&mut app, &ctx);
    app.run_classifier();
    let r = app.xs.class.clone().expect(&app.status);
    assert_eq!((r.method.as_str(), r.n_samples, r.n_features), ("PCA", 8, 1));
    for i in 0..8 {
        app.cmp.groups[i] = if i < 4 { "A".into() } else { "B".into() };
    }
    app.run_classifier();
    let r = app.xs.class.clone().expect(&app.status);
    assert!(r.method.starts_with("PCA + Random Forest"), "{}", r.method);
    assert_eq!(r.rf_samples, 8);
    settle(&mut app, &ctx);
    // a group of two is refused with the engine's message
    app.cmp.groups[0] = "C".into();
    app.run_classifier();
    assert!(app.xs.class.is_none() && app.status.contains("at least 3 samples per group"), "{}", app.status);
    // fewer than two samples
    app.xs.sel = vec![false, true, false, false, false, false, false, false];
    app.run_classifier();
    assert!(app.status.contains("at least 2 samples"), "{}", app.status);
}

#[test]
fn cross_sample_without_gates_says_so() {
    let Some(mut app) = multi_stain_app(3) else { return };
    let ctx = egui::Context::default();
    app.set_module(Module::CrossSample);
    settle(&mut app, &ctx);
    app.run_cross_sample();
    assert!(app.status.contains("no gated populations"), "{}", app.status);
    assert!(app.xs.matrix.is_none());
}

// ---- FMO reference lines and the compare strip -------------------------------------------------------------------

fn two_sample_app() -> App {
    let mut app = app_with_sample();
    let mut rng = Rng::new(11);
    // a second sample with the same panel but a shifted CD3 distribution
    let events = (0..3000).flat_map(|_| [(rng.next_f64() * 200_000.0) as f32, (rng.next_f64() * 100_000.0) as f32, (rng.next_f64() * 20_000.0 + 4_000.0) as f32, (rng.next_f64() * 20_000.0 - 500.0) as f32]).collect();
    app.session.add_sample(LoadedSample::synthetic("u.fcs", &["FSC-A", "SSC-A", "CD3-A", "CD4-A"], vec![262_144.0; 4], events));
    app
}

#[test]
fn files_dropped_on_the_window_are_opened() {
    use super::workspace_file::Pending;
    let dir = std::env::temp_dir().join(format!("sf-drop-{}", crate::assist::bridge::new_token()));
    std::fs::create_dir_all(dir.join("inner")).unwrap();
    std::fs::write(dir.join("inner").join("b.csv"), "A,B\n1,2\n3,4\n").unwrap();
    std::fs::write(dir.join("c.csv"), "A,B\n5,6\n7,8\n").unwrap();
    let ctx = egui::Context::default();
    let drop = |app: &mut App, p: std::path::PathBuf| {
        let input = egui::RawInput { dropped_files: vec![egui::DroppedFile { path: Some(p), ..Default::default() }], ..Default::default() };
        let _ = ctx.run(input, |ctx| app.show(ctx));
        for _ in 0..5 {
            let _ = ctx.run(Default::default(), |ctx| app.show(ctx));
        }
    };
    let mut app = App::new();
    drop(&mut app, dir.join("inner").join("b.csv"));
    assert_eq!(app.session.samples().len(), 1, "{}", app.status);
    let saved = dir.join("one.sfw");
    app.write_workspace(&saved).unwrap();
    // a workspace dropped over unsaved work asks first, and nothing is lost meanwhile
    drop(&mut app, dir.join("c.csv"));
    assert_eq!(app.session.samples().len(), 2);
    drop(&mut app, saved.clone());
    assert_eq!((app.file.pending, app.session.samples().len()), (Some(Pending::Open), 2));
    // over an empty window it opens at once
    let mut app = App::new();
    drop(&mut app, saved);
    assert_eq!(app.session.samples().len(), 1, "{}", app.status);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn unsaved_work_is_never_lost_silently() {
    use super::workspace_file::Pending;
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    settle(&mut app, &ctx);
    assert!(app.has_unsaved_changes(), "loaded samples that were never saved are unsaved work");
    let path = scratch("unsaved.sfw");
    app.write_workspace(&path).unwrap();
    assert!(!app.has_unsaved_changes());
    assert_eq!(app.file.path.as_deref(), Some(path.as_path()), "Save now goes to this file without asking");

    // a gate is an unsaved change
    let (w, _) = ready_tab(&mut app, &ctx);
    app.write_workspace(&path).unwrap(); // the opened window's view is part of the workspace
    settle(&mut app, &ctx);
    assert!(!app.has_unsaved_changes(), "drawing frames is not a change: no question on every close");
    app.session.commit_shape(w, &Shape::Rect { x0: 0.0, x1: 1e5, y0: 0.0, y1: 1e5 }, "G").unwrap();
    assert!(app.has_unsaved_changes());

    // asking to close (or open, or start new) stops and asks; Cancel keeps everything
    app.request(Pending::New, &ctx);
    assert_eq!(app.file.pending, Some(Pending::New));
    settle(&mut app, &ctx); // the question is drawn
    app.file.pending = None; // Cancel
    assert!(app.session.tree(0).find(&["G"]).is_some(), "nothing discarded");

    // the window's own close button: the close is cancelled and the question asked
    let input = egui::RawInput { screen_rect: Some(screen()), viewports: std::iter::once((egui::ViewportId::ROOT, egui::ViewportInfo { events: vec![egui::ViewportEvent::Close], ..Default::default() })).collect(), ..Default::default() };
    let out = ctx.run(input, |c| app.show(c));
    assert_eq!(app.file.pending, Some(Pending::Close));
    let cmds = out.viewport_output.get(&egui::ViewportId::ROOT).map(|v| v.commands.clone()).unwrap_or_default();
    assert!(cmds.contains(&egui::ViewportCommand::CancelClose), "{cmds:?}");

    // the recovery copy is written when it is due and there are unsaved changes, beside the workspace file
    let rec = super::workspace_file::recovery_path(&path);
    let _ = std::fs::remove_file(&rec);
    app.autosave_tick(super::workspace_file::AUTOSAVE_MINUTES * 60.0 + 1.0);
    assert!(rec.is_file(), "recovery copy at {}", rec.display());
    assert!(std::fs::read_to_string(&rec).unwrap().contains("\"G\""));
    // saving removes it
    app.write_workspace(&path).unwrap();
    assert!(!rec.exists());

    // New with nothing unsaved happens at once and leaves an empty session; Open restores the saved gate
    app.request(Pending::New, &ctx);
    assert!(app.session.samples().is_empty() && app.file.pending.is_none());
    let notes = app.open_workspace_path(&path);
    assert!(notes.is_ok(), "{notes:?}");
    assert!(!app.has_unsaved_changes(), "just opened: nothing unsaved");
    // the analysis log came back with the workspace (the methods text is built from it)
    assert!(app.journal.iter().any(|(_, m)| m.starts_with("Saved ")), "{:?}", app.journal);
    settle(&mut app, &ctx);
    assert!(!app.has_unsaved_changes(), "a new log line is not an unsaved change");
}

#[test]
fn a_folder_is_searched_for_fcs_files_with_or_without_its_sub_folders() {
    let root = scratch("folder_load");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("plate1").join("row A")).unwrap();
    for p in ["a.fcs", "B.FCS", "notes.txt", "plate1/c.fcs", "plate1/row A/d.fcs"] {
        std::fs::write(root.join(p), b"x").unwrap();
    }
    let names = |v: Vec<std::path::PathBuf>| v.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect::<Vec<_>>();
    assert_eq!(names(App::fcs_in_folder(&root, false)), vec!["B.FCS", "a.fcs"]);
    let all = names(App::fcs_in_folder(&root, true));
    assert_eq!(all.len(), 4);
    assert!(all.contains(&"d.fcs".to_string()) && !all.contains(&"notes.txt".to_string()));
}

#[test]
fn opening_a_workspace_loads_its_fcs_files_and_restores_their_gates() {
    let ctx = egui::Context::default();
    let dir = scratch("ws_reload");
    std::fs::create_dir_all(&dir).unwrap();
    let params: Vec<sf_fcs::Param> = ["FSC-A", "SSC-A", "CD3-A"].iter().map(|n| sf_fcs::Param { name: n.to_string(), stain: String::new(), range: 262_144.0, bits: 32, exponent: "0,0".into() }).collect();
    let mut rng = Rng::new(5);
    let mut paths = Vec::new();
    for name in ["r1.fcs", "r2.fcs"] {
        let ev: Vec<f32> = (0..2000).flat_map(|_| [(rng.next_f64() * 200_000.0) as f32, (rng.next_f64() * 100_000.0) as f32, (rng.next_f64() * 20_000.0) as f32]).collect();
        let p = dir.join(name);
        std::fs::write(&p, sf_fcs::write_fcs(&params, &ev, &[]).unwrap()).unwrap();
        paths.push(p);
    }
    let mut app = App::new();
    app.load_files(&paths);
    assert_eq!(app.session.samples().len(), 2, "{}", app.status);
    let (w, _) = ready_tab(&mut app, &ctx);
    app.session.commit_shape(w, &Shape::Rect { x0: 0.0, x1: 100_000.0, y0: 0.0, y1: 50_000.0 }, "Cells").unwrap();
    let doc = app.workspace_document();

    // a fresh app with NOTHING loaded: opening the workspace brings the files and their gates back
    let mut fresh = App::new();
    let notes = fresh.load_workspace_samples(&doc, Some(&dir));
    assert!(notes.is_empty(), "{notes:?}");
    assert_eq!(fresh.session.samples().len(), 2);
    let applied = fresh.apply_workspace_document(&doc).unwrap();
    assert!(applied.iter().all(|n| !n.contains("not loaded")), "{applied:?}");
    assert!(fresh.session.tree(0).find(&["Cells"]).is_some(), "the gate is restored");

    // the folder moved: the files are found beside the workspace file instead
    let moved = scratch("ws_reload_moved");
    std::fs::create_dir_all(&moved).unwrap();
    for p in &paths {
        std::fs::copy(p, moved.join(p.file_name().unwrap())).unwrap();
    }
    let gone: Vec<std::path::PathBuf> = paths.iter().map(|p| p.with_extension("fcs.gone")).collect();
    for (p, g) in paths.iter().zip(&gone) {
        std::fs::rename(p, g).unwrap();
    }
    let mut third = App::new();
    assert!(third.load_workspace_samples(&doc, Some(&moved)).is_empty());
    assert_eq!(third.session.samples().len(), 2);
    // and a file found nowhere is named, not silently dropped
    let mut fourth = App::new();
    let notes = fourth.load_workspace_samples(&doc, None);
    assert_eq!(notes.len(), 2);
    assert!(notes[0].contains("r1.fcs") && notes[0].contains("file not found"), "{notes:?}");
    for (p, g) in paths.iter().zip(&gone) {
        std::fs::rename(g, p).unwrap();
    }
}

#[test]
fn fmo_level_is_the_percentile_of_the_population_and_survives_a_saved_workspace() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    let (w, _) = ready_tab(&mut app, &ctx);
    app.session.window_mut(w).unwrap().x_chan = "CD3-A".into();
    app.session.window_mut(w).unwrap().y_chan = "CD4-A".into();
    let done = app.session.set_fmo_from_window(w, 95.0).unwrap();
    assert_eq!(done.iter().map(|d| d.0.as_str()).collect::<Vec<_>>(), vec!["CD3-A", "CD4-A"], "both shown channels are set on a 2-D plot");
    let vals = app.session.population_values(0, GateTree::ROOT, "CD3-A").unwrap();
    let want = sf_core::stats::percentile(&vals, 95.0);
    assert_eq!(app.session.fmo("CD3-A").unwrap().level, want);
    assert_eq!(app.session.fmo("CD3-A").unwrap().n, 3000);
    // about 5% of the control's own events sit at or above its 95th percentile
    let above = app.session.fraction_above_fmo(0, GateTree::ROOT, "CD3-A").unwrap();
    assert!((above - 0.05).abs() < 0.005, "{above}");
    // a histogram only sets the X channel
    app.session.clear_fmo("CD4-A");
    app.session.window_mut(w).unwrap().kind = crate::density::PlotKind::Histogram;
    let done = app.session.set_fmo_from_window(w, 99.0).unwrap();
    assert_eq!(done.len(), 1);
    assert!(app.session.fmo("CD4-A").is_none());
    assert!(app.session.set_fmo_from_window(w, 120.0).is_err());
    // saved with the workspace and restored
    let doc = app.session.to_workspace_json();
    let mut other = app_with_sample();
    other.session.apply_workspace_json(&doc).unwrap();
    assert_eq!(other.session.fmo("CD3-A"), app.session.fmo("CD3-A"));
    // clearing
    other.session.clear_fmo("CD3-A");
    assert!(other.session.fmo("CD3-A").is_none());
}

#[test]
fn an_fmo_line_is_dragged_with_the_pointer_without_panning_or_touching_gates() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    let (w, plot) = ready_tab(&mut app, &ctx);
    app.session.window_mut(w).unwrap().x_chan = "CD3-A".into();
    app.session.window_mut(w).unwrap().y_chan = "CD4-A".into();
    app.ws.graphs.get_mut(&w).unwrap().refit = true;
    settle(&mut app, &ctx);
    let range = app.ws.graphs[&w].range.unwrap();
    let map = Mapper { rect: plot, range };
    let (xs, ws_) = (app.session.window(w).unwrap().x_scale.clone(), app.session.window(w).unwrap().clone());
    app.session.set_fmo_from_window(w, 90.0).unwrap();
    settle(&mut app, &ctx);
    let t = xs.build().unwrap();
    let before = app.session.fmo("CD3-A").unwrap().level;
    let line = map.to_screen((t.forward(before), range.y0));
    assert!(line.x > plot.left() && line.x < plot.right(), "the line is inside the plot at {line:?}");
    // drag the vertical line 80 px to the left at mid height (it sits near the right edge of the view)
    let a = Pos2::new(line.x, plot.center().y);
    let b = Pos2::new(a.x - 80.0, a.y);
    drag(&mut app, &ctx, a, b);
    let after = app.session.fmo("CD3-A").unwrap().level;
    let want = t.inverse(map.to_data(b).0);
    assert!(after < before && (after - want).abs() < 0.02 * want.abs().max(1.0), "moved {before} -> {after}, expected about {want}");
    assert_eq!(app.ws.graphs[&w].range.unwrap(), range, "dragging an FMO line must not pan the plot");
    assert!(app.status.contains("moved"), "{}", app.status);
    assert!(children(&app).is_empty() && !app.session.can_undo(0), "no gate was created or edited");
    let _ = ws_;
    // hiding the lines frees that spot again: a drag there pans instead
    app.ws.graphs.get_mut(&w).unwrap().style.fmo = false;
    settle(&mut app, &ctx);
    let line2 = map.to_screen((t.forward(after), range.y0));
    drag(&mut app, &ctx, Pos2::new(line2.x, plot.center().y), Pos2::new(line2.x - 60.0, plot.center().y));
    assert_eq!(app.session.fmo("CD3-A").unwrap().level, after, "a hidden line cannot be grabbed");
    assert_ne!(app.ws.graphs[&w].range.unwrap(), range, "the drag panned the view instead");
}

#[test]
fn the_compare_strip_shows_every_sample_on_the_same_view_and_a_click_switches_sample() {
    let ctx = egui::Context::default();
    let mut app = two_sample_app();
    let (w, _) = ready_tab(&mut app, &ctx);
    // a gate drawn on sample 0 and applied to sample 1, so the strip has gates to overlay
    app.session.window_mut(w).unwrap().x_scale = ScaleSpec::Identity;
    app.session.window_mut(w).unwrap().y_scale = ScaleSpec::Identity;
    let r = app.ws.graphs[&w].range.unwrap();
    let kid = app.session.commit_shape(w, &Shape::Rect { x0: r.x0, x1: (r.x0 + r.x1) / 2.0, y0: r.y0, y1: r.y1 }, "Left").unwrap();
    app.session.apply_to_all(0, kid).unwrap();
    app.ws.graphs.get_mut(&w).unwrap().strip_open = true;
    settle(&mut app, &ctx);
    settle(&mut app, &ctx);
    let g = &app.ws.graphs[&w];
    assert_eq!(g.strip.len(), 2, "one picture per sample");
    assert_eq!(g.strip_rects.len(), 2);
    let range_now = g.range.unwrap();
    assert_eq!(app.session.window(w).unwrap().sample, 0);
    // click the second card: the plot switches to that sample but keeps the same view
    let card = g.strip_rects.iter().find(|(s, _)| *s == 1).unwrap().1;
    pointer(&mut app, &ctx, vec![egui::Event::PointerMoved(card.center())]);
    pointer(&mut app, &ctx, vec![button(card.center(), true)]);
    pointer(&mut app, &ctx, vec![button(card.center(), false)]);
    frame(&mut app, &ctx);
    assert_eq!(app.session.window(w).unwrap().sample, 1, "{}", app.status);
    assert_eq!(app.ws.graphs[&w].range.unwrap(), range_now, "switching sample keeps the view");
    // a population that one sample lacks is said so, not drawn empty
    let left = app.session.tree(1).find(&["Left"]).unwrap();
    app.session.release_gate(1, left).ok();
    app.session.delete(1, left).unwrap();
    app.ws.graphs.get_mut(&w).unwrap().refit = false;
    settle(&mut app, &ctx);
    // an unreachable channel shows 'channel not in this sample' without panicking
    app.ws.graphs.get_mut(&w).unwrap().strip.clear();
    settle(&mut app, &ctx);
}


#[test]
fn fit_all_widens_the_shared_view_to_every_samples_population() {
    let ctx = egui::Context::default();
    let mut app = two_sample_app();
    let (w, _) = ready_tab(&mut app, &ctx);
    app.session.window_mut(w).unwrap().x_chan = "CD3-A".into();
    app.session.window_mut(w).unwrap().y_chan = "CD4-A".into();
    app.session.window_mut(w).unwrap().x_scale = ScaleSpec::Identity;
    app.session.window_mut(w).unwrap().y_scale = ScaleSpec::Identity;
    app.refit_window(w);
    settle(&mut app, &ctx);
    let own = app.ws.graphs[&w].range.unwrap();
    let win = app.session.window(w).unwrap().clone();
    app.fit_all_samples(w, &win);
    let all = app.ws.graphs[&w].range.unwrap();
    // sample 1's CD3 runs up to 24 000, sample 0's only to 19 500: the union is wider than either alone
    assert!(all.x1 > own.x1 + 1000.0, "{own:?} -> {all:?}");
    for si in 0..2 {
        let v = app.session.population_values(si, GateTree::ROOT, "CD3-A").unwrap();
        assert!(v.iter().all(|x| *x >= all.x0 && *x <= all.x1), "sample {si} fits");
    }
    assert!(all.is_valid());
}

// ---- plot export and layouts -------------------------------------------------------------------------------------

fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join("sf_export_tests");
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(name)
}

#[test]
fn a_graph_window_exports_as_a_figure_with_its_view_gates_and_fmo_line() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    let (w, plot) = ready_tab(&mut app, &ctx);
    let _ = plot;
    app.session.window_mut(w).unwrap().x_chan = "CD3-A".into();
    app.session.window_mut(w).unwrap().y_chan = "CD4-A".into();
    app.refit_window(w);
    settle(&mut app, &ctx);
    let r = app.ws.graphs[&w].range.unwrap();
    app.session.commit_shape(w, &Shape::Rect { x0: r.x0, x1: (r.x0 + r.x1) / 2.0, y0: r.y0, y1: (r.y0 + r.y1) / 2.0 }, "Lower left").unwrap();
    app.session.set_fmo_from_window(w, 90.0).unwrap();
    settle(&mut app, &ctx);
    let fig = app.window_figure(w, 460.0, 400.0).unwrap();
    let texts = fig.texts();
    for want in ["t", "All Events", "CD3-A", "CD4-A", "Lower left", "FMO"] {
        assert!(texts.iter().any(|t| t == want), "missing {want:?} in {texts:?}");
    }
    assert!(texts.iter().any(|t| t.ends_with("% of parent") && t.contains("3000 events")), "{texts:?}");
    // written as a valid PDF and as well-formed SVG
    let (pdf, svg) = (scratch("plot.pdf"), scratch("plot.svg"));
    std::fs::write(&pdf, crate::figure::to_pdf(&[fig.clone()], "plot")).unwrap();
    std::fs::write(&svg, crate::figure::to_svg(&fig)).unwrap();
    assert_eq!(crate::figure::validate_pdf(&std::fs::read(&pdf).unwrap()), Ok(1));
    assert!(sf_core::xml::parse(&std::fs::read_to_string(&svg).unwrap()).is_ok());
    // hiding the FMO lines on the plot hides them in the export too
    app.ws.graphs.get_mut(&w).unwrap().style.fmo = false;
    let fig2 = app.window_figure(w, 460.0, 400.0).unwrap();
    assert!(!fig2.texts().iter().any(|t| t == "FMO"));
    // a window that has not been drawn yet has no view to export, and says so
    app.ws.graphs.remove(&w);
    assert!(app.window_figure(w, 460.0, 400.0).err().expect("no view yet").contains("no view"));
}

#[test]
fn png_as_shown_crops_the_screenshot_to_the_plot_and_writes_exactly_those_pixels() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    let (w, _) = ready_tab(&mut app, &ctx);
    let canvas = app.ws.graphs[&w].canvas_rect.expect("the canvas is recorded for export");
    assert!(canvas.width() > 200.0 && canvas.height() > 200.0);
    let path = scratch("shown.png");
    let _ = std::fs::remove_file(&path);
    app.begin_capture(egui::Rect::from_min_max(Pos2::new(10.0, 20.0), Pos2::new(60.0, 50.0)), super::CaptureDest::File(path.clone()));
    // a fake full-window screenshot whose pixels encode their own position
    let mut img = egui::ColorImage::new([200, 100], egui::Color32::BLACK);
    for y in 0..100 {
        for x in 0..200 {
            img.pixels[y * 200 + x] = egui::Color32::from_rgb(x as u8, y as u8, 7);
        }
    }
    let img = std::sync::Arc::new(img);
    // the screenshot is requested only after a few frames, so early frames do nothing
    for _ in 0..5 {
        let _ = ctx.run(egui::RawInput { screen_rect: Some(screen()), ..Default::default() }, |c| app.poll_capture(c));
    }
    assert!(!path.exists());
    let ev = egui::Event::Screenshot { viewport_id: egui::ViewportId::ROOT, image: img };
    let _ = ctx.run(egui::RawInput { screen_rect: Some(screen()), events: vec![ev], ..Default::default() }, |c| app.poll_capture(c));
    assert!(path.exists(), "{}", app.status);
    assert!(app.status.contains("50 x 30 px"), "{}", app.status);
    let dec = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(&path).unwrap()));
    let mut rd = dec.read_info().unwrap();
    let mut buf = vec![0; rd.output_buffer_size().unwrap()];
    let info = rd.next_frame(&mut buf).unwrap();
    assert_eq!((info.width, info.height), (50, 30));
    assert_eq!(&buf[..3], &[10, 20, 7], "top-left pixel of the crop is source pixel (10, 20)");
    let last = (info.width * info.height - 1) as usize * 4;
    assert_eq!(&buf[last..last + 3], &[59, 49, 7], "bottom-right is (59, 49)");
}

#[test]
fn the_layout_screen_builds_pages_for_real_samples_and_writes_a_valid_pdf_and_svg() {
    let Some(mut app) = multi_stain_app(7) else { return };
    let ctx = egui::Context::default();
    app.set_module(Module::Layout);
    settle(&mut app, &ctx);
    assert_eq!((app.lay.x_chan.as_str(), app.lay.y_chan.as_str()), ("FSC-A", "SSC-A"));
    // nothing built yet: saving says so
    assert!(app.write_layout_pdf(&scratch("none.pdf")).unwrap_err().contains("build the layout first"));
    app.lay.spec.cols = 3;
    app.lay.spec.rows = 2;
    let pages = app.build_layout().unwrap();
    assert_eq!(pages, 2, "7 plots at 6 per page");
    settle(&mut app, &ctx); // the preview paints, including the density images as textures
    let (pdf, svg) = (scratch("layout.pdf"), scratch("layout_page.svg"));
    app.write_layout_pdf(&pdf).unwrap();
    app.lay.page = 1;
    settle(&mut app, &ctx);
    app.write_layout_svg(&svg).unwrap();
    assert_eq!(crate::figure::validate_pdf(&std::fs::read(&pdf).unwrap()), Ok(2));
    let svg_text = std::fs::read_to_string(&svg).unwrap();
    assert!(sf_core::xml::parse(&svg_text).is_ok());
    assert!(svg_text.contains("Page 2 of 2"), "the second page was written");
    // population and samples
    app.lay.sel = vec![true, true, false, false, false, false, false];
    assert_eq!(app.build_layout().unwrap(), 1);
    app.lay.population = vec!["Nope".into()];
    let e = app.build_layout().unwrap_err();
    assert!(e.contains("no sample has events"), "{e}");
    app.lay.population.clear();
    app.lay.sel = vec![false; 7];
    assert!(app.build_layout().unwrap_err().contains("tick at least one sample"));
    // a grid that leaves plots too small is refused with advice
    app.lay.sel = vec![true; 7];
    app.lay.spec.cols = 10;
    assert!(app.build_layout().unwrap_err().contains("smaller than 90 pt"));
}

// ---- the layout editor -------------------------------------------------------------------------------------------

fn editor_app() -> (App, egui::Context) {
    let ctx = egui::Context::default();
    let mut app = two_sample_app();
    app.set_module(Module::Layout);
    app.lay.tab = super::layout_view::LayTab::Editor;
    settle(&mut app, &ctx);
    (app, ctx)
}

fn page_pt(app: &App, fx: f32, fy: f32) -> Pos2 {
    let (rect, _) = app.lay.ed.canvas.expect("the canvas is drawn");
    Pos2::new(rect.left() + fx * rect.width(), rect.top() + fy * rect.height())
}

fn drag_sample(app: &mut App, ctx: &egui::Context, name: &str, to: Pos2) {
    let from = row(app, name);
    drag(app, ctx, from, to);
}

fn row(app: &App, name: &str) -> Pos2 {
    app.lay.ed.sample_rows.iter().find(|(n, _)| n == name).expect("sample row").1.center()
}

#[test]
fn dragging_samples_onto_the_page_makes_tiles_and_overlays_and_tiles_move_and_resize() {
    let (mut app, ctx) = editor_app();
    assert_eq!(app.lay.ed.sample_rows.len(), 2);
    assert!(app.lay.ed.doc.tiles.is_empty());
    // drag t.fcs from the list to the left part of the page -> a new tile with that sample as its layer
    { let to = page_pt(&app, 0.25, 0.4); drag_sample(&mut app, &ctx, "t.fcs", to); }
    settle(&mut app, &ctx);
    assert_eq!(app.lay.ed.doc.tiles.len(), 1, "{}", app.status);
    let tile = app.lay.ed.doc.tiles[0].clone();
    assert_eq!(tile.layers.len(), 1);
    assert_eq!((tile.layers[0].sample.as_str(), tile.layers[0].role), ("t.fcs", LayerRole::Iterator));
    let (page_w, page_h) = (app.lay.ed.doc.page().width, app.lay.ed.doc.page().height);
    assert!((tile.x + tile.w / 2.0 - 0.25 * page_w).abs() < 4.0 && (tile.y + tile.h / 2.0 - 0.4 * page_h).abs() < 4.0, "the tile is centred where it was dropped: {tile:?}");
    assert_eq!(app.lay.ed.selected, Some(super::layout_editor::Sel::Tile(tile.id)));
    // drop u.fcs ONTO that tile -> an overlay layer with its own colour, not a second tile
    let on_tile = page_pt(&app, (tile.x + tile.w / 2.0) / page_w, (tile.y + tile.h / 2.0) / page_h);
    { let to = on_tile; drag_sample(&mut app, &ctx, "u.fcs", to); }
    settle(&mut app, &ctx);
    assert_eq!(app.lay.ed.doc.tiles.len(), 1, "{}", app.status);
    let layers = &app.lay.ed.doc.tiles[0].layers;
    assert_eq!(layers.iter().map(|l| l.sample.as_str()).collect::<Vec<_>>(), vec!["t.fcs", "u.fcs"]);
    assert_ne!(layers[0].color, layers[1].color);
    // dropping the same sample again is refused with a message
    { let to = on_tile; drag_sample(&mut app, &ctx, "u.fcs", to); }
    assert_eq!(app.lay.ed.doc.tiles[0].layers.len(), 2);
    assert!(app.status.contains("already on that tile"), "{}", app.status);
    // a drop on empty page space makes a second tile that starts like the first
    app.lay.ed.doc.tiles[0].population = vec![];
    app.lay.ed.doc.tiles[0].x_chan = "CD3-A".into();
    { let to = page_pt(&app, 0.8, 0.75); drag_sample(&mut app, &ctx, "u.fcs", to); }
    settle(&mut app, &ctx);
    assert_eq!(app.lay.ed.doc.tiles.len(), 2);
    assert_eq!(app.lay.ed.doc.tiles[1].x_chan, "CD3-A", "a new tile copies the axes of the selected one");

    // move the first tile by dragging its body
    let (_, scale) = app.lay.ed.canvas.unwrap();
    let t0 = app.lay.ed.doc.tiles[0].clone();
    let body = page_pt(&app, (t0.x + 40.0) / page_w, (t0.y + 40.0) / page_h);
    drag(&mut app, &ctx, body, Pos2::new(body.x + 50.0, body.y + 30.0));
    let t0b = app.lay.ed.doc.tile(t0.id).unwrap().clone();
    assert!(((t0b.x - t0.x) * scale - 50.0).abs() < 3.0 && ((t0b.y - t0.y) * scale - 30.0).abs() < 3.0, "moved by the drag: {t0:?} -> {t0b:?}");
    assert_eq!((t0b.w, t0b.h), (t0.w, t0.h));
    // resize from the bottom-right handle
    let handle = page_pt(&app, (t0b.x + t0b.w) / page_w, (t0b.y + t0b.h) / page_h);
    drag(&mut app, &ctx, handle, Pos2::new(handle.x + 40.0, handle.y + 20.0));
    let t0c = app.lay.ed.doc.tile(t0.id).unwrap().clone();
    assert!(((t0c.w - t0b.w) * scale - 40.0).abs() < 3.0 && ((t0c.h - t0b.h) * scale - 20.0).abs() < 3.0, "{t0b:?} -> {t0c:?}");
    assert_eq!((t0c.x, t0c.y), (t0b.x, t0b.y), "resizing keeps the corner");
    // Delete removes the selected tile
    pointer(&mut app, &ctx, vec![key(egui::Key::Delete, false, false)]);
    assert_eq!(app.lay.ed.doc.tiles.len(), 1);
}

#[test]
fn the_editor_runs_a_batch_with_controls_and_tokens_and_the_layout_survives_a_saved_workspace() {
    let (mut app, ctx) = editor_app();
    { let to = page_pt(&app, 0.3, 0.45); drag_sample(&mut app, &ctx, "t.fcs", to); }
    settle(&mut app, &ctx);
    let id = app.lay.ed.doc.tiles[0].id;
    {
        let t = app.lay.ed.doc.tile_mut(id).unwrap();
        t.x_chan = "CD3-A".into();
        t.kind = crate::density::PlotKind::Histogram;
        t.add_layer("u.fcs", LayerRole::Control);
    }
    app.lay.ed.doc.add_text((30.0, 20.0), "[File_Name] — page [Page] of [Pages]");
    settle(&mut app, &ctx); // the editor view draws with the overlay and the control in italics
    let pages = app.editor_run_batch(Some(&ctx)).unwrap();
    assert_eq!(pages, 2, "one page per sample");
    assert!(app.lay.ed.batch[0].texts().contains(&"t — page 1 of 2".to_string()), "{:?}", app.lay.ed.batch[0].texts());
    assert!(app.lay.ed.batch[1].texts().contains(&"u — page 2 of 2".to_string()));
    let pdf = scratch("editor_batch.pdf");
    app.write_batch_pdf(&pdf).unwrap();
    assert_eq!(crate::figure::validate_pdf(&std::fs::read(&pdf).unwrap()), Ok(2));
    app.lay.ed.preview = Some(1);
    settle(&mut app, &ctx); // a batch page can be previewed on the canvas
    app.lay.ed.preview = None;
    // save the workspace document and open it in a fresh app with the same samples
    let doc_json = app.workspace_document().write();
    let mut other = two_sample_app();
    other.apply_workspace_document(&sf_core::json::Json::parse(&doc_json).unwrap()).unwrap();
    assert_eq!(other.lay.ed.doc, app.lay.ed.doc, "tiles, layers, roles and text boxes survive");
    // a damaged layout is reported, not silently dropped
    let mut j = sf_core::json::Json::parse(&doc_json).unwrap();
    if let sf_core::json::Json::Obj(o) = &mut j {
        o.insert("layout".into(), sf_core::json::Json::Num(1.0));
    }
    let mut third = two_sample_app();
    let notes = third.apply_workspace_document(&j).unwrap();
    assert!(notes.iter().any(|n| n.contains("saved layout could not be read")), "{notes:?}");
    // an empty layout cannot be run
    let (mut empty, _) = editor_app();
    assert!(empty.editor_run_batch(None).unwrap_err().contains("empty"));
    assert!(empty.write_batch_pdf(&scratch("never.pdf")).unwrap_err().contains("run the batch first"));
}

// ---- the layout editor's bar: undo / redo, named layouts; snapping with guides -----------------------------------

/// Where the editor's bar drew a control, and whether it was enabled.
fn bar_item(app: &App, name: &str) -> (Pos2, bool) {
    let (_, r, on) = app.lay.ed.bar.iter().find(|(n, _, _)| *n == name).unwrap_or_else(|| panic!("no '{name}' in the bar: {:?}", app.lay.ed.bar.iter().map(|b| b.0).collect::<Vec<_>>()));
    (r.center(), *on)
}

/// Click a control of the editor's bar with the pointer.
fn press_bar(app: &mut App, ctx: &egui::Context, name: &str) {
    let at = bar_item(app, name).0;
    pointer(app, ctx, vec![egui::Event::PointerMoved(at)]);
    pointer(app, ctx, vec![button(at, true)]);
    pointer(app, ctx, vec![button(at, false)]);
    settle(app, ctx);
}

#[test]
fn the_layout_undo_and_redo_buttons_follow_the_history_and_take_back_a_whole_drag() {
    let (mut app, ctx) = editor_app();
    assert_eq!((bar_item(&app, "undo").1, bar_item(&app, "redo").1), (false, false), "nothing to undo or redo yet");
    { let to = page_pt(&app, 0.3, 0.4); drag_sample(&mut app, &ctx, "t.fcs", to); }
    settle(&mut app, &ctx);
    assert_eq!(app.lay.ed.doc.tiles.len(), 1);
    assert_eq!((bar_item(&app, "undo").1, bar_item(&app, "redo").1), (true, false));
    // move the tile: the whole drag is one step
    let (page_w, page_h) = (app.lay.ed.doc.page().width, app.lay.ed.doc.page().height);
    let t0 = app.lay.ed.doc.tiles[0].clone();
    let body = page_pt(&app, (t0.x + 50.0) / page_w, (t0.y + 50.0) / page_h);
    drag(&mut app, &ctx, body, Pos2::new(body.x + 61.0, body.y + 37.0));
    settle(&mut app, &ctx);
    assert_ne!(app.lay.ed.doc.tiles[0].x, t0.x);
    press_bar(&mut app, &ctx, "undo");
    assert_eq!((app.lay.ed.doc.tiles[0].x, app.lay.ed.doc.tiles[0].y), (t0.x, t0.y), "Undo put the tile back where the drag began: {}", app.status);
    assert_eq!((bar_item(&app, "undo").1, bar_item(&app, "redo").1), (true, true));
    press_bar(&mut app, &ctx, "undo");
    assert!(app.lay.ed.doc.tiles.is_empty(), "the dropped tile is undone too");
    assert_eq!(app.lay.ed.selected, None, "the selection of an undone tile is dropped");
    assert_eq!((bar_item(&app, "undo").1, bar_item(&app, "redo").1), (false, true));
    press_bar(&mut app, &ctx, "redo");
    press_bar(&mut app, &ctx, "redo");
    assert_eq!(app.lay.ed.doc.tiles.len(), 1);
    assert_ne!(app.lay.ed.doc.tiles[0].x, t0.x, "both steps redone");
    assert_eq!((bar_item(&app, "undo").1, bar_item(&app, "redo").1), (true, false));
    // a click on a disabled button does nothing
    press_bar(&mut app, &ctx, "redo");
    assert_eq!(app.lay.ed.doc.tiles.len(), 1);
}

#[test]
fn named_layouts_are_saved_switched_renamed_deleted_and_kept_with_the_workspace() {
    let (mut app, ctx) = editor_app();
    { let to = page_pt(&app, 0.3, 0.4); drag_sample(&mut app, &ctx, "t.fcs", to); }
    settle(&mut app, &ctx);
    assert!(!bar_item(&app, "delete").1, "a layout never saved cannot be deleted");
    // Save as… through the bar: the name field takes the typed name and Enter saves
    press_bar(&mut app, &ctx, "save_as");
    assert!(app.lay.ed.naming.is_some());
    pointer(&mut app, &ctx, vec![egui::Event::Text("Treg figure 1".into())]);
    pointer(&mut app, &ctx, vec![key(egui::Key::Enter, false, false)]);
    settle(&mut app, &ctx);
    assert_eq!(app.lay.ed.naming, None, "{}", app.status);
    assert_eq!(app.lay.ed.doc.name, "Treg figure 1");
    assert_eq!(app.lay.ed.named.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(), vec!["Treg figure 1"]);
    assert!(bar_item(&app, "delete").1);
    // a second named layout from this one, then changed: switching keeps each one's own state
    app.layout_save_as("QC overview").unwrap();
    { let to = page_pt(&app, 0.8, 0.7); drag_sample(&mut app, &ctx, "u.fcs", to); }
    settle(&mut app, &ctx);
    assert_eq!(app.lay.ed.doc.tiles.len(), 2);
    assert!(app.layout_switch("Treg figure 1"));
    settle(&mut app, &ctx);
    assert_eq!((app.lay.ed.doc.name.as_str(), app.lay.ed.doc.tiles.len()), ("Treg figure 1", 1));
    assert!(app.layout_switch("qc overview"), "names match without case");
    assert_eq!(app.lay.ed.doc.tiles.len(), 2, "the second tile was kept with QC overview when the page switched away");
    // rename: the named copy follows; a name in use is refused
    app.layout_rename("QC").unwrap();
    assert_eq!(app.lay.ed.named.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(), vec!["Treg figure 1", "QC"]);
    assert!(app.layout_rename("treg FIGURE 1").unwrap_err().contains("already"));
    assert!(app.layout_save_as("  ").is_err());
    assert!(app.layout_save_as("TREG figure 1").unwrap_err().contains("already"), "another named layout is never overwritten");
    app.layout_save_as("QC").unwrap();
    assert!(app.status.contains("replacing"), "the shown one is updated under its own name: {}", app.status);
    // both survive a saved workspace, and the page reopens on the layout it showed
    let doc_json = app.workspace_document().write();
    let mut other = two_sample_app();
    let notes = other.apply_workspace_document(&sf_core::json::Json::parse(&doc_json).unwrap()).unwrap();
    assert!(notes.is_empty(), "{notes:?}");
    assert_eq!(other.lay.ed.named, app.lay.ed.named);
    assert_eq!(other.lay.ed.doc, app.lay.ed.doc);
    // delete takes it out of the list; the page keeps showing it, and the button turns off
    settle(&mut app, &ctx);
    press_bar(&mut app, &ctx, "delete");
    assert_eq!(app.lay.ed.named.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(), vec!["Treg figure 1"]);
    assert_eq!((app.lay.ed.doc.name.as_str(), app.lay.ed.doc.tiles.len()), ("QC", 2));
    assert!(!bar_item(&app, "delete").1);
    assert!(app.status.contains("still shows it"), "{}", app.status);
    // switching away from a layout that is not named leaves it, and Ctrl+Z brings it back
    assert!(app.layout_switch("Treg figure 1"));
    settle(&mut app, &ctx);
    assert!(app.status.contains("Ctrl+Z brings it back"), "{}", app.status);
    pointer(&mut app, &ctx, vec![key(egui::Key::Z, true, false)]);
    assert_eq!((app.lay.ed.doc.name.as_str(), app.lay.ed.doc.tiles.len()), ("QC", 2), "{}", app.status);
    // Escape closes the name field without saving
    press_bar(&mut app, &ctx, "save_as");
    pointer(&mut app, &ctx, vec![egui::Event::Text("Never".into())]);
    pointer(&mut app, &ctx, vec![key(egui::Key::Escape, false, false)]);
    settle(&mut app, &ctx);
    assert_eq!(app.lay.ed.naming, None);
    assert!(!app.lay.ed.named.iter().any(|l| l.name == "Never"));
}

#[test]
fn a_dragged_tile_snaps_to_the_tile_beside_it_shows_dashed_guides_and_the_selection_says_so() {
    let (mut app, ctx) = editor_app();
    let (a, b) = {
        let doc = &mut app.lay.ed.doc;
        let a = doc.add_tile((180.0, 180.0), 200.0, 180.0); // x 80..280, y 90..270
        let b = doc.add_tile((560.0, 420.0), 200.0, 160.0); // x 460..660, y 340..500: only its top can meet a line of a
        for id in [a, b] {
            doc.tile_mut(id).unwrap().add_layer("t.fcs", LayerRole::Iterator);
        }
        (a, b)
    };
    settle(&mut app, &ctx);
    let (_, scale) = app.lay.ed.canvas.unwrap();
    let (page_w, page_h) = (app.lay.ed.doc.page().width, app.lay.ed.doc.page().height);
    let tb = app.lay.ed.doc.tile(b).unwrap().clone();
    // drag b up so its top comes 2.5 pt below a's top (90): it snaps flush, and is held there mid-drag
    let from = page_pt(&app, (tb.x + 60.0) / page_w, (tb.y + 60.0) / page_h);
    let to = Pos2::new(from.x + 7.0 * scale, from.y - (tb.y - 92.5) * scale);
    pointer(&mut app, &ctx, vec![egui::Event::PointerMoved(from)]);
    pointer(&mut app, &ctx, vec![button(from, true)]);
    for k in 1..=4 {
        let t = k as f32 / 4.0;
        pointer(&mut app, &ctx, vec![egui::Event::PointerMoved(Pos2::new(from.x + (to.x - from.x) * t, from.y + (to.y - from.y) * t))]);
    }
    let out = frame(&mut app, &ctx);
    let t = app.lay.ed.doc.tile(b).unwrap().clone();
    assert!((t.y - 90.0).abs() < 1e-3, "snapped flush with the top of the tile beside it: {}", t.y);
    assert!((t.x - (tb.x + 7.0)).abs() < 0.6, "x follows the pointer (nothing to snap to there): {}", t.x);
    assert_eq!(app.lay.ed.guides, vec![crate::layout_doc::Guide { vertical: false, at: 90.0 }]);
    let text = drawn_text(&out);
    assert!(text.iter().any(|s| s == "Snapped: top edge to a plot's top edge"), "{text:?}");
    // the guide is drawn as a dashed line: many short accent segments on one row across the page
    fn segments(s: &egui::Shape, acc: &mut Vec<[Pos2; 2]>) {
        match s {
            egui::Shape::LineSegment { points, stroke } if stroke.color == egui::epaint::ColorMode::Solid(theme::accent()) => acc.push(*points),
            egui::Shape::Vec(v) => v.iter().for_each(|s| segments(s, acc)),
            _ => {}
        }
    }
    let mut segs = Vec::new();
    for c in &out.shapes {
        segments(&c.shape, &mut segs);
    }
    let (rect, _) = app.lay.ed.canvas.unwrap();
    let y = rect.top() + 90.0 * scale;
    let on_row: Vec<&[Pos2; 2]> = segs.iter().filter(|p| p[0].y == p[1].y && (p[0].y - y).abs() < 1.0).collect();
    assert!(on_row.len() > 20, "a dashed guide across the page at y = {y}: {} segments", on_row.len());
    let ppp = ctx.pixels_per_point();
    assert!(on_row.iter().all(|p| ((p[0].y * ppp - 0.5).fract()).abs() < 1e-3), "the guide sits on a pixel centre (sharp)");
    // the Selection panel shows the plot, its place "(snapped)" and its size, and no "Select a plot" hint
    assert!(text.iter().any(|s| s.starts_with("x ") && s.ends_with("(snapped)")), "{text:?}");
    assert!(text.iter().any(|s| s == &format!("{:.0} % × {:.0} %", 100.0 * t.w / page_w, 100.0 * t.h / page_h)), "{text:?}");
    assert!(text.iter().any(|s| s.starts_with("t") && s.contains("All Events")), "{text:?}");
    assert!(!text.iter().any(|s| s.contains("Select a plot")), "{text:?}");
    // released: the guides go, the tile stays snapped, and the whole drag is one undo step
    pointer(&mut app, &ctx, vec![button(to, false)]);
    settle(&mut app, &ctx);
    assert!(app.lay.ed.guides.is_empty());
    assert!((app.lay.ed.doc.tile(b).unwrap().y - 90.0).abs() < 1e-3);
    pointer(&mut app, &ctx, vec![key(egui::Key::Z, true, false)]);
    assert_eq!((app.lay.ed.doc.tile(b).unwrap().x, app.lay.ed.doc.tile(b).unwrap().y), (tb.x, tb.y));
    // with Alt held the same drag places the tile freely: no snap, no guide
    let alt = egui::Modifiers { alt: true, ..Default::default() };
    pointer(&mut app, &ctx, vec![egui::Event::PointerMoved(from)]);
    pointer(&mut app, &ctx, vec![egui::Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed: true, modifiers: alt }]);
    for k in 1..=4 {
        let t = k as f32 / 4.0;
        let now = ctx.input(|i| i.time) + 0.04;
        let raw = egui::RawInput { screen_rect: Some(screen()), time: Some(now), modifiers: alt, events: vec![egui::Event::PointerMoved(Pos2::new(from.x + (to.x - from.x) * t, from.y + (to.y - from.y) * t))], ..Default::default() };
        let _ = ctx.run(raw, |c| app.show(c));
    }
    assert!(app.lay.ed.guides.is_empty());
    assert!((app.lay.ed.doc.tile(b).unwrap().y - 92.5).abs() < 0.6, "{}", app.lay.ed.doc.tile(b).unwrap().y);
    pointer(&mut app, &ctx, vec![button(to, false)]);
    let _ = a;
}

#[test]
fn ctrl_z_undoes_the_layout_in_the_editor_and_the_gating_on_the_workstation_never_the_other() {
    let ctx = egui::Context::default();
    let mut app = two_sample_app();
    let (w, _) = ready_tab(&mut app, &ctx);
    app.session.commit_shape(w, &Shape::Rect { x0: 0.0, x1: 1e5, y0: 0.0, y1: 1e5 }, "A").unwrap();
    settle(&mut app, &ctx);
    assert_eq!(children(&app).len(), 1);
    // the Layout editor: Ctrl+Z / Ctrl+Y and Edit ▸ Undo belong to the layout
    app.set_module(Module::Layout);
    app.lay.tab = super::layout_view::LayTab::Editor;
    settle(&mut app, &ctx);
    assert!(app.layout_editor_active());
    { let to = page_pt(&app, 0.3, 0.4); drag_sample(&mut app, &ctx, "t.fcs", to); }
    settle(&mut app, &ctx);
    assert_eq!(app.lay.ed.doc.tiles.len(), 1);
    pointer(&mut app, &ctx, vec![key(egui::Key::Z, true, false)]);
    assert!(app.lay.ed.doc.tiles.is_empty(), "Ctrl+Z undid the layout: {}", app.status);
    assert_eq!(children(&app).len(), 1, "and left the gate alone");
    pointer(&mut app, &ctx, vec![key(egui::Key::Z, true, false)]);
    assert_eq!(children(&app).len(), 1, "with nothing left to undo in the layout, Ctrl+Z still never reaches the gating");
    assert!(app.status.contains("nothing to undo"), "{}", app.status);
    pointer(&mut app, &ctx, vec![key(egui::Key::Y, true, false)]);
    assert_eq!(app.lay.ed.doc.tiles.len(), 1, "Ctrl+Y redid the layout");
    // typing in a text field: Ctrl+Z is the field's own, the layout is not undone
    press_bar(&mut app, &ctx, "save_as");
    assert_eq!(app.lay.ed.naming.as_ref().map(|n| n.0), Some(super::layout_editor::Naming::SaveAs));
    pointer(&mut app, &ctx, vec![egui::Event::Text("ab".into())]);
    pointer(&mut app, &ctx, vec![key(egui::Key::Z, true, false)]);
    assert_eq!(app.lay.ed.doc.tiles.len(), 1, "the layout was not undone while typing");
    pointer(&mut app, &ctx, vec![key(egui::Key::Escape, false, false)]);
    settle(&mut app, &ctx);
    // back on the Workstation, Ctrl+Z is the gating's again and the layout stays as it is
    app.set_module(Module::Workstation);
    settle(&mut app, &ctx);
    assert!(!app.layout_editor_active());
    pointer(&mut app, &ctx, vec![key(egui::Key::Z, true, false)]);
    assert!(children(&app).is_empty(), "Ctrl+Z on the Workstation undid the gate: {}", app.status);
    assert_eq!(app.lay.ed.doc.tiles.len(), 1, "and not the layout");
    assert!(app.lay.ed.history.can_undo(), "the layout's history is untouched");
}


// ---- plot kinds and their options, on screen and in exports ------------------------------------------------------

#[test]
fn every_plot_kind_draws_on_screen_and_exports_and_the_histogram_unit_follows_the_option() {
    use crate::density::{HistStyle, HistY, PlotKind};
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    let (w, _) = ready_tab(&mut app, &ctx);
    app.session.window_mut(w).unwrap().x_chan = "CD3-A".into();
    app.session.window_mut(w).unwrap().y_chan = "CD4-A".into();
    app.refit_window(w);
    settle(&mut app, &ctx);
    for kind in PlotKind::ALL {
        app.session.window_mut(w).unwrap().kind = kind;
        settle(&mut app, &ctx);
        let g = &app.ws.graphs[&w];
        assert_eq!(g.curve.is_some(), kind == PlotKind::Histogram, "{kind:?}: only a histogram has a curve");
        assert_eq!(g.tex.is_some(), kind != PlotKind::Histogram, "{kind:?}: every 2-D kind has an image");
        let fig = app.window_figure(w, 460.0, 400.0).unwrap();
        assert_eq!(crate::figure::validate_pdf(&crate::figure::to_pdf(&[fig], "k")), Ok(1), "{kind:?}");
    }
    // the histogram's Y unit is what the option says, on screen and in the export
    app.session.window_mut(w).unwrap().kind = crate::density::PlotKind::Histogram;
    for y in HistY::ALL {
        app.ws.graphs.get_mut(&w).unwrap().plot.hist_y = y;
        settle(&mut app, &ctx);
        assert_eq!(app.ws.graphs[&w].curve.as_ref().unwrap().y_label, y.label(), "on screen");
        assert!(app.window_figure(w, 460.0, 400.0).unwrap().texts().contains(&y.label().to_string()), "in the export: {y:?}");
    }
    // count: the axis top is a clean number at or above the tallest bin of the events shown
    app.ws.graphs.get_mut(&w).unwrap().plot.hist_y = HistY::Count;
    app.ws.graphs.get_mut(&w).unwrap().plot.hist_smooth = false;
    settle(&mut app, &ctx);
    let c = app.ws.graphs[&w].curve.clone().unwrap();
    let peak = c.heights.iter().cloned().fold(0.0, f64::max) * c.axis_max;
    assert!(peak >= 1.0 && c.axis_max >= peak && (c.total as usize) <= 3000, "peak {peak}, axis {}, total {}", c.axis_max, c.total);
    // the style changes what is drawn: bars have a different outline from the filled curve
    let outline = |app: &mut App, st: HistStyle| -> usize {
        app.ws.graphs.get_mut(&w).unwrap().plot.hist_style = st;
        let fig = app.window_figure(w, 460.0, 400.0).unwrap();
        fig.items.iter().find_map(|i| if let crate::figure::Item::Clip { items, .. } = i { items.iter().find_map(|x| if let crate::figure::Item::Poly { pts, fill: None, .. } = x { Some(pts.len()) } else { None }) } else { None }).unwrap()
    };
    let (filled, bars) = (outline(&mut app, HistStyle::Filled), outline(&mut app, HistStyle::Bars));
    assert!(bars > filled, "{bars} vs {filled}");
    // contour options reach the export
    app.session.window_mut(w).unwrap().kind = PlotKind::Contour;
    let lines = |app: &mut App, n: usize| -> usize {
        app.ws.graphs.get_mut(&w).unwrap().plot.contour_levels = n;
        let fig = app.window_figure(w, 460.0, 400.0).unwrap();
        fig.items.iter().find_map(|i| if let crate::figure::Item::Clip { items, .. } = i { items.iter().find_map(|x| if let crate::figure::Item::Image { rgb, .. } = x { Some(rgb.chunks(3).filter(|p| *p != [255, 255, 255]).count()) } else { None }) } else { None }).unwrap()
    };
    assert!(lines(&mut app, 25) > lines(&mut app, 4));
}

#[test]
fn a_layout_tile_carries_its_plot_kind_and_style_into_the_batch_pdf() {
    use crate::density::{HistY, PlotKind, PlotStyle};
    let (mut app, ctx) = editor_app();
    { let to = page_pt(&app, 0.3, 0.45); drag_sample(&mut app, &ctx, "t.fcs", to); }
    settle(&mut app, &ctx);
    let id = app.lay.ed.doc.tiles[0].id;
    {
        let t = app.lay.ed.doc.tile_mut(id).unwrap();
        t.x_chan = "CD3-A".into();
        t.y_chan = "CD4-A".into();
        t.kind = PlotKind::Contour;
        t.style = PlotStyle { contour_levels: 12, contour_color: [250, 20, 20], adjunct: true, ..PlotStyle::default() };
    }
    settle(&mut app, &ctx); // the editor draws the tile and its properties with the style controls
    app.editor_run_batch(Some(&ctx)).unwrap();
    let page = &app.lay.ed.batch[0];
    let clip = page.items.iter().find_map(|i| if let crate::figure::Item::Clip { items, .. } = i { Some(items.clone()) } else { None }).unwrap();
    let rgb = clip.into_iter().find_map(|i| if let crate::figure::Item::Image { rgb, .. } = i { Some(rgb) } else { None }).expect("a contour image");
    assert!(rgb.chunks(3).any(|p| p == [250, 20, 20]), "the contour is drawn in the tile's colour");
    assert!(page.items.iter().filter(|i| matches!(i, crate::figure::Item::Poly { .. })).count() >= 4, "adjunct histograms are on the page");
    // switch the same tile to a histogram with a count axis
    {
        let t = app.lay.ed.doc.tile_mut(id).unwrap();
        t.kind = crate::density::PlotKind::Histogram;
        t.style.hist_y = HistY::Count;
    }
    app.editor_run_batch(None).unwrap();
    assert!(app.lay.ed.batch[0].texts().contains(&"Count".to_string()));
    // and the style survives a saved workspace
    let json = app.workspace_document().write();
    let mut other = two_sample_app();
    other.apply_workspace_document(&sf_core::json::Json::parse(&json).unwrap()).unwrap();
    assert_eq!(other.lay.ed.doc.tiles[0].style, app.lay.ed.doc.tiles[0].style);
    assert_eq!(other.lay.ed.doc.tiles[0].kind, PlotKind::Histogram);
}

#[test]
fn transpose_and_next_previous_axis_walk_the_channels_and_keep_gates_on_their_own_axes() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    let (w, _) = ready_tab(&mut app, &ctx);
    app.session.window_mut(w).unwrap().kind = crate::density::PlotKind::Pseudocolor;
    let (x0, y0) = { let win = app.session.window(w).unwrap(); (win.x_chan.clone(), win.y_chan.clone()) };
    let xs0 = app.session.window(w).unwrap().x_scale.clone();
    app.axis_action(w, true, 0);
    { let win = app.session.window(w).unwrap(); assert_eq!((&win.x_chan, &win.y_chan), (&y0, &x0)); }
    app.axis_action(w, true, 0);
    { let win = app.session.window(w).unwrap(); assert_eq!((&win.x_chan, &win.y_chan, &win.x_scale), (&x0, &y0, &xs0), "twice is the identity, scales included"); }
    // next / previous walk the file's own channel order and wrap
    let chans = app.session.sample(0).channels.clone();
    let i = chans.iter().position(|c| *c == x0).unwrap();
    app.axis_action(w, true, 1);
    assert_eq!(app.session.window(w).unwrap().x_chan, chans[(i + 1) % chans.len()]);
    app.axis_action(w, true, -1);
    assert_eq!(app.session.window(w).unwrap().x_chan, x0);
    app.session.window_mut(w).unwrap().x_chan = chans[0].clone();
    app.axis_action(w, true, -1);
    assert_eq!(app.session.window(w).unwrap().x_chan, *chans.last().unwrap(), "wraps backwards");
    app.axis_action(w, false, 1);
    assert_ne!(app.session.window(w).unwrap().y_chan, y0);
    // histograms have one axis
    app.session.window_mut(w).unwrap().kind = crate::density::PlotKind::Histogram;
    let before = app.session.window(w).unwrap().clone();
    app.axis_action(w, true, 0);
    assert!(app.status.contains("one axis"), "{}", app.status);
    app.axis_action(w, false, 1);
    assert!(app.status.contains("no Y"), "{}", app.status);
    let after = app.session.window(w).unwrap();
    assert_eq!((&before.x_chan, &before.y_chan), (&after.x_chan, &after.y_chan));
    // the plot still draws after the changes
    app.session.window_mut(w).unwrap().kind = crate::density::PlotKind::Contour;
    settle(&mut app, &ctx);
    assert!(app.ws.graphs[&w].tex.is_some());
}

#[test]
fn the_export_editor_changes_size_resolution_format_and_content_and_previews_it() {
    use crate::ui::plot_export::{Format, Unit};
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    let (w, _) = ready_tab(&mut app, &ctx);
    app.session.window_mut(w).unwrap().x_chan = "CD3-A".into();
    app.session.window_mut(w).unwrap().y_chan = "CD4-A".into();
    app.refit_window(w);
    settle(&mut app, &ctx);
    app.open_plot_export(w);
    settle(&mut app, &ctx);
    assert!(app.pexp.open == Some(w));
    assert!(app.pexp.preview_ready(), "the dialog drew a preview");
    let mut set = app.pexp.set.clone();
    // PNG: pixel size follows size x dpi, and the file records the dpi
    set.format = Format::Png;
    set.width_pt = 216.0;
    set.height_pt = 144.0;
    set.dpi = 300.0;
    let bytes = app.export_bytes(w, &set, "t").unwrap();
    let dec = png::Decoder::new(std::io::Cursor::new(&bytes));
    let rd = dec.read_info().unwrap();
    assert_eq!((rd.info().width, rd.info().height), (900, 600));
    set.dpi = 150.0;
    let b2 = app.export_bytes(w, &set, "t").unwrap();
    assert_eq!(png::Decoder::new(std::io::Cursor::new(&b2)).read_info().unwrap().info().width, 450);
    // a different unit is the same size
    assert!((Unit::Cm.to_points(7.62, 300.0) - 216.0).abs() < 0.1);
    // vector formats honour the size (points) and are valid
    set.format = Format::Pdf;
    let pdf = app.export_bytes(w, &set, "t").unwrap();
    assert_eq!(crate::figure::validate_pdf(&pdf), Ok(1));
    assert!(String::from_utf8_lossy(&pdf).contains("/MediaBox [0 0 216 144]"), "page is 216 x 144 pt");
    set.format = Format::Svg;
    let svg = String::from_utf8(app.export_bytes(w, &set, "t").unwrap()).unwrap();
    assert!(svg.contains("width=\"216pt\"") && svg.contains("height=\"144pt\""));
    // content switches: gates, titles, footer, grid and style
    let base_items = app.export_figure(w, &set).unwrap().count();
    let mut no_titles = set.clone();
    no_titles.titles = false;
    no_titles.footer = false;
    let f = app.export_figure(w, &no_titles).unwrap();
    assert!(app.export_figure(w, &set).unwrap().texts().len() > f.texts().len(), "titles and footer are removed");
    let mut no_grid = set.clone();
    no_grid.style.grid = false;
    assert!(app.export_figure(w, &no_grid).unwrap().count() < base_items, "grid lines are removed");
    let mut hist = set.clone();
    hist.style.hist_y = crate::density::HistY::Count;
    app.session.window_mut(w).unwrap().kind = crate::density::PlotKind::Histogram;
    assert!(app.export_figure(w, &hist).unwrap().texts().contains(&"Count".to_string()));
    // a transparent PNG has transparent corners; an opaque one does not
    app.session.window_mut(w).unwrap().kind = crate::density::PlotKind::Pseudocolor;
    set.format = Format::Png;
    set.transparent = true;
    let dec = png::Decoder::new(std::io::Cursor::new(app.export_bytes(w, &set, "t").unwrap()));
    let mut rd = dec.read_info().unwrap();
    let mut buf = vec![0; rd.output_buffer_size().unwrap()];
    rd.next_frame(&mut buf).unwrap();
    assert_eq!(buf[3], 0, "top-left pixel is clear");
    // too large is refused with a reason, never a crash
    set.transparent = false;
    set.width_pt = 2880.0;
    set.height_pt = 2880.0;
    set.dpi = 1200.0;
    assert!(app.export_bytes(w, &set, "t").unwrap_err().contains("too large"));
    // closing
    app.pexp.open = None;
    settle(&mut app, &ctx);
}

fn right_click(app: &mut App, ctx: &egui::Context, pos: Pos2) {
    pointer(app, ctx, vec![egui::Event::PointerMoved(pos)]);
    let ev = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed, modifiers: Default::default() };
    pointer(app, ctx, vec![ev(true)]);
    pointer(app, ctx, vec![ev(false)]);
    frame(app, ctx);
}

#[test]
fn right_clicking_a_gate_or_the_plot_opens_its_menu_and_every_menu_action_works() {
    use crate::stats_table::Metric;
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    let (w, plot) = ready_tab(&mut app, &ctx);
    let range = app.ws.graphs[&w].range.unwrap();
    let map = Mapper { rect: plot, range };
    let at = |fx: f32, fy: f32| Pos2::new(plot.left() + fx * plot.width(), plot.top() + fy * plot.height());
    app.session.window_mut(w).unwrap().tool = Tool::Rectangle;
    settle(&mut app, &ctx);
    drag(&mut app, &ctx, at(0.25, 0.75), at(0.60, 0.30));
    let kid = children(&app)[0];
    app.session.window_mut(w).unwrap().tool = Tool::Pointer;
    settle(&mut app, &ctx);
    let _ = map;

    // right-click inside the gate: its menu, with the gate selected
    right_click(&mut app, &ctx, at(0.42, 0.52));
    assert_eq!(app.ws.graphs[&w].menu.map(|m| m.1), Some(Some(kid)), "the gate under the pointer is the target");
    assert_eq!(app.session.selected, Some((0, kid)));
    assert!(app.dlg.plot_menus_shown > 0, "the gate menu was laid out");
    pointer(&mut app, &ctx, vec![key(egui::Key::Escape, false, false)]);
    let shown = app.dlg.plot_menus_shown;
    // right-click on empty plot: the plot's own menu
    right_click(&mut app, &ctx, at(0.9, 0.1));
    assert_eq!(app.ws.graphs[&w].menu.map(|m| m.1), Some(None));
    assert!(app.dlg.plot_menus_shown > shown, "and so was the plot menu");
    pointer(&mut app, &ctx, vec![key(egui::Key::Escape, false, false)]);

    // ---- the actions
    let n0 = app.session.count(0, kid);
    app.gate_to_polygon(0, kid);
    assert!(matches!(gate_of(&app, kid).kind, GateKind::Polygon), "{}", app.status);
    let corners = gate_of(&app, kid).xs.len();
    let g = gate_of(&app, kid);
    app.gate_add_node(0, kid, ((g.xs[0] + g.xs[1]) / 2.0, g.ys[0] - 1.0));
    assert_eq!(gate_of(&app, kid).xs.len(), corners + 1);
    app.gate_to_polygon(0, kid);
    assert!(app.status.contains("already"), "{}", app.status);
    // copy then paste under All Events (and into a gate); the pasted gate counts the same events
    app.gate_copy(0, kid);
    assert!(app.ws.gate_clip.is_some());
    app.gate_paste(0, GateTree::ROOT);
    assert!(app.status.contains("Pasted"), "{}", app.status);
    assert_eq!(children(&app).len(), 2);
    let pasted = *children(&app).last().unwrap();
    assert_eq!(app.session.count(0, pasted), app.session.count(0, kid));
    // exclusion
    app.gate_exclusion(0, pasted);
    assert_eq!(app.session.count(0, pasted) + app.session.count(0, kid), app.session.samples()[0].n_events);
    app.gate_exclusion(0, pasted);
    // colour and statistics on the label
    app.gate_set_color(0, kid, Some([10, 200, 30]));
    assert_eq!(app.ws.gate_colors[&(0, kid)], [10, 200, 30]);
    let ch = app.session.samples()[0].channels[0].clone();
    app.gate_add_stat(0, kid, Metric::Median, &ch);
    app.gate_add_stat(0, kid, Metric::Median, &ch);
    app.gate_add_stat(0, kid, Metric::Count, &ch);
    let lines = app.gate_stat_lines(0, kid);
    assert_eq!(lines.len(), 2, "a repeated statistic is added once: {lines:?}");
    let want = crate::stats_table::node_stat(&mut app.session, 0, kid, Metric::Median, &ch).unwrap();
    assert_eq!(lines[0], format!("Median {ch}: {want:.1}"));
    assert_eq!(lines[1], format!("Count: {}", app.session.count(0, kid)));
    // the number agrees with the Statistics table (one source of maths)
    let t = crate::stats_table::compute(&mut app.session, &[0], &[Metric::Median], Some(&ch));
    let row = t.rows.iter().find(|r| r.population == app.session.tree(0).path(kid).unwrap()).unwrap();
    assert_eq!(row.values[0], Some(want));
    // the gate statistic is recomputed after an edit (cache keyed on the sample's version)
    let g = gate_of(&app, kid);
    let mut moved = g.clone();
    moved.xs.iter_mut().for_each(|v| *v = *v * 0.4 + (range.x0 + range.x1) * 0.05);
    moved.ys.iter_mut().for_each(|v| *v = *v * 0.5);
    app.session.edit_gate(0, kid, moved).unwrap();
    let again = app.gate_stat_lines(0, kid);
    assert_eq!(again[1], format!("Count: {}", app.session.count(0, kid)), "the label follows the gate, not a stale cache");
    app.gate_remove_stat(0, kid, 0);
    assert_eq!(app.gate_stat_lines(0, kid).len(), 1);
    // FCS export of a population reads back with the same events
    let bytes = app.population_fcs_bytes(0, kid).unwrap();
    let f = sf_fcs::Fcs::parse(&bytes).unwrap();
    assert_eq!(f.n_events, app.session.count(0, kid));
    assert_eq!(f.n_params(), app.session.samples()[0].channels.len());
    // apply to all, delete, undo
    app.gate_apply_all(0, kid);
    app.gate_delete(0, pasted);
    assert!(!app.session.tree(0).is_alive(pasted));
    assert!(app.session.undo(0));
    assert!(app.session.tree(0).is_alive(pasted));
    let _ = n0;
    // every dialog draws without trouble
    app.dlg.color = Some((0, kid, [1, 2, 3]));
    app.dlg.stat = Some((0, kid, 3, ch.clone()));
    app.dlg.subsample = Some((0, kid, 10));
    app.dlg.keywords = Some(0);
    app.dlg.history = Some((0, kid));
    settle(&mut app, &ctx);
    app.dlg.subsample = Some((0, GateTree::ROOT, 50));
    settle(&mut app, &ctx);
    assert!(app.dlg.color.is_some() && app.dlg.history.is_some());
}

#[test]
fn layout_pages_save_as_png_at_the_chosen_resolution() {
    let (mut app, ctx) = editor_app();
    { let to = page_pt(&app, 0.3, 0.45); drag_sample(&mut app, &ctx, "t.fcs", to); }
    settle(&mut app, &ctx);
    app.editor_run_batch(Some(&ctx)).unwrap();
    app.pexp.set.dpi = 100.0;
    let page = app.lay.ed.batch[0].clone();
    let p = scratch("page.png");
    let msg = app.save_page_png(&page, &p).unwrap();
    let (w, h) = crate::raster::pixel_size(&page, 100.0);
    assert!(msg.contains(&format!("{w} x {h}")), "{msg}");
    let dec = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(&p).unwrap()));
    let info = dec.read_info().unwrap();
    assert_eq!((info.info().width, info.info().height), (w, h));
    app.pexp.set.dpi = 200.0;
    app.save_page_png(&page, &p).unwrap();
    let info = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(&p).unwrap())).read_info().unwrap();
    assert_eq!(info.info().width, w * 2);
    // the screens that hold the buttons still draw with pages built
    settle(&mut app, &ctx);
}

fn three_sample_app() -> App {
    let mut app = App::new();
    for i in 0..3 {
        let mut rng = Rng::new(40 + i as u64);
        let events: Vec<f32> = (0..3000).flat_map(|_| [(rng.next_f64() * 200_000.0) as f32, (rng.next_f64() * 200_000.0) as f32]).collect();
        app.session.add_sample(LoadedSample::synthetic(&format!("s{i}.fcs"), &["FSC-A", "SSC-A"], vec![262_144.0, 262_144.0], events));
    }
    app
}

#[test]
fn gates_go_to_other_samples_with_everything_below_them_and_an_equal_subsample_is_drawn_everywhere() {
    let ctx = egui::Context::default();
    let mut app = three_sample_app();
    app.session.draw_target = crate::session::DrawTarget::ThisSample;
    let (w, _) = ready_tab(&mut app, &ctx);
    let a = app.session.commit_shape(w, &Shape::Rect { x0: 0.0, x1: 150_000.0, y0: 0.0, y1: 150_000.0 }, "A").unwrap();
    let wa = app.open_tab(0, a).unwrap();
    let b = app.session.commit_shape(wa, &Shape::Rect { x0: 0.0, x1: 100_000.0, y0: 0.0, y1: 100_000.0 }, "B").unwrap();
    let wb = app.open_tab(0, b).unwrap();
    app.session.commit_shape(wb, &Shape::Rect { x0: 0.0, x1: 50_000.0, y0: 0.0, y1: 50_000.0 }, "C").unwrap();
    assert!(app.session.tree(1).find(&["A"]).is_none(), "drawn in sample 0 only");

    // Apply 'A' to all samples with the gates below it (the default)
    assert!(app.ws.apply_children);
    app.gate_apply_group(0, a, crate::session::ALL_SAMPLES);
    for s in 1..3 {
        let c = app.session.tree(s).find(&["A", "B", "C"]).expect("the whole branch arrived");
        assert!(app.session.count(s, c) > 0);
    }
    // a whole tree from sample 1 (with a gate only it has) goes everywhere
    let w1 = app.open_tab(1, GateTree::ROOT).unwrap();
    app.session.commit_shape(w1, &Shape::Rect { x0: 100_000.0, x1: 200_000.0, y0: 0.0, y1: 200_000.0 }, "D").unwrap();
    app.tree_apply_group(1, crate::session::ALL_SAMPLES);
    assert!(app.session.tree(2).find(&["D"]).is_some() && app.session.tree(0).find(&["A", "B", "C"]).is_some(), "{}", app.status);

    // copy 'B' with its child and paste it under All Events of sample 2
    app.gate_copy(0, b);
    assert_eq!(app.ws.gate_clip_below.len(), 1);
    app.gate_paste(2, GateTree::ROOT);
    assert!(app.session.tree(2).find(&["B", "C"]).is_some(), "{}", app.status);

    // an equal-N subsample of 'A' in every sample, defaulting to the smallest
    let (lo, hi) = app.session.population_size_range(0, a, crate::session::ALL_SAMPLES).unwrap();
    assert!(lo <= hi && lo > 0);
    let (made, notes) = app.session.subsample_group(0, a, crate::session::ALL_SAMPLES, lo - 1, 1, "N").unwrap();
    assert_eq!((made, notes.len()), (3, 0), "{notes:?}");
    for s in 0..3 {
        let n = app.session.tree(s).find(&["A", "N"]).unwrap();
        assert_eq!(app.session.count(s, n), lo - 1, "the same N in every sample");
    }
    // asking for more than a sample has names it instead of failing silently
    let (_, notes) = app.session.subsample_group(0, a, crate::session::ALL_SAMPLES, hi + 1, 1, "Too many").unwrap();
    assert_eq!(notes.len(), 3, "{notes:?}");
}

#[test]
fn a_gate_drawn_in_one_sample_appears_in_all_and_editing_it_shows_an_edited_signal() {
    let ctx = egui::Context::default();
    let mut app = three_sample_app();
    assert_eq!(app.session.draw_target, crate::session::DrawTarget::app_default(), "the app shares new gates with every sample");
    let w = app.session.open_population(0, GateTree::ROOT).unwrap();
    app.open_tab(0, GateTree::ROOT).unwrap();
    settle(&mut app, &ctx);
    let g = app.session.commit_shape(w, &Shape::Rect { x0: 20_000.0, x1: 120_000.0, y0: 20_000.0, y1: 120_000.0 }, "Lymph").unwrap();
    for s in 0..3 {
        assert!(app.session.tree(s).find(&["Lymph"]).is_some(), "sample {s} has the gate");
    }
    assert_eq!(app.session.gate_owner(0, g).unwrap().group, "All Samples");
    // editing in sample 2 shows as edited there only
    let n2 = app.session.tree(2).find(&["Lymph"]).unwrap();
    let mut moved = gate_of_sample(&app, 2, n2);
    moved.xs.iter_mut().for_each(|v| *v += 10_000.0);
    app.session.only_here(|s| s.edit_gate(2, n2, moved)).unwrap();
    assert!(app.session.gate_owner(2, n2).unwrap().edited);
    assert!(!app.session.gate_owner(0, g).unwrap().edited);
    // hop to sample 2 and draw: the plot labels the gate as edited (a frame with the label must render)
    app.session.retarget_window(w, 2).unwrap();
    app.refit_window(w);
    settle(&mut app, &ctx);
    // the right-click actions on an edited gate
    app.status.clear();
    app.gate_apply_group(2, n2, "All Samples");
    assert!(!app.session.gate_owner(2, n2).unwrap().edited, "updating the group from sample 2 clears the signal");
    let n0 = app.session.tree(0).find(&["Lymph"]).unwrap();
    assert_eq!(gate_of_sample(&app, 0, n0), gate_of_sample(&app, 2, n2), "and every sample has the edited version");
    // a plain delete of a group-owned gate asks first
    app.gate_delete(1, app.session.tree(1).find(&["Lymph"]).unwrap());
    assert!(app.dlg.group_delete.is_some());
    assert!(app.session.tree(1).find(&["Lymph"]).is_some(), "nothing was deleted yet");
    settle(&mut app, &ctx);
    app.dlg.group_delete = None;
    // groups: the manager draws, and the current group limits which samples the arrows step through
    app.session.create_group("Pair", &[0, 2]).unwrap();
    app.dlg.mgr.open = true;
    app.dlg.mgr.load(&app.session, "Pair");
    settle(&mut app, &ctx);
    app.dlg.mgr.load(&app.session, "All Samples");
    settle(&mut app, &ctx);
    app.ws.cur_group = Some("Pair".into());
    assert_eq!(app.step_sample(0, 1), Some(2), "sample 1 is not in the group");
    assert_eq!(app.step_sample(2, -1), Some(0));
    assert_eq!(app.step_sample(2, 1), None);
    app.ws.cur_group = None;
    assert_eq!(app.step_sample(0, 1), Some(1));
    // new gates can go to a group, and the toolbar combo draws with the groups in it
    app.session.draw_target = crate::session::DrawTarget::Group("Pair".into());
    app.session.retarget_window(w, 0).unwrap();
    let h = app.session.commit_shape(w, &Shape::Rect { x0: 1.0, x1: 50_000.0, y0: 1.0, y1: 50_000.0 }, "OnlyPair").unwrap();
    assert!(app.session.tree(2).find(&["OnlyPair"]).is_some() && app.session.tree(1).find(&["OnlyPair"]).is_none());
    assert_eq!(app.session.gate_owner(0, h).unwrap().group, "Pair");
    settle(&mut app, &ctx);
    // key arrows follow the current group
    app.ws.cur_group = Some("Pair".into());
    pointer(&mut app, &ctx, vec![key(egui::Key::ArrowRight, false, false)]);
    assert_eq!(app.session.window(w).unwrap().sample, 2, "→ skipped the sample outside the group");
}

fn gate_of_sample(app: &App, s: usize, node: usize) -> Gate {
    match app.session.tree(s).kind(node).unwrap() {
        NodeKind::Gate(g) => g.clone(),
        k => panic!("{k:?}"),
    }
}

#[test]
fn a_group_exports_equivalent_populations_as_fcs_and_csv_alone_or_concatenated() {
    use crate::ui::group_export::{DataFormat, TableFormat};
    let ctx = egui::Context::default();
    let mut app = three_sample_app();
    let w = app.session.open_population(0, GateTree::ROOT).unwrap();
    app.open_tab(0, GateTree::ROOT).unwrap();
    settle(&mut app, &ctx);
    app.session.commit_shape(w, &Shape::Rect { x0: 20_000.0, x1: 120_000.0, y0: 20_000.0, y1: 120_000.0 }, "Lymph").unwrap();
    app.session.create_group("Pair", &[0, 2]).unwrap();
    let pop = vec!["Lymph".to_string()];
    assert_eq!(app.common_populations("Pair"), vec![Vec::<String>::new(), pop.clone()]);
    let count = |app: &mut App, s: usize| {
        let n = app.session.tree(s).find(&["Lymph"]).unwrap();
        app.session.count(s, n)
    };
    let (c0, c2) = (count(&mut app, 0), count(&mut app, 2));
    assert!(c0 > 100 && c2 > 100);
    // one FCS per member, only the group's samples, each with that sample's events of the population
    let (files, notes) = app.group_data_files("Pair", &pop, DataFormat::Fcs, false).unwrap();
    assert!(notes.is_empty(), "{notes:?}");
    assert_eq!(files.iter().map(|f| f.0.clone()).collect::<Vec<_>>(), vec!["s0_Lymph.fcs", "s2_Lymph.fcs"]);
    let f0 = sf_fcs::Fcs::parse(&files[0].1).unwrap();
    assert_eq!((f0.n_events, f0.n_params()), (c0, 2));
    // every exported event satisfies the gate
    for r in 0..f0.n_events {
        let (x, y) = (f0.events[r * 2], f0.events[r * 2 + 1]);
        assert!((20_000.0..=120_000.0).contains(&x) && (20_000.0..=120_000.0).contains(&y), "event {r} = ({x}, {y})");
    }
    // channel CSV is the raw numbers, scale CSV is the transformed ones
    let (csv, _) = app.group_data_files("Pair", &pop, DataFormat::CsvChannel, false).unwrap();
    let text = String::from_utf8(csv[0].1.clone()).unwrap();
    let mut lines = text.lines();
    assert_eq!(lines.next().unwrap(), "FSC-A,SSC-A");
    let first: Vec<f64> = lines.next().unwrap().split(',').map(|v| v.parse().unwrap()).collect();
    assert_eq!(first, vec![f0.events[0] as f64, f0.events[1] as f64]);
    assert_eq!(text.lines().count(), c0 + 1);
    let (scaled, _) = app.group_data_files("Pair", &pop, DataFormat::CsvScale, false).unwrap();
    let st = String::from_utf8(scaled[0].1.clone()).unwrap();
    let sfirst: Vec<f64> = st.lines().nth(1).unwrap().split(',').map(|v| v.parse().unwrap()).collect();
    assert_eq!(sfirst[0], first[0], "scatter is linear, so scale = channel");
    // concatenated: one file, a SampleID column that says which sample each event came from
    let (cat, cnotes) = app.group_data_files("Pair", &pop, DataFormat::Fcs, true).unwrap();
    assert_eq!(cat.len(), 1);
    assert!(cnotes.iter().any(|n| n.contains("SampleID") && n.contains("1 = s0.fcs") && n.contains("2 = s2.fcs")), "{cnotes:?}");
    let fc = sf_fcs::Fcs::parse(&cat[0].1).unwrap();
    assert_eq!((fc.n_events, fc.n_params()), (c0 + c2, 3));
    assert_eq!(fc.params[2].name, "SampleID");
    let ids: Vec<f32> = (0..fc.n_events).map(|r| fc.events[r * 3 + 2]).collect();
    assert_eq!(ids.iter().filter(|&&v| v == 1.0).count(), c0);
    assert_eq!(ids.iter().filter(|&&v| v == 2.0).count(), c2);
    // a population one member lacks is skipped and said so; none at all is an error
    app.session.create_group("Mixed", &[0, 1]).unwrap();
    let n1 = app.session.tree(1).find(&["Lymph"]).unwrap();
    app.session.release_gate(1, n1).ok();
    app.session.delete(1, n1).unwrap();
    let (some, snotes) = app.group_data_files("Mixed", &pop, DataFormat::Fcs, false).unwrap();
    assert_eq!(some.len(), 1);
    assert!(snotes.iter().any(|n| n.contains("s1.fcs") && n.contains("skipped")), "{snotes:?}");
    assert!(app.group_data_files("Pair", &["Nope".to_string()], DataFormat::Fcs, false).is_err());
    // the group's statistics table: only its samples, as CSV, Excel and PDF
    let csv = String::from_utf8(app.group_table_bytes("Pair", TableFormat::Csv).unwrap()).unwrap();
    assert!(csv.contains("s0.fcs") && csv.contains("s2.fcs") && !csv.contains("s1.fcs"));
    let xlsx = app.group_table_bytes("Pair", TableFormat::Excel).unwrap();
    assert_eq!(&xlsx[..2], b"PK");
    let pdf = app.group_table_bytes("Pair", TableFormat::Pdf).unwrap();
    assert!(crate::figure::validate_pdf(&pdf).is_ok());
    // the window draws, and opening the layout selects exactly the group
    app.gx.open = true;
    app.gx.group = "Pair".into();
    settle(&mut app, &ctx);
    app.use_group_in_layout("Pair");
    assert_eq!(app.lay.sel, vec![true, false, true]);
}

#[test]
fn layout_pages_become_a_powerpoint_deck_with_one_slide_each() {
    let (mut app, ctx) = editor_app();
    { let to = page_pt(&app, 0.3, 0.45); drag_sample(&mut app, &ctx, "t.fcs", to); }
    settle(&mut app, &ctx);
    app.editor_run_batch(Some(&ctx)).unwrap();
    app.pexp.set.dpi = 72.0;
    let pages = app.lay.ed.batch.clone();
    let deck = app.pages_pptx(&pages, "Layout").unwrap();
    assert_eq!(&deck[..2], b"PK");
    let text = String::from_utf8_lossy(&deck);
    for i in 1..=pages.len() {
        assert!(text.contains(&format!("ppt/slides/slide{i}.xml")) && text.contains(&format!("ppt/media/image{i}.png")));
    }
    assert!(text.contains(&format!("page 1 of {}", pages.len())));
    assert!(app.pages_pptx(&[], "x").is_err());
}

// ---- layout stability, activity cue, export preference, unmixed channels, axis labels -----------------------

#[test]
fn the_plot_keeps_its_size_when_side_panes_open_and_close() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    let (w, plot) = ready_tab(&mut app, &ctx);
    assert!(!app.ws.options_open, "the options pane starts closed");
    let size = (plot.width().round(), plot.height().round());
    for (options, pops) in [(true, true), (true, false), (false, false), (false, true)] {
        app.ws.options_open = options;
        app.ws.pops_open = pops;
        settle(&mut app, &ctx);
        settle(&mut app, &ctx);
        let p = app.ws.graphs[&w].plot_rect.unwrap();
        assert_eq!((p.width().round(), p.height().round()), size, "options {options}, populations {pops}");
    }
}

#[test]
fn the_scatter_gate_of_a_control_is_drawn_moved_and_resized_without_losing_it() {
    let ctx = egui::Context::default();
    let size = egui::vec2(300.0, 260.0);
    let pts: Vec<(f32, f32, bool)> = (0..200).map(|i| (i as f32 * 0.5, 50.0, true)).collect();
    let range = [(0.0f32, 100.0f32), (0.0f32, 100.0f32)];
    let mut gate: Option<[f64; 4]> = None;
    let origin = std::cell::Cell::new(None::<Pos2>);
    let mut t = 0.0;
    let mut run = |gate: &mut Option<[f64; 4]>, events: Vec<egui::Event>| {
        t += 0.05;
        let input = egui::RawInput { screen_rect: Some(screen()), time: Some(t), events, ..Default::default() };
        let _ = ctx.run(input, |c| {
            egui::CentralPanel::default().show(c, |ui| {
                origin.set(Some(origin.get().unwrap_or_else(|| ui.next_widget_position())));
                comp_wizard_view::scatter_editor(ui, &pts, range, size, "x", "y", Some(gate));
            });
        });
    };
    run(&mut gate, vec![]);
    let o = origin.get().unwrap();
    // data (0..100) -> screen: the plot is the widget minus 6 px left/top/right and 16 px bottom
    let scr = |x: f64, y: f64| Pos2::new(o.x + 6.0 + (x / 100.0) as f32 * (size.x - 12.0), o.y + 6.0 + (1.0 - y / 100.0) as f32 * (size.y - 22.0));
    let drag = |run: &mut dyn FnMut(&mut Option<[f64; 4]>, Vec<egui::Event>), gate: &mut Option<[f64; 4]>, a: Pos2, b: Pos2| {
        run(gate, vec![egui::Event::PointerMoved(a)]);
        run(gate, vec![button(a, true)]);
        run(gate, vec![egui::Event::PointerMoved(Pos2::new((a.x + b.x) / 2.0, (a.y + b.y) / 2.0))]);
        run(gate, vec![egui::Event::PointerMoved(b)]);
        run(gate, vec![button(b, false)]);
        run(gate, vec![]);
    };
    // draw
    drag(&mut run, &mut gate, scr(20.0, 30.0), scr(60.0, 70.0));
    let g = gate.expect("a gate was drawn");
    assert!((g[0] - 20.0).abs() < 1.5 && (g[1] - 60.0).abs() < 1.5 && (g[2] - 30.0).abs() < 1.5 && (g[3] - 70.0).abs() < 1.5, "{g:?}");
    // move: dragging inside keeps the size and shifts the gate (the old one does not disappear)
    drag(&mut run, &mut gate, scr(40.0, 50.0), scr(50.0, 40.0));
    let m = gate.unwrap();
    assert!(((m[1] - m[0]) - (g[1] - g[0])).abs() < 0.5 && ((m[3] - m[2]) - (g[3] - g[2])).abs() < 0.5, "size kept: {m:?}");
    assert!((m[0] - g[0] - 10.0).abs() < 1.5 && (m[2] - g[2] + 10.0).abs() < 1.5, "moved by (+10, -10): {m:?} from {g:?}");
    // resize by the right edge: only that edge moves
    drag(&mut run, &mut gate, scr(m[1], (m[2] + m[3]) / 2.0), scr(m[1] - 15.0, (m[2] + m[3]) / 2.0));
    let r = gate.unwrap();
    assert!((r[1] - (m[1] - 15.0)).abs() < 1.5 && (r[0] - m[0]).abs() < 0.5 && (r[2] - m[2]).abs() < 0.5 && (r[3] - m[3]).abs() < 0.5, "{r:?} from {m:?}");
    // a corner moves two edges
    drag(&mut run, &mut gate, scr(r[0], r[3]), scr(r[0] + 5.0, r[3] + 8.0));
    let c = gate.unwrap();
    assert!((c[0] - (r[0] + 5.0)).abs() < 1.5 && (c[3] - (r[3] + 8.0)).abs() < 1.5 && (c[1] - r[1]).abs() < 0.5, "{c:?} from {r:?}");
    // empty space draws a new one
    drag(&mut run, &mut gate, scr(85.0, 10.0), scr(95.0, 20.0));
    let n = gate.unwrap();
    assert!(n[0] > 80.0 && n[1] < 99.0 && n[2] < 25.0, "{n:?}");
}

#[test]
fn a_graph_can_be_detached_into_its_own_window_and_docked_again() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    let (w, _) = ready_tab(&mut app, &ctx);
    app.ws.detached.insert(w);
    settle(&mut app, &ctx);
    settle(&mut app, &ctx);
    let floating = app.ws.graphs[&w].plot_rect;
    assert!(floating.map_or(false, |r| r.width() > 50.0), "the floating window draws the plot");
    app.ws.detached.remove(&w);
    settle(&mut app, &ctx);
    settle(&mut app, &ctx);
    assert!(app.ws.graphs[&w].plot_rect.map_or(false, |r| r.width() > 50.0), "docked again");
    // a window that no longer exists drops out of the detached set
    app.ws.detached.insert(9_999);
    settle(&mut app, &ctx);
    assert!(!app.ws.detached.contains(&9_999));
}

#[test]
fn slow_work_shows_its_cue_for_two_frames_before_it_runs() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    settle(&mut app, &ctx);
    let ran = std::rc::Rc::new(std::cell::Cell::new(false));
    let flag = ran.clone();
    app.run_busy("Doing the thing…", move |_| flag.set(true));
    assert!(app.is_busy());
    frame(&mut app, &ctx);
    assert!(!ran.get() && app.act.shown.as_deref() == Some("Doing the thing…"), "the cue is on screen before the work starts");
    frame(&mut app, &ctx);
    assert!(!ran.get());
    frame(&mut app, &ctx);
    assert!(ran.get(), "the work ran");
    frame(&mut app, &ctx);
    assert!(!app.is_busy() && app.act.shown.is_none(), "and the cue is gone");
}

#[test]
fn the_export_preference_is_saved_reloaded_and_used_by_quick_exports() {
    let path = std::env::temp_dir().join(format!("sf_export_prefs_{}.json", std::process::id()));
    // SAFETY: a test; the environment is read only through std, which locks it
    unsafe { std::env::set_var("STREAMFLOW_EXPORT_PREFS", &path) };
    let _ = std::fs::remove_file(&path);
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    let (w, _) = ready_tab(&mut app, &ctx);
    // nothing saved: a quick export uses the factory settings with the plot own style
    assert!(app.pexp.defaults.is_none());
    let factory = app.quick_export_settings(w);
    assert_eq!((factory.dpi, factory.width_pt), (300.0, 360.0));
    let mut set = factory.clone();
    set.dpi = 150.0;
    set.width_pt = 216.0;
    set.height_pt = 144.0;
    set.unit = plot_export::Unit::Mm;
    set.transparent = true;
    set.gates = false;
    set.style.grid = true;
    set.style.pseudo_levels = 32;
    app.save_export_prefs(&set).unwrap();
    // a new session reads it back, and every quick export now follows it
    let mut app2 = app_with_sample();
    app2.load_export_prefs();
    assert_eq!(app2.pexp.defaults.as_ref(), Some(&set));
    let (w2, _) = ready_tab(&mut app2, &ctx);
    assert_eq!(app2.quick_export_settings(w2), set);
    let png = app2.export_bytes(w2, &plot_export::Settings { format: plot_export::Format::Png, ..app2.quick_export_settings(w2) }, "t").unwrap();
    let (pw, ph) = set.pixels();
    assert_eq!(&png[1..4], b"PNG");
    assert_eq!((u32::from_be_bytes(png[16..20].try_into().unwrap()), u32::from_be_bytes(png[20..24].try_into().unwrap())), (pw, ph), "the picture has the saved size and resolution");
    // the editor opens on the saved preference
    app2.open_plot_export(w2);
    assert_eq!(app2.pexp.set, set);
    // a damaged file is ignored with a message, not a crash
    std::fs::write(&path, "{ not json").unwrap();
    let mut app3 = app_with_sample();
    app3.load_export_prefs();
    assert!(app3.pexp.defaults.is_none() && app3.status.contains("Ignored"));
    app2.reset_export_prefs();
    assert!(app2.pexp.defaults.is_none() && !path.exists());
    // SAFETY: a test; the environment is read only through std, which locks it
    unsafe { std::env::remove_var("STREAMFLOW_EXPORT_PREFS") };
}

#[test]
fn unmixed_channels_open_on_a_plot_and_lead_the_axis_lists() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    let n = app.session.sample(0).n_events;
    app.session.set_unmixed(0, vec!["FITC".into(), "PE".into(), "Residual".into()], vec![vec![1.0; n], vec![2.0; n], vec![0.5; n]], 262_144.0).unwrap();
    app.open_unmixed_plot(0, true).unwrap();
    settle(&mut app, &ctx);
    let w = app.session.windows.last().unwrap();
    assert_eq!((w.x_chan.as_str(), w.y_chan.as_str()), ("Unmix-FITC", "Unmix-PE"));
    assert_eq!(app.module(), Module::Workstation);
    assert!(matches!(app.ws.tab, Tab::Graph(id) if id == w.id));
    // a sample with fewer than two unmixed markers says so
    app.session.clear_unmixed(0);
    assert!(app.open_unmixed_plot(0, true).is_err());
}

#[test]
fn crowded_axis_labels_are_thinned_so_none_overlap() {
    let ctx = egui::Context::default();
    let font = egui::FontId::proportional(10.5);
    let mut kept_total = 0;
    let _ = ctx.run(egui::RawInput { screen_rect: Some(screen()), ..Default::default() }, |c| {
        let p = c.layer_painter(egui::LayerId::background());
        // twelve labels 6 points apart cannot all fit
        let items: Vec<(f32, String)> = (0..12).map(|i| (100.0 + i as f32 * 6.0, if i == 3 { "0".to_string() } else { format!("{}k", i * 10) })).collect();
        let keep = graph::declutter(&p, &items, &font, true, Some(3), 4.0);
        assert!(keep[3], "the zero label is always kept");
        let widths: Vec<f32> = items.iter().map(|(_, t)| p.layout_no_wrap(t.clone(), font.clone(), egui::Color32::BLACK).size().x).collect();
        let kept: Vec<usize> = (0..12).filter(|&i| keep[i]).collect();
        for a in &kept {
            for b in &kept {
                if a < b {
                    assert!((items[*a].0 - items[*b].0).abs() >= (widths[*a] + widths[*b]) / 2.0, "labels {a} and {b} overlap");
                }
            }
        }
        kept_total = kept.len();
        // well-spaced labels are all kept, and minor ticks (no text) never block
        let spread: Vec<(f32, String)> = (0..5).map(|i| (i as f32 * 80.0, format!("{i}"))).chain([(40.0, String::new())]).collect();
        assert_eq!(graph::declutter(&p, &spread, &font, true, None, 4.0), vec![true, true, true, true, true, false]);
    });
    assert!(kept_total >= 2 && kept_total < 12, "kept {kept_total}");
}

#[test]
fn the_compensation_wizard_calculates_from_real_controls_and_its_windows_draw() {
    let dir = sf_fcs::test_assets().join("fcs/multi stain");
    if !dir.join("fitc alone.fcs").exists() {
        eprintln!("SKIPPED: fixtures missing");
        return;
    }
    let ctx = egui::Context::default();
    let mut app = App::new();
    let files: Vec<std::path::PathBuf> = ["fitc alone", "pe alone", "apc alone", "AF700 alone", "bv421 alone", "bv711 alone", "unstained"].iter().map(|n| dir.join(format!("{n}.fcs"))).collect();
    app.load_files(&files);
    app.set_module(Module::Compensation);
    settle(&mut app, &ctx);
    app.open_comp_wizard();
    settle(&mut app, &ctx);
    assert_eq!(app.comp.wiz.rows.iter().filter(|r| r.detector.is_some()).count(), 6, "six controls recognised from the file names");
    assert_eq!(app.comp.wiz.unstained, Some(6));
    // the classic median method needs a clear positive population: this APC control has only a thin bright tail, and
    // the wizard says so instead of guessing
    app.comp.wiz.opt.method = crate::comp_wizard::Method::Medians;
    app.wizard_calculate();
    let e = app.comp.wiz.result.clone().unwrap().unwrap_err();
    assert!(e.contains("apc alone") && e.contains("positive"), "{e}");
    let mut got = Vec::new();
    for method in [crate::comp_wizard::Method::Slope, crate::comp_wizard::Method::Refined] {
        app.comp.wiz.opt.method = method;
        app.wizard_calculate();
        let r = app.comp.wiz.result.clone().unwrap().unwrap_or_else(|e| panic!("{method:?}: {e}"));
        assert_eq!(r.matrix.detectors.len(), 6);
        assert!(r.condition.is_finite() && r.condition < 30.0, "{method:?}: condition {}", r.condition);
        assert!(r.reports.iter().all(|c| !c.badges.iter().any(|b| b.blocks())), "{method:?}: {:?}", r.reports.iter().map(|c| &c.badges).collect::<Vec<_>>());
        got.push(r.matrix.spill.clone());
    }
    // the methods are different estimators but must agree on a clean data set
    let worst = |a: &Vec<f64>, b: &Vec<f64>| a.iter().zip(b).map(|(x, y)| (x - y).abs()).fold(0.0, f64::max);
    eprintln!("slope vs refined: {:.4}", worst(&got[0], &got[1]));
    assert!(worst(&got[0], &got[1]) < 0.25);
    app.comp.wiz.opt.method = crate::comp_wizard::Method::Refined;
    // the windows draw: results tabs, an opened control with a hand-set limit, and the matrix goes to the editor
    for tab in [comp_wizard_view::Tab::Summary, comp_wizard_view::Tab::Before, comp_wizard_view::Tab::Spread, comp_wizard_view::Tab::Cosine] {
        app.comp.wiz.show = tab;
        settle(&mut app, &ctx);
    }
    // the two pages and the maximised window draw, and the setup page has the controls' histograms and scatter gate
    for results in [true, false, true] {
        app.demo_comp_wizard_page(results);
        settle(&mut app, &ctx);
    }
    assert!(app.comp.wiz.maximized);
    app.comp.wiz.page = comp_wizard_view::Page::Setup;
    app.comp.wiz.inspect = Some(1);
    settle(&mut app, &ctx);
    app.comp.wiz.rows[1].manual = Some((300.0, 3000.0));
    app.wizard_calculate();
    settle(&mut app, &ctx);
    let r = app.comp.wiz.result.clone().unwrap().unwrap();
    let c = r.reports.iter().find(|c| c.sample == 1).unwrap();
    assert_eq!((c.neg_max, c.pos_min), (300.0, 3000.0));
    app.comp.use_matrix(r.matrix.clone(), r.notes.clone());
    assert_eq!(app.comp.matrix_for_test().unwrap().detectors, r.matrix.detectors);
    // no controls assigned: a clear message, not a crash
    app.comp.wiz.rows.iter_mut().for_each(|r| r.detector = None);
    app.wizard_calculate();
    assert!(app.comp.wiz.result.as_ref().unwrap().is_err());
}

#[test]
fn the_compensation_wizard_fits_the_screen_on_both_pages_maximised_or_not() {
    let dir = sf_fcs::test_assets().join("fcs/multi stain");
    if !dir.join("apc alone.fcs").exists() {
        eprintln!("SKIPPED: fixtures missing");
        return;
    }
    let ctx = egui::Context::default();
    let mut app = App::new();
    let files: Vec<std::path::PathBuf> = ["apc alone", "bv421 alone", "fitc alone", "pe alone", "AF700 alone", "bv711 alone", "unstained"].iter().map(|n| dir.join(format!("{n}.fcs"))).collect();
    app.load_files(&files);
    app.set_module(Module::Compensation);
    app.open_comp_wizard();
    app.wizard_calculate();
    for (maximised, results) in [(true, false), (true, true), (false, false), (false, true)] {
        app.comp.wiz.maximized = maximised;
        app.comp.wiz.page = if results { comp_wizard_view::Page::Results } else { comp_wizard_view::Page::Setup };
        app.comp.wiz.request_resize();
        for _ in 0..4 {
            frame(&mut app, &ctx);
        }
        let r = ctx.memory(|m| m.area_rect(egui::Id::new("Compensation wizard"))).unwrap();
        assert!(r.left() >= -0.5 && r.right() <= screen().right() + 0.5 && r.bottom() <= screen().bottom() + 0.5, "maximised {maximised}, results {results}: {r:?} outside {:?}", screen());
        if maximised {
            assert!(r.width() > screen().width() - 40.0 && r.height() > screen().height() - 120.0, "a maximised wizard fills the window: {r:?}");
        }
    }
}

/// Type into whatever holds the keyboard: select everything, then the text.
fn type_over(app: &mut App, ctx: &egui::Context, text: &str) {
    pointer(app, ctx, vec![key(egui::Key::A, true, false)]);
    pointer(app, ctx, vec![egui::Event::Text(text.to_string())]);
}

#[test]
fn renaming_a_population_commits_on_enter_and_on_clicking_away_and_escape_cancels() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    let (w, _) = ready_tab(&mut app, &ctx);
    let g = app.session.commit_shape(w, &Shape::Rect { x0: 0.0, x1: 1e5, y0: 0.0, y1: 5e4 }, "Population 1").unwrap();
    settle(&mut app, &ctx);

    // Enter keeps the new name and closes the box
    app.start_rename(0, g);
    settle(&mut app, &ctx);
    assert!(app.ws.rename.is_some() && app.ws.rename_focused, "the box is open and holds the keyboard");
    type_over(&mut app, &ctx, "Live");
    assert_eq!(app.ws.rename.as_ref().unwrap().2, "Live", "typing reaches the box");
    pointer(&mut app, &ctx, vec![key(egui::Key::Enter, false, false)]);
    settle(&mut app, &ctx);
    assert!(app.ws.rename.is_none(), "Enter closes the box");
    assert_eq!(app.session.tree(0).name(g).unwrap(), "Live");
    assert!(app.status.contains("Renamed"), "{}", app.status);

    // Escape drops what was typed
    app.start_rename(0, g);
    settle(&mut app, &ctx);
    type_over(&mut app, &ctx, "Dead");
    pointer(&mut app, &ctx, vec![key(egui::Key::Escape, false, false)]);
    settle(&mut app, &ctx);
    assert!(app.ws.rename.is_none());
    assert_eq!(app.session.tree(0).name(g).unwrap(), "Live");

    // clicking somewhere else keeps it
    app.start_rename(0, g);
    settle(&mut app, &ctx);
    type_over(&mut app, &ctx, "Lymphocytes");
    let away = Pos2::new(1400.0, 860.0);
    pointer(&mut app, &ctx, vec![egui::Event::PointerMoved(away)]);
    pointer(&mut app, &ctx, vec![button(away, true)]);
    pointer(&mut app, &ctx, vec![button(away, false)]);
    settle(&mut app, &ctx);
    assert!(app.ws.rename.is_none(), "the box closes when the keyboard leaves it");
    assert_eq!(app.session.tree(0).name(g).unwrap(), "Lymphocytes");
    // the rename is one undo step
    assert!(app.session.undo(0));
    assert_eq!(app.session.tree(0).name(g).unwrap(), "Live");
}

#[test]
fn a_gates_name_on_the_plot_takes_the_right_click_and_a_double_click_opens_the_gate() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    let (w, _) = ready_tab(&mut app, &ctx);
    let g = app.session.commit_shape(w, &Shape::Rect { x0: 4e4, x1: 1e5, y0: 2e4, y1: 5e4 }, "Population 1").unwrap();
    settle(&mut app, &ctx);
    let (node, rect) = *app.ws.graphs[&w].label_rects.last().expect("the gate's name was drawn");
    assert_eq!(node, g);
    let at = rect.center();
    assert_eq!(app.gate_label_at(w, at), Some(g));
    // the name sits outside the outline, so the gate itself is not under this point
    let secondary = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Secondary, pressed, modifiers: Default::default() };
    pointer(&mut app, &ctx, vec![egui::Event::PointerMoved(at)]);
    pointer(&mut app, &ctx, vec![secondary(true)]);
    pointer(&mut app, &ctx, vec![secondary(false)]);
    settle(&mut app, &ctx);
    assert_eq!(app.ws.graphs[&w].menu.map(|m| m.1), Some(Some(g)), "the menu is the gate's menu (with Rename), not the plot's");
    pointer(&mut app, &ctx, vec![key(egui::Key::Escape, false, false)]);
    settle(&mut app, &ctx);

    for _ in 0..2 {
        pointer(&mut app, &ctx, vec![button(at, true)]);
        pointer(&mut app, &ctx, vec![button(at, false)]);
    }
    settle(&mut app, &ctx);
    assert!(app.ws.rename.is_none(), "double-clicking the name does not rename");
    assert!(app.session.windows.iter().any(|x| x.sample == 0 && x.node == g), "it opens the population, like double-clicking the gate itself");
}

#[test]
fn channel_markers_label_axes_and_exports_and_are_saved_with_the_workspace() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    assert_eq!(app.session.channel_label("CD3-A"), "CD3-A", "no marker: just the channel");
    app.session.set_marker("CD3-A", Some(" CD45 "));
    assert_eq!(app.session.marker("CD3-A").as_deref(), Some("CD45"));
    assert_eq!(app.session.channel_label("CD3-A"), "CD3-A :: CD45");
    assert_eq!(app.session.channel_label("Comp-CD3-A"), "Comp-CD3-A :: CD45", "a compensated channel shares its detector's marker");
    // the exported figure's axis title carries it
    let (w, _) = ready_tab(&mut app, &ctx);
    app.session.window_mut(w).unwrap().x_chan = "CD3-A".into();
    settle(&mut app, &ctx);
    let fig = app.window_figure(w, 300.0, 300.0).unwrap();
    assert!(crate::figure::to_svg(&fig).contains("CD3-A :: CD45"));
    // the window with the table opens and draws
    app.ws.markers_open = true;
    settle(&mut app, &ctx);
    // saved and restored; an emptied name hides the label, a reset brings the file's back
    let doc = app.session.to_workspace_json();
    let mut other = app_with_sample();
    other.session.apply_workspace_json(&doc).unwrap();
    assert_eq!(other.session.channel_label("CD3-A"), "CD3-A :: CD45");
    other.session.set_marker("CD3-A", Some(""));
    assert_eq!(other.session.channel_label("CD3-A"), "CD3-A");
    other.session.set_marker("CD3-A", None);
    assert!(other.session.marker_override("CD3-A").is_none());
}

#[test]
fn a_histogram_keeps_the_y_axis_column_so_the_plot_does_not_move() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    let (w, plot_2d) = ready_tab(&mut app, &ctx);
    app.session.window_mut(w).unwrap().kind = crate::density::PlotKind::Histogram;
    app.ws.graphs.get_mut(&w).unwrap().refit = true;
    settle(&mut app, &ctx);
    let plot_h = app.ws.graphs[&w].plot_rect.unwrap();
    assert_eq!(plot_h.left(), plot_2d.left(), "the Y axis column (now saying Histogram) is still there");
    assert_eq!(app.ws.graphs[&w].last_2d, Some(crate::density::PlotKind::Pseudocolor), "the plot type to go back to is remembered");
}

#[test]
fn characters_the_export_font_lacks_are_replaced_like_the_pdf_does() {
    assert_eq!(crate::figure::ascii_fallback('▸'), Some('>'));
    assert_eq!(crate::figure::ascii_fallback('→'), Some('>'));
    assert_eq!(crate::figure::ascii_fallback('A'), None);
    assert_eq!(crate::figure::ascii_fallback('é'), None, "a character WinAnsi has is kept");
}

#[test]
fn a_thirty_colour_matrix_fits_the_window_and_small_cells_stay_readable() {
    use super::comp_wizard_view::{matrix_cell, matrix_table, matrix_value};
    // 6 colours: comfortable but capped (cells used to grow to 120 x 44 and push the table off the page)
    let (w6, h6, _) = matrix_cell(6, 1400.0, 120.0, 1.0);
    assert!(w6 <= 72.0 && h6 <= 40.0, "{w6} x {h6}");
    // 30 colours in a 1400-wide page: every column is in view without scrolling, and the text is still legible
    let (w30, h30, f30) = matrix_cell(30, 1400.0, 120.0, 1.0);
    assert!(120.0 + 30.0 * w30 <= 1400.0, "30 columns of {w30} fit");
    assert!(w30 >= 36.0 && f30 >= 8.0 && 30.0 * h30 <= 700.0, "{w30} x {h30}, font {f30}");
    // the user's own factor shrinks or grows them
    assert!(matrix_cell(30, 1400.0, 120.0, 0.5).0 < w30 && matrix_cell(30, 1400.0, 120.0, 2.0).0 > w30);
    // values lose the leading zero before they would overflow a narrow cell, and vanish only when unreadable
    assert_eq!(matrix_value(0.19, 60.0), "0.19");
    assert_eq!(matrix_value(0.19, 30.0), ".19");
    assert_eq!(matrix_value(1.0, 30.0), "1");
    assert_eq!(matrix_value(0.0, 60.0), "");
    assert_eq!(matrix_value(0.31, 18.0), "");

    // drawn for real, small and large: the whole matrix is laid out without a panic and takes the room computed
    let ctx = egui::Context::default();
    for k in [1usize, 6, 30] {
        let det: Vec<String> = (0..k).map(|i| format!("Alexa Fluor {}-A", 400 + 10 * i)).collect();
        let m: Vec<f64> = (0..k * k).map(|i| if i / k == i % k { 1.0 } else { 0.01 * ((i % 7) as f64) }).collect();
        let input = egui::RawInput { screen_rect: Some(screen()), ..Default::default() };
        let mut used = egui::Vec2::ZERO;
        let _ = ctx.run(input, |c| {
            egui::CentralPanel::default().show(c, |ui| {
                let before = ui.cursor().min;
                matrix_table(ui, "t_matrix", &det, &m, 1.0, [60, 150, 90], "help");
                used = ui.cursor().min - before;
            });
        });
        assert!(used.y > 30.0, "{k} detectors drew something ({used:?})");
    }
}

#[test]
fn a_quadrant_crosshair_is_dragged_as_one_gate_and_one_undo_step() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    let (w, plot) = ready_tab(&mut app, &ctx);
    let range = app.ws.graphs[&w].range.unwrap();
    let map = Mapper { rect: plot, range };
    let c0 = ((range.x0 + range.x1) / 2.0, (range.y0 + range.y1) / 2.0);
    let ids = app.session.commit_quadrants(w, c0.0, c0.1).unwrap();
    settle(&mut app, &ctx);
    let before: Vec<usize> = ids.iter().map(|&n| app.session.count(0, n)).collect();
    let total: usize = before.iter().sum();
    assert_eq!(app.session.quadrant_set(0, ids[2]).len(), 4, "the four sectors are recognised as one gate");

    // grab the centre and drag right and up: both lines follow, all four populations change, the total does not
    let from = map.to_screen(c0);
    let to = Pos2::new(from.x + 0.15 * plot.width(), from.y - 0.10 * plot.height());
    drag(&mut app, &ctx, from, to);
    let g: Vec<Gate> = ids.iter().map(|&n| gate_of(&app, n)).collect();
    assert!(g.iter().all(|q| q.xs[0] == g[0].xs[0] && q.ys[0] == g[0].ys[0]), "the sectors still share one crosshair");
    assert!(g[0].xs[0] > c0.0 && g[0].ys[0] > c0.1, "moved right and up: {:?}", (g[0].xs[0], g[0].ys[0]));
    let after: Vec<usize> = ids.iter().map(|&n| app.session.count(0, n)).collect();
    assert_ne!(after, before);
    assert_eq!(after.iter().sum::<usize>(), total, "still a partition of the parent");
    assert!(app.status.contains("Moved the quadrant"), "{}", app.status);

    // a point on the vertical line, away from the centre, moves only that line
    let c1 = (g[0].xs[0], g[0].ys[0]);
    let on_line = Pos2::new(map.to_screen(c1).x, plot.top() + 0.1 * plot.height());
    drag(&mut app, &ctx, on_line, Pos2::new(on_line.x - 0.05 * plot.width(), on_line.y + 30.0));
    let g2 = gate_of(&app, ids[0]);
    assert!(g2.xs[0] < c1.0 && g2.ys[0] == c1.1, "only x changed: {:?} -> {:?}", c1, (g2.xs[0], g2.ys[0]));

    // each drag is one undo step for the whole gate
    assert!(app.session.undo(0));
    assert_eq!((gate_of(&app, ids[3]).xs[0], gate_of(&app, ids[3]).ys[0]), c1);
    assert!(app.session.undo(0));
    assert!(ids.iter().all(|&n| (gate_of(&app, n).xs[0], gate_of(&app, n).ys[0]) == c0));
}

#[test]
fn cluster_separation_tells_real_groups_from_a_cloud_cut_into_pieces() {
    use crate::embed::{separation, separation_verdict};
    let mut rng = Rng::new(21);
    let mut normal = move || {
        let (u1, u2) = (rng.next_f64().max(1e-300), rng.next_f64());
        (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos()
    };
    let (n, d, k) = (1200usize, 4usize, 4usize);
    // four well-separated groups, labelled by group
    let mut x = Vec::new();
    let mut lab = Vec::new();
    for i in 0..n {
        let g = i % k;
        for j in 0..d {
            x.push(if j == g { 6.0 } else { 0.0 } + 0.5 * normal());
        }
        lab.push(Some(g));
    }
    let good = separation(&x, d, &lab, k, 600);
    assert!(good > 0.6, "{good}");
    assert!(separation_verdict(good).starts_with("clear"));
    // one structureless cloud, cut into four by k-means: the cut is real, the groups are not
    let cloud: Vec<f64> = (0..n * d).map(|_| normal()).collect();
    let km = sf_core::kmeans::kmeans(&cloud, n, d, k, 3, 50, 1).unwrap();
    let cut: Vec<Option<usize>> = km.labels.iter().map(|&l| Some(l)).collect();
    let weak = separation(&cloud, d, &cut, k, 600);
    assert!(weak < 0.2, "{weak}");
    assert!(separation_verdict(0.05).starts_with("weak"));
    assert_eq!(separation(&cloud, d, &[None; 0], k, 600), 0.0);
}

#[test]
fn the_analysis_log_records_every_finished_action_and_writes_a_methods_text() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    let (w, _) = ready_tab(&mut app, &ctx);
    assert!(app.journal.is_empty(), "the start-up hint is not an action");
    let g = app.session.commit_shape(w, &Shape::Rect { x0: 0.0, x1: 1e5, y0: 0.0, y1: 5e4 }, "Lymphocytes").unwrap();
    app.session.set_marker("CD3-A", Some("CD3"));
    // a progress message is not logged; the result is, once, with a time
    app.status = "Clustering…".into();
    settle(&mut app, &ctx);
    assert!(app.journal.is_empty());
    app.run_apoptosis();
    let said = app.status.clone();
    settle(&mut app, &ctx);
    assert_eq!(app.journal.len(), 1, "{:?}", app.journal);
    assert_eq!(app.journal[0].1, said);
    assert_eq!(app.journal[0].0.len(), 8, "HH:MM:SS");
    app.start_rename(0, g);
    settle(&mut app, &ctx);
    type_over(&mut app, &ctx, "Live");
    pointer(&mut app, &ctx, vec![key(egui::Key::Enter, false, false)]);
    settle(&mut app, &ctx);
    assert!(app.journal.iter().any(|(_, m)| m.contains("Renamed 'Lymphocytes' to 'Live'")), "{:?}", app.journal);

    let m = app.methods_text();
    for want in ["StreamFLOW", "1 FCS file(s), 3000 events", "Compensation: none", "CD3-A :: CD3", "Live: rectangle gate on FSC-A", "vs SSC-A", "Steps performed", "Renamed"] {
        assert!(m.contains(want), "missing {want:?} in:\n{m}");
    }
    // the screen itself draws
    app.module = Module::AnalysisLog;
    settle(&mut app, &ctx);
}

#[test]
fn analysis_results_become_ordinary_gates_on_every_sample_with_a_live_table() {
    use super::analysis_view::Kind;
    let ctx = egui::Context::default();
    let mut app = two_sample_app();
    let n = app.session.samples().len();
    assert!(n >= 2);
    app.ana.sample = 0;
    app.ana.annexin_channel = "CD3-A".into();
    app.ana.pi_channel = "CD4-A".into();
    app.run_apoptosis();
    assert!(app.ana.apop.is_some(), "{}", app.status);
    assert!(app.ana_gate_table(Kind::Apoptosis).iter().all(|(_, r)| r.iter().all(|v| v.is_none())), "no gates yet");

    // one press: a quadrant gate named for the four states, in EVERY sample
    let msg = app.ana_make_gates(Kind::Apoptosis).unwrap();
    assert!(msg.starts_with("Made 4 gate(s)"), "{msg}");
    for i in 0..n {
        for name in ["Live", "Early apoptotic", "Late apoptotic", "Necrotic"] {
            assert!(app.session.tree(i).find(&[name]).is_some(), "sample {i} has {name}");
        }
    }
    let table = app.ana_gate_table(Kind::Apoptosis);
    for (i, row) in &table {
        let sum: f64 = row.iter().map(|v| v.unwrap()).sum();
        assert!((sum - 100.0).abs() < 1e-6, "sample {i}: the four states partition the population ({sum})");
    }
    // the gate's own counts in the analysed sample agree with the analysis
    let q = app.ana.apop.as_ref().unwrap().1.quadrants;
    let row0 = &table[0].1;
    for (got, want) in row0.iter().zip([q.live, q.early, q.late, q.necrotic]) {
        assert!((got.unwrap() - want).abs() < 0.5, "{got:?} vs {want}");
    }

    // it is an ordinary gate: moving the crosshair in one sample moves it in all (synchronised) and the table follows
    app.session.all_synced = true;
    let live = app.session.tree(0).find(&["Live"]).unwrap();
    let g = match app.session.tree(0).kind(live).unwrap() {
        NodeKind::Gate(g) => g.clone(),
        k => panic!("{k:?}"),
    };
    app.session.move_quadrants(0, live, g.xs[0] + 1.0, g.ys[0] + 1.0).unwrap();
    let moved = app.ana_gate_table(Kind::Apoptosis);
    assert!(moved[0].1[0].unwrap() > table[0].1[0].unwrap(), "more events are below both lines now");
    let other = app.session.gate_of(1, app.session.tree(1).find(&["Live"]).unwrap()).unwrap();
    assert_eq!((other.xs[0], other.ys[0]), (g.xs[0] + 1.0, g.ys[0] + 1.0), "the other sample's crosshair followed");
    assert!(moved[1].1[0].unwrap() >= table[1].1[0].unwrap());

    // running again updates the same gates instead of stacking new ones
    let msg = app.ana_make_gates(Kind::Apoptosis).unwrap();
    assert!(msg.starts_with("Updated 4 gate(s)"), "{msg}");
    assert_eq!(app.session.tree(0).children(GateTree::ROOT).unwrap().len(), 4);
    assert!((app.ana_gate_table(Kind::Apoptosis)[0].1[0].unwrap() - table[0].1[0].unwrap()).abs() < 1e-9, "back at the analysis' thresholds");

    // the row's Open shows that sample on the gate's axes in the Workstation, and the screen draws
    app.ana_open_gates(Kind::Apoptosis, 1).unwrap();
    let w = app.session.windows.iter().find(|w| w.sample == 1).unwrap();
    assert_eq!((w.x_chan.as_str(), w.y_chan.as_str()), ("CD3-A", "CD4-A"));
    app.module = Module::Apoptosis;
    settle(&mut app, &ctx);

    // cell cycle: three interval gates at the fitted boundaries, on a histogram of the DNA channel
    let mut rng = Rng::new(4);
    let mut normal = move || {
        let (u1, u2) = (rng.next_f64().max(1e-300), rng.next_f64());
        (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos()
    };
    let dna: Vec<f64> = (0..20_000).map(|i| match i % 20 { 0..=11 => 50_000.0 + 2_500.0 * normal(), 12..=14 => 50_000.0 + 50_000.0 * (i % 97) as f64 / 97.0, _ => 100_000.0 + 5_000.0 * normal() }).collect();
    let fit = sf_core::analysis::cell_cycle(&dna, sf_core::analysis::CycleModel::DeanJettFox, &Default::default()).unwrap();
    app.ana.cycle_channel = "FSC-A".into();
    app.ana.cycle = Some(("t".into(), fit));
    let msg = app.ana_make_gates(Kind::Cycle).unwrap();
    assert!(msg.starts_with("Made 3 gate(s)"), "{msg}");
    for i in 0..n {
        assert!(["G0/G1", "S", "G2/M"].iter().all(|name| app.session.tree(i).find(&[name]).is_some()), "sample {i}");
    }
    let b = app.ana.cycle.as_ref().unwrap().1.boundaries;
    let s_gate = app.session.gate_of(0, app.session.tree(0).find(&["S"]).unwrap()).unwrap();
    assert!(matches!(s_gate.kind, GateKind::Interval) && s_gate.xs == vec![b[1], b[2]]);
    assert!(app.ana_make_gates(Kind::Cycle).unwrap().starts_with("Updated 3"));
    assert!(app.ana_make_gates(Kind::Prolif).is_err());
    app.module = Module::CellCycle;
    settle(&mut app, &ctx);
}

#[test]
fn the_analysis_screens_show_their_gates_in_a_live_gating_graph() {
    // the user's ask: after the gates are made, the screen must not stay a static picture but be a gating window
    use super::analysis_view::Kind;
    let ctx = egui::Context::default();
    let mut app = two_sample_app();
    app.ana.sample = 0;
    app.ana.annexin_channel = "CD3-A".into();
    app.ana.pi_channel = "CD4-A".into();
    app.run_apoptosis();
    app.module = Module::Apoptosis;
    settle(&mut app, &ctx);
    assert!(app.ana.live_win.iter().all(Option::is_none), "no gates yet: the fitted picture, no graph window");
    app.ana_make_gates(Kind::Apoptosis).unwrap();
    let before = app.session.windows.len();
    settle(&mut app, &ctx);

    // a real graph window of the analysed sample on the gates' axes, drawn by the gating graph itself (making the
    // gates opened it, so the screen borrows that window and will never close it)
    let live = app.session.tree(0).find(&["Live"]).unwrap();
    let parent = app.session.tree(0).parent(live).unwrap().unwrap();
    let w = app.session.windows.iter().find(|w| w.sample == 0 && w.node == parent).unwrap().clone();
    let id = w.id;
    assert_eq!((w.x_chan.as_str(), w.y_chan.as_str()), ("CD3-A", "CD4-A"));
    assert!(app.ws.graphs.contains_key(&id), "the graph was drawn");
    assert_eq!(app.ana.live_win[Kind::Apoptosis as usize], None, "a borrowed window is not the screen's");

    // moving the crosshair (as a drag does) changes the numbers the screen shows, at once
    let first = app.ana_gate_table(Kind::Apoptosis)[0].1[0].unwrap();
    let g = app.session.gate_of(0, live).unwrap();
    app.session.move_quadrants(0, live, g.xs[0] + 1.0, g.ys[0] + 1.0).unwrap();
    settle(&mut app, &ctx);
    assert!(app.ana_gate_table(Kind::Apoptosis)[0].1[0].unwrap() > first);

    // showing another sample opens its graph; going back closes the one the screen opened and keeps the borrowed one
    app.ana.shown = Some(1);
    settle(&mut app, &ctx);
    let id1 = app.ana.live_win[Kind::Apoptosis as usize].expect("the screen opened sample 1's graph");
    assert_eq!(app.session.window(id1).unwrap().sample, 1);
    assert!(app.ws.graphs.contains_key(&id1));
    app.ana.shown = Some(0);
    settle(&mut app, &ctx);
    assert!(app.session.window(id1).is_none(), "the screen's own window was closed");
    assert!(app.session.window(id).is_some(), "the borrowed window stays");
    assert_eq!(app.session.windows.len(), before, "no window left behind");
}

#[test]
fn a_pooled_map_becomes_an_ordinary_plot_that_every_gate_tool_works_on() {
    let ctx = egui::Context::default();
    let mut app = marker_app();
    app.set_module(Module::DimReduction);
    settle(&mut app, &ctx);
    app.disc.per_sample = 500;
    app.disc_run_embedding();
    wait_for(&mut app, &ctx, "the embedding", |a| a.disc.emb.is_some());

    app.disc_open_map();
    assert!(app.status.starts_with("The map is now a plot"), "{}", app.status);
    assert_eq!(app.module, Module::Workstation);
    // both pooled samples carry the map as two channels and a population of exactly the pooled events
    for i in 0..2 {
        let s = app.session.sample(i);
        assert!(s.has_map() && s.channel_index("Map-1").is_some() && s.channel_index("Map-2").is_some(), "sample {i}");
        let node = app.session.tree(i).find(&[embed::MAP_POPULATION]).unwrap();
        assert_eq!(app.session.count(i, node), 500, "sample {i}: the pooled events");
    }
    let (w, plot) = {
        let Tab::Graph(w) = app.ws.tab else { panic!("the map is shown in a graph tab") };
        settle(&mut app, &ctx);
        (w, app.ws.graphs[&w].plot_rect.expect("drawn"))
    };
    let win = app.session.window(w).unwrap().clone();
    assert_eq!((win.x_chan.as_str(), win.y_chan.as_str(), win.x_scale.clone()), ("Map-1", "Map-2", ScaleSpec::Identity), "linear map axes");
    assert_eq!(app.ws.graphs[&w].shown, 500, "every pooled event of this sample is on the plot");

    // an ordinary rectangle gate, drawn with the pointer on the left half of the map
    app.session.window_mut(w).unwrap().tool = Tool::Rectangle;
    settle(&mut app, &ctx);
    drag(&mut app, &ctx, Pos2::new(plot.left() + 2.0, plot.top() + 2.0), Pos2::new(plot.center().x, plot.bottom() - 2.0));
    let parent = app.session.tree(0).find(&[embed::MAP_POPULATION]).unwrap();
    let kids = app.session.tree(0).children(parent).unwrap().to_vec();
    assert_eq!(kids.len(), 1, "one gate under the map population");
    let (gate, name) = (gate_of(&app, kids[0]), app.session.tree(0).name(kids[0]).unwrap().to_string());
    assert!(matches!(gate.kind, GateKind::Rectangle) && gate.x_chan == "Map-1");
    let inside = app.session.count(0, kids[0]);
    assert!(inside > 50 && inside < 450, "part of the 500 map events: {inside}");
    // it went to the other sample too (the draw target is All Samples), under that sample's own map events
    let other = app.session.tree(1).find(&[embed::MAP_POPULATION, name.as_str()]).expect("the gate exists in the second sample");
    assert!(app.session.count(1, other) > 0 && app.session.count(1, other) < 500);
    // it moves like any gate, and Ctrl+Z works
    app.session.window_mut(w).unwrap().tool = Tool::Pointer;
    settle(&mut app, &ctx);
    let map = Mapper { rect: plot, range: app.ws.graphs[&w].range.unwrap() };
    let centre = map.to_screen(((gate.xs[0] + gate.xs[1]) / 2.0, (gate.ys[0] + gate.ys[1]) / 2.0));
    drag(&mut app, &ctx, centre, Pos2::new(centre.x + 0.2 * plot.width(), centre.y));
    assert_ne!(gate_of(&app, kids[0]).xs, gate.xs, "the gate was dragged");
    assert!(app.session.undo(0));
    assert_eq!(gate_of(&app, kids[0]).xs, gate.xs);

    // events that were not pooled have no map position: a map gate on ALL events holds only map events
    let root = app.open_tab(0, GateTree::ROOT).unwrap();
    {
        let wr = app.session.window_mut(root).unwrap();
        (wr.x_chan, wr.y_chan, wr.x_scale, wr.y_scale) = ("Map-1".into(), "Map-2".into(), ScaleSpec::Identity, ScaleSpec::Identity);
    }
    let all = app.session.commit_shape(root, &Shape::Rect { x0: -1e9, x1: 1e9, y0: -1e9, y1: 1e9 }, "everywhere on the map").unwrap();
    assert_eq!(app.session.count(0, all), 500, "1500 events in the file, 500 on the map");

    // running the map again replaces the positions and keeps the gates drawn on it
    app.disc_open_map();
    let parent2 = app.session.tree(0).find(&[embed::MAP_POPULATION]).unwrap();
    assert_eq!(parent2, parent);
    assert_eq!(app.session.tree(0).children(parent2).unwrap().len(), 1, "the gate is still there");
    settle(&mut app, &ctx);
}

#[test]
fn the_map_splits_by_group_and_by_sample_with_equal_numbers_and_exports() {
    use crate::map_split::{split_panels, SplitBy};
    let ctx = egui::Context::default();
    let mut app = marker_app();
    app.set_module(Module::DimReduction);
    settle(&mut app, &ctx);
    app.disc.per_sample = 500;
    app.disc_run_embedding();
    wait_for(&mut app, &ctx, "the embedding", |a| a.disc.emb.is_some());
    let input = app.disc.emb.as_ref().unwrap().input.clone();

    // by sample: one panel each, the same number of events, every event its own sample's
    let by_sample = split_panels(&app.session, &input, SplitBy::Sample);
    assert_eq!(by_sample.iter().map(|p| (p.title.as_str(), p.events.len(), p.available)).collect::<Vec<_>>(), vec![("a", 500, 500), ("b", 500, 500)]);
    assert!(by_sample[1].events.iter().all(|&i| input.rows[i].0 == 1));
    // no groups yet: nothing to split by, and the screen says so instead of drawing an empty page
    assert!(split_panels(&app.session, &input, SplitBy::Group).is_empty());
    app.disc.split = SplitBy::Group;
    settle(&mut app, &ctx);
    assert!(app.split_map_figure(64).is_none());

    // two groups of different size: both panels are thinned to the smaller, evenly
    app.session.create_group("Control", &[0]).unwrap();
    app.session.create_group("Both", &[0, 1]).unwrap();
    let by_group = split_panels(&app.session, &input, SplitBy::Group);
    assert_eq!(by_group.iter().map(|p| (p.title.as_str(), p.events.len(), p.available)).collect::<Vec<_>>(), vec![("Control", 500, 500), ("Both", 500, 1000)]);
    let from_b = by_group[1].events.iter().filter(|&&i| input.rows[i].0 == 1).count();
    assert!((from_b as i64 - 250).abs() <= 2, "the larger group is thinned across all of its samples: {from_b} of 500 from b");
    // a pooled sample in no group gets its own panel
    app.session.delete_group("Both", crate::session::GroupDelete::ToSamples).unwrap();
    let p = split_panels(&app.session, &input, SplitBy::Group);
    assert_eq!(p.iter().map(|p| p.title.as_str()).collect::<Vec<_>>(), vec!["Control", "Not in a group"]);

    // the screen draws the panels, coloured by density and by sample
    for color in [discover_view::ColorBy::Density, discover_view::ColorBy::Sample] {
        app.disc.color = color;
        settle(&mut app, &ctx);
    }
    // export: a figure with one image per panel, written as PDF, SVG and PNG
    let fig = app.split_map_figure(96).expect("a figure");
    assert_eq!(fig.items.iter().filter(|i| matches!(i, crate::figure::Item::Image { .. })).count(), 3, "two panels and their difference");
    let svg = crate::figure::to_svg(&fig);
    assert!(svg.contains("Control minus Not in a group"), "the difference panel says what is subtracted from what");
    assert!(svg.contains("Control (500 events)") && svg.contains("split by group"), "panel names and what was done are on the figure");
    let dir = std::env::temp_dir();
    for ext in ["pdf", "svg", "png"] {
        let path = dir.join(format!("sf_split_map_{}.{ext}", std::process::id()));
        let msg = app.save_split_map(&path).unwrap();
        assert!(msg.starts_with("Saved"));
        let bytes = std::fs::read(&path).unwrap();
        assert!(bytes.len() > 500, "{ext}: {} bytes", bytes.len());
        if ext == "pdf" {
            crate::figure::validate_pdf(&bytes).unwrap();
        }
        let _ = std::fs::remove_file(&path);
    }
    // back to one map: the gating canvas returns
    app.disc.split = SplitBy::Off;
    settle(&mut app, &ctx);
    assert!(app.disc.plot_rect.is_some());
}

#[test]
fn what_is_this_population_names_it_from_the_markers_that_set_it_apart() {
    let ctx = egui::Context::default();
    let mut app = marker_app();
    // marker_app: events i % 4 == 0 are CD3+ CD4+, == 2 are CD3+ CD4+ FoxP3+, == 1 CD3+ CD8+, == 3 negative for all
    app.session.set_marker("FoxP3-A", Some("FoxP3"));
    let rows: Vec<u32> = (0..1500u32).filter(|i| i % 4 == 2).collect();
    let treg = app.session.add_index_populations(0, GateTree::ROOT, vec![("Region 1".to_string(), rows)]).unwrap()[0];
    app.describe_population(0, treg);
    let (_, _, d, name) = app.dlg.describe.clone().expect("the comparison opened");
    assert_eq!((d.n_in, d.n_out), (375, 1125));
    let call = |ch: &str| d.markers.iter().find(|m| m.channel == ch).unwrap().call();
    assert_eq!((call("FoxP3-A"), call("CD4-A"), call("CD8-A")), ("+", "", ""), "FoxP3 is what only this population has; CD4 is shared with another, CD8 is low in most of the rest too");
    assert_eq!(d.markers[0].channel, "FoxP3-A", "the most distinguishing marker is listed first");
    assert!(d.markers[0].auc > 0.99);
    assert_eq!(name, "FoxP3+", "named with the marker name the user gave the channel");
    settle(&mut app, &ctx);
    // the suggested name can be taken as it is
    app.session.rename(0, treg, &name).unwrap();
    assert!(app.session.tree(0).find(&["FoxP3+"]).is_some());

    // a random slice of the events is not a population: nothing sets it apart, and it is said so
    let slice: Vec<u32> = (0..1500u32).filter(|i| i % 7 == 0).collect();
    let nothing = app.session.add_index_populations(0, GateTree::ROOT, vec![("Slice".to_string(), slice)]).unwrap()[0];
    app.describe_population(0, nothing);
    let (_, _, d2, name2) = app.dlg.describe.clone().unwrap();
    assert!(name2.is_empty() && d2.markers.iter().all(|m| m.call().is_empty() && (m.auc - 0.5).abs() < 0.1), "{d2:?}");
    settle(&mut app, &ctx);
    // All Events has nothing to be compared with
    app.dlg.describe = None;
    app.describe_population(0, GateTree::ROOT);
    assert!(app.dlg.describe.is_none() && app.status.contains("Cannot describe"), "{}", app.status);
}

#[test]
fn a_map_and_the_gates_drawn_on_it_survive_saving_and_reopening_the_workspace() {
    let ctx = egui::Context::default();
    let mut app = marker_app();
    app.set_module(Module::DimReduction);
    settle(&mut app, &ctx);
    app.disc.per_sample = 400;
    app.disc_run_embedding();
    wait_for(&mut app, &ctx, "the embedding", |a| a.disc.emb.is_some());
    app.disc_open_map();
    let Tab::Graph(w) = app.ws.tab else { panic!() };
    settle(&mut app, &ctx);
    let r = app.ws.graphs[&w].range.unwrap();
    let gate = app.session.commit_shape(w, &Shape::Rect { x0: r.x0, x1: (r.x0 + r.x1) / 2.0, y0: r.y0, y1: r.y1 }, "Left half").unwrap();
    let counts: Vec<usize> = (0..2).map(|i| app.session.tree(i).find(&[embed::MAP_POPULATION, "Left half"]).map_or(0, |n| app.session.count(i, n))).collect();
    assert!(counts[0] > 0 && counts[0] == app.session.count(0, gate) && counts[1] > 0, "{counts:?}");
    assert!(app.session.map_info.as_ref().unwrap().contains("800 events pooled from 2 sample(s)"), "{:?}", app.session.map_info);

    // the saved text round-trips through the file format, into a session that only has the FCS files
    let text = app.session.to_workspace_json().write();
    let doc = sf_core::json::Json::parse(&text).unwrap();
    let mut other = marker_app();
    assert!(!other.session.sample(0).has_map());
    let warnings = other.session.apply_workspace_json(&doc).unwrap();
    assert!(warnings.iter().all(|w| !w.contains("map")), "{warnings:?}");
    for i in 0..2 {
        assert!(other.session.sample(i).has_map(), "sample {i} has its map back");
        let pooled = other.session.tree(i).find(&[embed::MAP_POPULATION]).unwrap();
        assert_eq!(other.session.count(i, pooled), 400);
        let left = other.session.tree(i).find(&[embed::MAP_POPULATION, "Left half"]).unwrap();
        assert_eq!(other.session.count(i, left), counts[i], "sample {i}: the map gate holds the same events as before saving");
    }
    assert_eq!(other.session.map_info, app.session.map_info);
    assert!(other.methods_text().contains("Map (channels Map-1 / Map-2"));

    // a saved map that does not fit the file is refused with a reason, not applied blindly
    let bad = text.replacen("\"rows\":[", "\"rows\":[999999,", 1);
    let mut third = marker_app();
    let w3 = third.session.apply_workspace_json(&sf_core::json::Json::parse(&bad).unwrap()).unwrap();
    assert!(w3.iter().any(|w| w.contains("saved map does not fit")), "{w3:?}");
}

#[test]
fn a_map_population_is_carried_to_every_event_by_a_classifier_and_by_a_readable_gating_path() {
    let ctx = egui::Context::default();
    let mut app = marker_app();
    app.set_module(Module::DimReduction);
    settle(&mut app, &ctx);
    app.disc.per_sample = 500;
    app.disc_run_embedding();
    wait_for(&mut app, &ctx, "the embedding", |a| a.disc.emb.is_some());
    app.disc_open_map();
    assert_eq!(app.session.map_features.len(), 4, "the map remembers its markers");
    // a population "found on the map": the pooled Treg events (every 4th event from 2 is CD3+ CD4+ FoxP3+)
    let input = app.disc.emb.as_ref().unwrap().input.clone();
    let mut node0 = 0;
    for i in 0..2 {
        let map = app.session.tree(i).find(&[embed::MAP_POPULATION]).unwrap();
        let rows: Vec<u32> = input.rows.iter().filter(|r| r.0 == i && r.1 % 4 == 2).map(|r| r.1).collect();
        assert!(rows.len() > 80 && rows.len() < 170, "about a quarter of the 500 pooled events: {}", rows.len());
        let n = app.session.add_index_populations(i, map, vec![("Treg".to_string(), rows)]).unwrap()[0];
        if i == 0 {
            node0 = n;
        }
    }
    // only a population under the map can be carried over
    app.carry_open(0, GateTree::ROOT);
    assert!(app.dlg.carry.is_none() && app.status.contains("gated on the map"), "{}", app.status);

    app.carry_open(0, node0);
    let dlg = app.dlg.carry.clone().expect("learned");
    assert_eq!(dlg.training.samples, 2, "both samples' pooled events are used");
    assert_eq!(dlg.training.n_in + dlg.training.n_out, 1000);
    settle(&mut app, &ctx);

    // the gating path is short, readable, and starts with the marker only this population has
    assert!(!dlg.path.is_empty() && dlg.path.len() <= 4);
    assert_eq!((dlg.path[0].channel.as_str(), dlg.path[0].above), ("FoxP3-A", true), "{:?}", dlg.path);
    let last = dlg.path.last().unwrap().quality;
    assert!(last.recall > 0.95 && last.precision > 0.95, "{last:?}");
    assert!(dlg.path[0].threshold > 100.0 && dlg.path[0].threshold < 900.0, "between the negative (~40) and positive (~940) FoxP3 levels: {}", dlg.path[0].threshold);

    // classifier: every event of both files is placed; checked against the truth of ALL events, pooled or not
    app.carry_with_classifier();
    assert!(app.status.contains("'Treg (all events)' added to 2 sample(s)") && !app.status.contains("weak"), "{}", app.status);
    for i in 0..2 {
        let n = app.session.tree(i).find(&["Treg (all events)"]).expect("next to the map events, under All Events");
        let rows = app.session.evaluation(i).unwrap().masks.get(n).and_then(|m| m.as_ref()).unwrap().indices();
        let right = rows.iter().filter(|&&r| r % 4 == 2).count();
        assert!(right >= 365 && rows.len() - right <= 10, "sample {i}: {right} of the 375 Treg found, {} wrong", rows.len() - right);
    }

    // gating path: ordinary nested gates on every sample, ending in "Treg (gated)"
    app.carry_with_gates();
    assert!(app.status.starts_with("Drew"), "{}", app.status);
    for i in 0..2 {
        let t = app.session.tree(i);
        let leaf = (0..2000).filter(|&k| t.is_alive(k)).find(|&k| t.name(k).ok() == Some("Treg (gated)")).expect("the last gate of the path");
        let g = app.session.gate_of(i, leaf).unwrap();
        assert!(matches!(g.kind, GateKind::Interval), "an ordinary gate");
        assert_eq!(t.path(leaf).unwrap()[0], if dlg.path.len() > 1 { "FoxP3+" } else { "Treg (gated)" }, "the path hangs under All Events");
        let c = app.session.count(i, leaf);
        assert!((c as i64 - 375).abs() <= 20, "sample {i}: {c} events, 375 are Treg");
    }
    // the methods text states the map's markers, and the window draws with its result
    settle(&mut app, &ctx);
    assert!(app.dlg.carry.as_ref().unwrap().result.as_ref().unwrap().starts_with("Drew"));
}

#[test]
fn embedding_inside_a_map_population_keeps_the_old_maps_gates_as_fixed_event_sets() {
    let ctx = egui::Context::default();
    let mut app = marker_app();
    app.set_module(Module::DimReduction);
    settle(&mut app, &ctx);
    app.disc.per_sample = 600;
    app.disc_run_embedding();
    wait_for(&mut app, &ctx, "the embedding", |a| a.disc.emb.is_some());
    app.disc_open_map();
    let Tab::Graph(w) = app.ws.tab else { panic!() };
    settle(&mut app, &ctx);
    let r = app.ws.graphs[&w].range.unwrap();
    let left = app.session.commit_shape(w, &Shape::Rect { x0: r.x0, x1: (r.x0 + r.x1) / 2.0, y0: r.y0, y1: r.y1 }, "Left half").unwrap();
    let rows_of = |app: &mut App, i: usize| -> Vec<usize> {
        let n = app.session.tree(i).find(&[embed::MAP_POPULATION, "Left half"]).unwrap();
        app.session.evaluation(i).unwrap().masks.get(n).and_then(|m| m.as_ref()).unwrap().indices()
    };
    let before: Vec<Vec<usize>> = (0..2).map(|i| rows_of(&mut app, i)).collect();
    assert!(before[0].len() > 100 && before[1].len() > 100, "{} / {}", before[0].len(), before[1].len());
    assert!(matches!(gate_of(&app, left).kind, GateKind::Rectangle));

    // "Embed again inside this population": Dim. Reduction is restricted to it, on the samples that have it
    app.embed_inside(0, left);
    assert_eq!(app.module, Module::DimReduction);
    assert_eq!(app.disc.restrict, vec![embed::MAP_POPULATION.to_string(), "Left half".to_string()]);
    assert_eq!(app.disc.sel, vec![true, true]);
    app.disc.per_sample = 100;
    app.disc_run_embedding();
    wait_for(&mut app, &ctx, "the inner embedding", |a| a.disc.emb.as_ref().map_or(false, |e| e.input.n() == 200));
    app.disc_open_map();
    assert!(app.status.contains("2 gate(s) drawn on the earlier map were kept as fixed sets of events"), "{}", app.status);

    // the old gate holds exactly the events it held, although Map-1 / Map-2 now mean the new map
    for i in 0..2 {
        assert_eq!(rows_of(&mut app, i), before[i], "sample {i}");
        let n = app.session.tree(i).find(&[embed::MAP_POPULATION, "Left half"]).unwrap();
        assert!(matches!(app.session.gate_of(i, n).unwrap().kind, GateKind::Indexed(_)), "no longer a shape on the map");
        // the new map lives inside it
        let inner = app.session.tree(i).find(&[embed::MAP_POPULATION, "Left half", embed::MAP_POPULATION]).expect("the new map's events");
        assert_eq!(app.session.count(i, inner), 100);
        let s = app.session.sample(i);
        let (c, d) = (s.channel_index("Map-1").unwrap(), s.channels.len());
        assert_eq!((0..s.n_events).filter(|&r| s.events[r * d + c].is_finite()).count(), 100, "only the new map's events have a position");
    }
    // one undo step per sample brings the shape back
    assert!(app.session.can_undo(0));
    // opening the same map again changes nothing and freezes nothing
    app.disc_open_map();
    assert!(!app.status.contains("kept as fixed sets"), "{}", app.status);
}

/// Six samples, each 30 % "high" cells (CD3/CD4/CD8 high) and 70 % low; in the three treated samples the high
/// cells SPLIT in two on FoxP3 (3.5 and 6.5 instead of 5). Cluster sizes are identical.
fn split_app() -> App {
    let mut app = App::new();
    for (k, name) in ["c1.fcs", "c2.fcs", "c3.fcs", "t1.fcs", "t2.fcs", "t3.fcs"].iter().enumerate() {
        let treated = k >= 3;
        let mut rng = Rng::new(300 + k as u64);
        let mut ev = Vec::new();
        for i in 0..1000 {
            let high = i % 10 < 3;
            for m in 0..4 {
                let centre = match (high, m) {
                    (false, _) => 0.0,
                    (true, 3) if treated => if i % 2 == 0 { 3.5 } else { 6.5 },
                    (true, _) => 5.0,
                };
                let (u1, u2) = (rng.next_f64().max(1e-300), rng.next_f64());
                let z = (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos();
                ev.push(((centre + 0.3 * z) * 180.0 + 40.0) as f32);
            }
        }
        app.session.add_sample(LoadedSample::synthetic(name, &["CD3-A", "CD4-A", "CD8-A", "FoxP3-A"], vec![1e5; 4], ev));
    }
    app
}

/// Measurement, run by hand (`--ignored --nocapture`): what the cross entropy test sees for three kinds of change
/// between 3 + 3 samples of two same-shaped populations (3,000 pooled cells per group). Measured 2026-12-01:
///   FoxP3 shifted by 5 SD in one population:  D 0.02 (UMAP and t-SNE), p 0.6-0.8
///   one population 30 % -> 60 %:              D 0.02, p 0.65
///   one population split in two on FoxP3:     D 0.05-0.06, p 1e-3 .. 6e-5
/// and with a SEPARATE map per group (the paper's methods text) D 0.03, 0.02-0.035, 0.04-0.05. The test responds to a
/// change of structure; a shift or a frequency change between populations of the same shape barely moves it. Those
/// are what the cluster-size and marker-level tables are for.
#[test]
#[ignore]
fn measure_what_the_cross_entropy_test_detects() {
    // kind 0: FoxP3 shifted in the high cells; 1: high cells 30 % -> 60 %; 2: treated high cells split in two on FoxP3
    for kind in 0..3 {
        let ctx = egui::Context::default();
        let mut app = App::new();
        for (k, name) in ["c1.fcs", "c2.fcs", "c3.fcs", "t1.fcs", "t2.fcs", "t3.fcs"].iter().enumerate() {
            let treated = k >= 3;
            let mut rng = Rng::new(500 + k as u64);
            let mut ev = Vec::new();
            for i in 0..1000 {
                let high = i % 10 < if kind == 1 && treated { 6 } else { 3 };
                for m in 0..4 {
                    let centre = match (high, m) {
                        (false, _) => 0.0,
                        (true, 3) if treated && kind == 0 => 6.5,
                        (true, 3) if treated && kind == 2 => if i % 2 == 0 { 3.5 } else { 6.5 },
                        (true, _) => 5.0,
                    };
                    let (u1, u2) = (rng.next_f64().max(1e-300), rng.next_f64());
                    ev.push(((centre + 0.3 * (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos()) * 180.0 + 40.0) as f32);
                }
            }
            app.session.add_sample(LoadedSample::synthetic(name, &["CD3-A", "CD4-A", "CD8-A", "FoxP3-A"], vec![1e5; 4], ev));
        }
        app.set_module(Module::DimReduction);
        settle(&mut app, &ctx);
        app.disc.per_sample = 1000;
        app.disc.features = ["CD3-A", "CD4-A", "CD8-A", "FoxP3-A"].iter().map(|f| (f.to_string(), true)).collect();
        for umap in [true, false] {
            app.disc.umap = umap;
            app.disc_run_embedding();
            wait_for(&mut app, &ctx, "the map", |a| a.disc.emb.is_some() && !a.disc.is_busy());
            if app.session.groups.is_empty() {
                app.session.create_group("Control", &[0, 1, 2]).unwrap();
                app.session.create_group("Treated", &[3, 4, 5]).unwrap();
            }
            let emb = app.disc.emb.clone().unwrap();
            let v = crate::map_compare::point_cross_entropy(&emb).unwrap();
            let labels = crate::map_compare::labels(&mut app.session, &emb.input, crate::map_compare::Partition::Group, None, None).unwrap();
            let c = crate::map_compare::compare(&emb.input, &v, &labels, crate::map_compare::Partition::Group).unwrap();
            eprintln!("kind {kind} {}: D {:.3} p {:.2e} samples p {:?}", if umap { "UMAP" } else { "t-SNE" }, c.cells.pairs[0].d, c.cells.pairs[0].p, c.samples.as_ref().map(|s| s.test.p));
            // the paper's text: a SEPARATE map per data set (here per group), cross entropies taken on each
            let mut per_group = Vec::new();
            for g in 0..2 {
                let idx: Vec<usize> = (0..emb.input.n()).filter(|&i| labels.label[i] == Some(g)).collect();
                let d = emb.input.d();
                let sub = embed::EmbedInput { rows: idx.iter().map(|&i| emb.input.rows[i]).collect::<Vec<_>>().into(), feats: idx.iter().flat_map(|&i| emb.input.feats[i * d..(i + 1) * d].iter().copied()).collect::<Vec<_>>().into(), request: emb.input.request.clone(), notes: vec![] };
                let xy = embed::run_embedding(&sub).unwrap();
                per_group.push(crate::map_compare::point_cross_entropy(&embed::Embedding { input: sub, xy: xy.into(), quality: None }).unwrap().ce);
            }
            let ks = sf_core::crossentropy::ks_two_sample(&per_group[0], &per_group[1]).unwrap();
            eprintln!("        separate maps per group: D {:.3} p {:.2e}", ks.d, ks.p);
            app.disc.emb = None;
        }
    }
}

#[test]
fn groups_are_tested_inside_each_cluster_on_a_map_of_that_cluster_alone() {
    let ctx = egui::Context::default();
    let mut app = split_app();
    app.set_module(Module::DimReduction);
    settle(&mut app, &ctx);
    app.disc.per_sample = 1000;
    app.disc.features = ["CD3-A", "CD4-A", "CD8-A", "FoxP3-A"].iter().map(|f| (f.to_string(), true)).collect();
    app.disc_run_embedding();
    wait_for(&mut app, &ctx, "the map", |a| a.disc.emb.is_some());
    app.disc.cluster_method = embed::ClusterMethod::KMeans;
    app.disc.k = 2;
    app.disc_run_clustering();
    wait_for(&mut app, &ctx, "the clustering", |a| a.disc.clus.is_some());
    app.session.create_group("Control", &[0, 1, 2]).unwrap();
    app.session.create_group("Treated", &[3, 4, 5]).unwrap();
    app.disc.cmp.open = true;
    app.disc_test_inside_clusters();
    wait_for(&mut app, &ctx, "the per-cluster maps", |a| a.disc.cmp.inside.is_some());
    let tests = app.disc.cmp.inside.clone().unwrap().unwrap();
    let res = app.disc.clus.clone().unwrap();
    let high = (0..2).find(|&c| res.counts[c] < res.counts[1 - c]).unwrap();
    for t in &tests {
        eprintln!("{} n {} D {:?} p_samples {:?} err {:?}", t.name, t.n, t.largest_d(), t.sample_p(), t.result.as_ref().err());
    }
    assert_eq!(tests.len(), 2);
    assert_eq!((tests[high].n, tests[1 - high].n), (1800, 4200), "every pooled event of the grouped samples, by cluster");
    let (d_high, p_high) = tests[high].largest_d().expect("tested");
    let (d_low, p_low) = tests[1 - high].largest_d().expect("tested");
    // the split cluster is told apart at the cell level; the unchanged one is not
    assert!(d_high > 2.0 * d_low && p_high < 0.01 && p_low > 0.05, "split cluster D {d_high} p {p_high}; unchanged D {d_low} p {p_low}");
    // every sample counted once: 3 against 3 cannot go below about 0.1
    assert!(tests[high].sample_p().unwrap() >= 0.09);
    // a cluster too small to map on its own is skipped with the reason, not tested on a handful of cells
    let tiny = crate::map_compare::test_inside_clusters(&app.disc.input.clone().unwrap(), &res.labels.iter().map(|l| l.map(|c| if c == high { 0 } else { 1 })).collect::<Vec<_>>(), &["a".into(), "b".into()], &crate::map_compare::Labels { names: vec!["g1".into(), "g2".into()], label: (0..app.disc.input.as_ref().unwrap().n()).map(|i| if i % 50 == 0 { Some(0) } else { None }).collect(), notes: vec![] }).unwrap();
    assert!(tiny.iter().all(|t| t.result.as_ref().is_err_and(|e| e.contains("fewer than"))), "{:?}", tiny.iter().map(|t| t.n).collect::<Vec<_>>());
    settle(&mut app, &ctx);
    let text = crate::map_compare::cluster_tests_text(&tests);
    assert_eq!(text.lines().count(), 2 + 2 + 2, "{text}");
}

#[test]
fn marker_levels_inside_a_cluster_are_compared_between_groups_when_cluster_sizes_do_not_change() {
    let ctx = egui::Context::default();
    // six samples, each 30 % "high" cells (CD3/CD4/CD8 high) and 70 % low; in the three treated samples FoxP3 is
    // brighter in the high cells only (centre 6.5 instead of 5). Cluster sizes are identical between the groups.
    let mut app = App::new();
    for (k, name) in ["c1.fcs", "c2.fcs", "c3.fcs", "t1.fcs", "t2.fcs", "t3.fcs"].iter().enumerate() {
        let treated = k >= 3;
        let mut rng = Rng::new(300 + k as u64);
        let mut ev = Vec::new();
        for i in 0..1000 {
            let high = i % 10 < 3;
            for m in 0..4 {
                let centre = match (high, m) {
                    (false, _) => 0.0,
                    (true, 3) => if treated { 6.5 } else { 5.0 },
                    (true, _) => 5.0,
                };
                let (u1, u2) = (rng.next_f64().max(1e-300), rng.next_f64());
                let z = (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos();
                ev.push(((centre + 0.3 * z) * 180.0 + 40.0) as f32);
            }
        }
        app.session.add_sample(LoadedSample::synthetic(name, &["CD3-A", "CD4-A", "CD8-A", "FoxP3-A"], vec![1e5; 4], ev));
    }
    // a seventh sample with almost no high cells: it must be left out of the high cluster's medians, not counted
    {
        let mut rng = Rng::new(399);
        let mut ev = Vec::new();
        for i in 0..1000 {
            let centre = if i < 5 { 5.0 } else { 0.0 };
            for _ in 0..4 {
                let (u1, u2) = (rng.next_f64().max(1e-300), rng.next_f64());
                ev.push(((centre + 0.3 * (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos()) * 180.0 + 40.0) as f32);
            }
        }
        app.session.add_sample(LoadedSample::synthetic("c4.fcs", &["CD3-A", "CD4-A", "CD8-A", "FoxP3-A"], vec![1e5; 4], ev));
    }
    app.set_module(Module::Clustering);
    settle(&mut app, &ctx);
    app.disc.per_sample = 1000;
    app.disc.cluster_method = embed::ClusterMethod::KMeans;
    app.disc.k = 2;
    app.disc.features = ["CD3-A", "CD4-A", "CD8-A", "FoxP3-A"].iter().map(|f| (f.to_string(), true)).collect();
    app.disc_run_clustering();
    wait_for(&mut app, &ctx, "the clustering", |a| a.disc.clus.is_some());
    app.session.create_group("Control", &[0, 1, 2, 6]).unwrap();
    app.session.create_group("Treated", &[3, 4, 5]).unwrap();
    let (input, res) = (app.disc.input.clone().unwrap(), app.disc.clus.clone().unwrap());

    // cluster SIZES do not differ ...
    let (_, sizes) = embed::clusters_by_group(&app.session, &input, &res);
    let high = sizes.iter().find(|r| r.percents[1].iter().all(|p| (p - 30.0).abs() < 2.0)).expect("a cluster of the high cells").cluster;
    // ... but FoxP3 inside the high cluster does
    let (groups, rows) = app.markers_by_group().unwrap();
    assert_eq!(groups, vec!["Control", "Treated"]);
    assert_eq!(rows.len(), 2 * 4, "one row per cluster x marker");
    let foxp3 = rows.iter().find(|r| r.cluster == high && r.marker == 3).unwrap();
    let mfi = |c: f64| c * 180.0 + 40.0;
    assert!(foxp3.medians[0].iter().all(|m| (m - mfi(5.0)).abs() < 25.0), "control medians near {}: {:?}", mfi(5.0), foxp3.medians[0]);
    assert!(foxp3.medians[1].iter().all(|m| (m - mfi(6.5)).abs() < 25.0), "treated medians near {}: {:?}", mfi(6.5), foxp3.medians[1]);
    // the near-empty sample is left out of the high cluster (fewer than 10 events there) and says so
    assert_eq!((foxp3.medians[0].len(), foxp3.too_few[0]), (3, 1));
    // 3 against 3 with complete separation: the exact two-sided Mann-Whitney p is 0.1, the smallest possible
    assert!((foxp3.p.unwrap() - 0.1).abs() < 1e-9, "{:?}", foxp3.p);
    let tested = rows.iter().filter(|r| r.p.is_some()).count();
    assert_eq!(tested, 8);
    assert!((foxp3.p_adjusted.unwrap() - (0.1 * 8.0f64).min(1.0)).abs() < 1e-9);
    // a marker that did not change is not separated
    let cd3 = rows.iter().find(|r| r.cluster == high && r.marker == 0).unwrap();
    assert!(cd3.p.unwrap() > 0.1, "{:?}", cd3.p);

    // the window shows the marker table, and Copy gives every row
    app.disc.by_group_open = true;
    app.disc.by_group_markers = true;
    settle(&mut app, &ctx);
    let text = app.markers_by_group_text().unwrap();
    assert_eq!(text.lines().count(), 1 + 8, "{text}");
    assert!(text.contains("Control left out") && text.contains("0.10000"), "{text}");
    // ALTRA-29: the agent's text keeps only the rows that pass, or the smallest p, and says how many it left out
    let short = app.markers_by_group_text_for(false).unwrap();
    // here none passes and there are only 8: the 10 smallest p are all of them, so nothing is left out
    assert_eq!(short.lines().count(), text.lines().count(), "{short}");
    assert!(!short.contains("rows shown"), "{short}");
}

#[test]
fn cluster_frequencies_are_compared_between_groups_per_sample_and_the_map_difference_shows_where() {
    use crate::map_split::{difference_rgb, split_panels, SplitBy};
    let ctx = egui::Context::default();
    // four samples of two cell types (all markers high / all low); the "treated" pair has many more of the high type
    let mut app = App::new();
    for (k, (name, high_pct)) in [("c1.fcs", 20usize), ("c2.fcs", 25), ("t1.fcs", 60), ("t2.fcs", 65)].iter().enumerate() {
        let mut rng = Rng::new(70 + k as u64);
        let mut ev = Vec::new();
        for i in 0..1000 {
            let centre = if i % 100 < *high_pct { 5.0 } else { 0.0 };
            for _ in 0..4 {
                let (u1, u2) = (rng.next_f64().max(1e-300), rng.next_f64());
                let z = (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos();
                ev.push(((centre + 0.5 * z) * 150.0 * 1.2 + 40.0) as f32);
            }
        }
        app.session.add_sample(LoadedSample::synthetic(name, &["CD3-A", "CD4-A", "CD8-A", "FoxP3-A"], vec![1e5; 4], ev));
    }
    app.set_module(Module::Clustering);
    settle(&mut app, &ctx);
    app.disc.per_sample = 1000;
    app.disc.cluster_method = embed::ClusterMethod::KMeans;
    app.disc.k = 2;
    app.disc_run_clustering();
    wait_for(&mut app, &ctx, "the clustering", |a| a.disc.clus.is_some());
    let (input, res) = (app.disc.input.clone().unwrap(), app.disc.clus.clone().unwrap());
    assert!(res.separation > 0.5, "two real groups: {}", res.separation);

    // without groups there is nothing to compare, and the window says so
    assert!(embed::clusters_by_group(&app.session, &input, &res).0.is_empty());
    app.disc.by_group_open = true;
    settle(&mut app, &ctx);

    app.session.create_group("Control", &[0, 1]).unwrap();
    app.session.create_group("Treated", &[2, 3]).unwrap();
    let (groups, rows) = embed::clusters_by_group(&app.session, &input, &res);
    assert_eq!(groups, vec!["Control", "Treated"]);
    assert_eq!(rows.len(), 2);
    // the cluster of the "high" cells: 20 % and 25 % of the control samples, 60 % and 65 % of the treated ones
    let high = rows.iter().find(|r| r.percents[1][0] > 50.0).expect("one cluster is the high cells");
    let close = |got: &[f64], want: [f64; 2]| got.iter().zip(want).all(|(g, w)| (g - w).abs() < 1.0);
    assert!(close(&high.percents[0], [20.0, 25.0]) && close(&high.percents[1], [60.0, 65.0]), "{:?}", high.percents);
    // every sample counts once: with two against two the smallest possible two-sided p is 1/3, and it is reported as that
    assert!((high.p.unwrap() - 1.0 / 3.0).abs() < 1e-9, "{:?}", high.p);
    assert!((high.p_adjusted.unwrap() - 2.0 / 3.0).abs() < 1e-9, "multiplied by the two clusters tested");
    // the two clusters' shares add up to everything in each sample
    for g in 0..2 {
        for s in 0..2 {
            assert!((rows[0].percents[g][s] + rows[1].percents[g][s] - 100.0).abs() < 1e-9);
        }
    }
    let text = app.clusters_by_group_text().unwrap();
    assert!(text.lines().count() == 3 && text.contains("Control mean %") && text.contains("0.33333"), "{text}");
    settle(&mut app, &ctx);
    // ALTRA-26: a group sharing samples with one before it is left out (its samples would count twice)
    app.session.create_group("Solo", &[0]).unwrap();
    let (g3, r3) = embed::clusters_by_group(&app.session, &input, &res);
    assert_eq!(g3, vec!["Control", "Treated"]);
    assert!(r3.iter().all(|r| r.p.is_some()));
    let pooled = |s: usize| s < 4;
    assert_eq!(embed::tested_groups(&app.session, &pooled, None).1, vec!["Solo (shares samples with Control)".to_string()]);
    assert!(embed::check_test_groups(&app.session, &pooled, &["Control".into(), "Solo".into()]).unwrap_err().contains("is in both"));
    // a group with a single sample cannot be tested, and no p is invented
    let named = ["Solo".to_string(), "Treated".to_string()];
    assert!(embed::check_test_groups(&app.session, &pooled, &named).is_ok());
    let (g3, r3) = embed::clusters_by_group_in(&app.session, &input, &res, Some(&named));
    assert_eq!(g3, vec!["Treated", "Solo"], "the named groups, in the workspace's order");
    assert!(r3.iter().all(|r| r.p.is_none() && r.p_adjusted.is_none()));

    // the difference of two panels: blue where the first has fewer events, red where it has more, white where alike
    let xy: Vec<f64> = input.rows.iter().enumerate().flat_map(|(i, _)| if res.labels[i] == Some(high.cluster) { [8.0, 8.0] } else { [2.0, 2.0] }).collect();
    let panels = split_panels(&app.session, &input, SplitBy::Group);
    let (ctl, trt) = (panels.iter().position(|p| p.title == "Control").unwrap(), panels.iter().position(|p| p.title == "Treated").unwrap());
    let range = crate::density::Range { x0: 0.0, x1: 10.0, y0: 0.0, y1: 10.0 };
    let img = difference_rgb(&xy, &panels[ctl].events, &panels[trt].events, range, 40, 40);
    let at = |x: usize, y: usize| [img[(y * 40 + x) * 3], img[(y * 40 + x) * 3 + 1], img[(y * 40 + x) * 3 + 2]];
    let (high_px, low_px) = (at(32, 7), at(8, 31)); // (8, 8) and (2, 2) in data space; row 0 is the top
    assert!(high_px[2] == 255 && high_px[0] < 120, "Control has FEWER high cells than Treated: blue, got {high_px:?}");
    // about 2-fold more: clearly red on the log fold-change scale (full colour is 4-fold)
    assert!(low_px[0] == 255 && low_px[2] < 160, "and more low cells: red, got {low_px:?}");
    assert_eq!(at(20, 20), [255, 255, 255], "nothing where neither has events");
    assert!(difference_rgb(&xy, &panels[ctl].events, &panels[ctl].events, range, 40, 40).iter().all(|&b| b == 255), "a panel minus itself is blank");
}

#[test]
fn the_cross_entropy_test_compares_groups_samples_and_map_gates_and_changed_regions_colour_the_map() {
    use crate::map_compare::Partition;
    let ctx = egui::Context::default();
    let mut app = marker_app();
    app.set_module(Module::DimReduction);
    settle(&mut app, &ctx);
    app.disc.per_sample = 300;
    app.disc.umap = false;
    app.disc.perplexity = 20.0;
    app.disc_run_embedding();
    wait_for(&mut app, &ctx, "the embedding", |a| a.disc.emb.is_some());
    let n = app.disc.input.as_ref().unwrap().n();

    // by sample needs no groups; the window is open while it runs and while it shows the result
    app.disc.cmp.open = true;
    app.disc.cmp.by = Partition::Sample;
    app.disc_run_cross_entropy_test();
    wait_for(&mut app, &ctx, "the cross entropy test", |a| a.disc.cmp.result.is_some());
    settle(&mut app, &ctx);
    let values = app.disc.cmp.values.clone().expect("one value per pooled event");
    assert!(values.ce.len() == n && values.ce.iter().all(|v| v.is_finite()));
    assert!(values.method.contains("perplexity 20"), "{}", values.method);
    let by_sample = app.disc.cmp.result.clone().unwrap().unwrap();
    assert_eq!((by_sample.cells.names.len(), by_sample.cells.pairs.len()), (2, 1));
    assert_eq!(by_sample.cells.n.iter().sum::<usize>(), n, "every pooled event is in exactly one sample");
    let d = by_sample.cells.pairs[0].d;
    assert!((0.0..=1.0).contains(&d) && by_sample.samples.is_none());
    let text = app.map_comparison_text().unwrap();
    assert!(text.contains("KS D") && text.contains("read D"), "{text}");

    // by group without groups: a reason, not a number; the values are reused, nothing is recomputed
    app.disc.cmp.by = Partition::Group;
    app.disc_run_cross_entropy_test();
    assert!(app.disc.cmp.result.as_ref().unwrap().as_ref().unwrap_err().contains("two sample groups"), "{}", app.status);
    assert!(app.map_comparison_text().is_none());
    app.session.create_group("Control", &[0]).unwrap();
    app.session.create_group("Treated", &[1]).unwrap();
    app.disc_run_cross_entropy_test();
    let by_group = app.disc.cmp.result.clone().unwrap().unwrap();
    assert_eq!(by_group.cells.names, vec!["Control", "Treated"]);
    assert!((by_group.cells.pairs[0].d - d).abs() < 1e-12, "one sample per group is the same split as by sample");
    assert!(by_group.samples.is_none() && by_group.notes.iter().any(|x| x.contains("at least two pooled samples")), "{:?}", by_group.notes);
    settle(&mut app, &ctx);

    // changed regions colour the map and can be chosen again from the colour list
    app.disc_colour_changed_regions(0, 1);
    assert!(app.status.contains("blue = more Control"), "{}", app.status);
    let (share, a, b) = app.disc.cmp.changed.clone().unwrap();
    assert_eq!((a.as_str(), b.as_str(), share.share.len()), ("Control", "Treated", n));
    assert!(share.share.iter().all(|s| s.is_some_and(|v| (0.0..=1.0).contains(&v))) && (share.expected - 0.5).abs() < 1e-12);
    app.disc_colour_changed_regions(0, 0);
    assert!(app.status.contains("two different groups"), "{}", app.status);
    settle(&mut app, &ctx);

    // populations gated on the map are a partition too
    app.disc.cmp.by = Partition::MapGate;
    app.disc_run_cross_entropy_test();
    assert!(app.disc.cmp.result.as_ref().unwrap().as_ref().unwrap_err().contains("draw gates"), "{}", app.status);
    app.disc_open_map();
    let Tab::Graph(w) = app.ws.tab else { panic!() };
    settle(&mut app, &ctx);
    let r = app.ws.graphs[&w].range.unwrap();
    let mid = (r.x0 + r.x1) / 2.0;
    app.session.commit_shape(w, &Shape::Rect { x0: r.x0, x1: mid, y0: r.y0, y1: r.y1 }, "Left").unwrap();
    app.session.commit_shape(w, &Shape::Rect { x0: mid, x1: r.x1 + 1.0, y0: r.y0, y1: r.y1 + 1.0 }, "Right").unwrap();
    app.disc_run_cross_entropy_test();
    let gates = app.disc.cmp.result.clone().unwrap().unwrap();
    assert_eq!(gates.cells.names, vec!["Left", "Right"]);
    assert!(gates.cells.n.iter().all(|c| *c > 0) && gates.cells.n.iter().sum::<usize>() <= n, "{:?}", gates.cells.n);

    // a new map voids what was computed from the old one
    app.set_module(Module::DimReduction);
    app.disc.seed += 1;
    app.disc_run_embedding();
    wait_for(&mut app, &ctx, "the second embedding", |a| a.disc.cmp.values.is_none() && a.disc.emb.is_some() && !a.disc.is_busy());
    assert!(app.disc.cmp.result.is_none() && app.disc.cmp.changed.is_none());
    assert_ne!(app.disc.color, super::discover_view::ColorBy::Changed);
}

/// Pictures of the real screens, for review (run by hand):
/// `SF_SNAPSHOT_DIR=<folder> SF_SNAPSHOT=workstation,compensation cargo test -p sf-app --release --lib snapshots -- --ignored`
/// Scenes are module labels in lower case without spaces or dots ("dimreduction"); empty = every module.
/// Loads three real Treg-exp01 samples and opens All Events in a graph.
#[test]
#[ignore]
fn snapshots() {
    let dir = sf_fcs::test_assets().join("Treg-exp01");
    if !dir.join("TREG_G1-1_014.fcs").exists() {
        eprintln!("SKIPPED: Treg-exp01 missing");
        return;
    }
    let out = std::env::var_os("SF_SNAPSHOT_DIR").map(std::path::PathBuf::from).unwrap_or_else(|| std::env::temp_dir().join("sf-snapshots"));
    std::fs::create_dir_all(&out).unwrap();
    let want: Vec<String> = std::env::var("SF_SNAPSHOT").unwrap_or_default().split(',').filter(|s| !s.is_empty()).map(|s| s.to_lowercase()).collect();
    let (w, h) = (std::env::var("SF_SNAPSHOT_W").ok().and_then(|v| v.parse().ok()).unwrap_or(1440usize), 900usize);
    let ctx = egui::Context::default();
    let mut snap = super::snapshot::Snapshotter::default();
    let mut app = App::new();
    app.theme_choice = match std::env::var("SF_THEME").as_deref() {
        Ok("light") => theme::Choice::Light,
        _ => theme::Choice::Dark,
    };
    app.load_files(&["TREG_G1-1_014.fcs", "TREG_G1-2_015.fcs", "TREG_G2-1_018.fcs"].iter().map(|f| dir.join(f)).collect::<Vec<_>>());
    let _ = app.open_tab(0, GateTree::ROOT);
    let mut t = 1.0;
    let run = |app: &mut App, snap: &mut super::snapshot::Snapshotter, t: &mut f64, n: usize| {
        let mut last = None;
        for _ in 0..n {
            *t += 0.05;
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(w as f32, h as f32))), time: Some(*t), ..Default::default() };
            let o = ctx.run(input, |c| app.show(c));
            snap.update(&o.textures_delta);
            last = Some(o);
        }
        last.unwrap()
    };
    if want.iter().any(|w| w == "imaging") {
        // The Image Wall beside a plot of two image features, on the synthetic S8-like run (SF_IMAGING_DEMO = the
        // folder holding s8_demo.fcs, images\ and truth.json), event 2 picked: imaging-light.png / imaging-dark.png
        // at 1600 x 1000 points, at 1x and at 2x (imaging-light-2x.png, ...)
        use sf_core::json::Json;
        let Some(demo) = std::env::var_os("SF_IMAGING_DEMO").map(std::path::PathBuf::from) else {
            eprintln!("SKIPPED: SF_IMAGING_DEMO is not set");
            return;
        };
        let truth = Json::parse(&std::fs::read_to_string(demo.join("truth.json")).unwrap()).unwrap();
        let evs = truth.get("events").and_then(Json::as_arr).unwrap().to_vec();
        let of_kind = |kind: &str| -> Json { Json::Arr(evs.iter().filter(|e| e.get("kind").and_then(Json::as_str) == Some(kind) && e.get("has_image").and_then(Json::as_bool) == Some(true)).filter_map(|e| e.get("event").cloned()).collect()) };
        for (scale, dark) in [(1.0f32, false), (1.0, true), (2.0, false), (2.0, true)] {
            let mut app = App::new();
            app.theme_choice = if dark { theme::Choice::Dark } else { theme::Choice::Light };
            app.load_files(&[demo.join("s8_demo.fcs")]);
            app.set_headless();
            let steps = [
                ("link_images", Json::obj().with("path", Json::Str(demo.join("images").display().to_string())).with("has_image_gate", Json::Bool(true))),
                ("compute_image_features", j(r#"{"texture":true}"#)),
                ("image_set", Json::obj().with("name", Json::Str("round singles".into())).with("add", of_kind("round")).with("make_population", Json::Bool(true))),
                ("image_set", Json::obj().with("name", Json::Str("elongated singles".into())).with("add", of_kind("elongated")).with("make_population", Json::Bool(true))),
                ("train_image_classifier", j(r#"{"name":"shape","classes":[{"label":"round","population":["Set: round singles"]},{"label":"elongated","population":["Set: elongated singles"]}],"trees":200,"seed":7}"#)),
                ("classify_images", j(r#"{"model":"shape"}"#)),
            ];
            for (tool, input) in steps {
                let r = app.run_tool(tool, &input);
                assert!(!r.is_error, "{tool}: {}", r.text);
            }
            let plot = app.open_tab(0, GateTree::ROOT).unwrap();
            let (xs, ys) = (app.session.default_scale_of(0, "Img-Ch1-Eccentricity"), app.session.default_scale_of(0, "Img-Ch1-Area"));
            if let Some(w) = app.session.window_mut(plot) {
                w.x_chan = "Img-Ch1-Eccentricity".into();
                w.y_chan = "Img-Ch1-Area".into();
                w.x_scale = xs;
                w.y_scale = ys;
            }
            app.open_image_wall(0, GateTree::ROOT).unwrap();
            app.pick_event(0, 2);
            app.img.set_name = "Doublets".into();
            app.set_module(Module::Workstation);
            app.set_dock(super::docks::Side::Left, true);
            app.set_dock(super::docks::Side::Right, true);
            let ctx = egui::Context::default();
            ctx.set_pixels_per_point(scale);
            let mut snap = super::snapshot::Snapshotter::default();
            let (pw, ph) = (1600.0f32, 1000.0f32);
            let mut last = None;
            for k in 0..10 {
                let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(pw, ph))), time: Some(1.0 + k as f64 * 0.05), ..Default::default() };
                let o = ctx.run(input, |c| app.show(c));
                snap.update(&o.textures_delta);
                last = Some(o);
            }
            let o = last.unwrap();
            let (wpx, hpx) = ((pw * scale) as usize, (ph * scale) as usize);
            let rgba = snap.render(&ctx, &o, wpx, hpx);
            let name = format!("imaging-{}{}.png", if dark { "dark" } else { "light" }, if scale > 1.0 { "-2x" } else { "" });
            super::snapshot::write_png(&out.join(name), wpx, hpx, &rgba).unwrap();
        }
        return;
    }
    if want.iter().any(|w| w == "qcclean") {
        // the QC screen's Cleaning view on one Treg-exp01 tube (SF_QC_FILE, default the Zombie AF700 tube) with one method
        // (SF_QC_METHOD, default StreamFLOW QC), for the design demo
        let choice = app.theme_choice;
        let mut app = App::new();
        app.theme_choice = choice;
        app.load_files(&[dir.join(std::env::var("SF_QC_FILE").unwrap_or_else(|_| "TREG_ZOMBIE AL700_003.fcs".into()))]);
        app.show_qc_cleaning(&std::env::var("SF_QC_METHOD").unwrap_or_else(|_| "streamflow".into()));
        let _ = run(&mut app, &mut snap, &mut t, 4);
        while !app.qc_idle() {
            std::thread::sleep(std::time::Duration::from_millis(50));
            let _ = run(&mut app, &mut snap, &mut t, 1);
        }
        let o = run(&mut app, &mut snap, &mut t, 8);
        let rgba = snap.render(&ctx, &o, w, h);
        let suffix = if theme::is_dark() { "dark" } else { "light" };
        super::snapshot::write_png(&out.join(format!("qcclean-{suffix}.png")), w, h, &rgba).unwrap();
        return;
    }
    if want.iter().any(|w| w == "plate") {
        // Layout ▸ Plate on the FCS files of SF_PLATE_DIR (files named with their wells, e.g. ..._A01.fcs; default the
        // Treg-exp01 tubes, which have no wells and so show the placement list), coloured by event count, the sample
        // of well C02 selected; SF_PLATE_VALUES=1 prints the values in the wells
        let pdir = std::env::var_os("SF_PLATE_DIR").map(std::path::PathBuf::from).unwrap_or_else(|| dir.clone());
        let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(&pdir).unwrap().filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.extension().is_some_and(|x| x == "fcs")).collect();
        files.sort();
        let choice = app.theme_choice;
        let mut app = App::new();
        app.theme_choice = choice;
        app.load_files(&files);
        app.set_module(Module::Layout);
        app.lay.tab = super::layout_view::LayTab::Plate;
        app.lay.plate.values = std::env::var("SF_PLATE_VALUES").as_deref() == Ok("1");
        let _ = run(&mut app, &mut snap, &mut t, 3);
        app.plate_select_well(2 * 12 + 1);
        let o = run(&mut app, &mut snap, &mut t, 6);
        let rgba = snap.render(&ctx, &o, w, h);
        let suffix = if theme::is_dark() { "dark" } else { "light" };
        let tag = if app.lay.plate.values { "-values" } else { "" };
        super::snapshot::write_png(&out.join(format!("plate{tag}-{suffix}.png")), w, h, &rgba).unwrap();
        return;
    }
    if want.iter().any(|w| w == "wizard") {
        let mut all: Vec<std::path::PathBuf> = std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.extension().is_some_and(|x| x == "fcs")).collect();
        all.sort();
        let mut app = App::new();
        app.theme_choice = if std::env::var("SF_THEME").as_deref() == Ok("light") { theme::Choice::Light } else { theme::Choice::Dark };
        app.load_files(&all);
        app.set_module(Module::Compensation);
        let _ = run(&mut app, &mut snap, &mut t, 3);
        app.open_comp_wizard();
        let o = run(&mut app, &mut snap, &mut t, 8);
        let rgba = snap.render(&ctx, &o, w, h);
        let suffix = if theme::is_dark() { "dark" } else { "light" };
        super::snapshot::write_png(&out.join(format!("wizard-{suffix}.png")), w, h, &rgba).unwrap();
        return;
    }
    if want.iter().any(|w| w == "layout-editor") {
        // the Layout editor as in the approved demo: one plot per Treg tube in a row, the third held mid-drag and
        // snapped to the top edge of the two beside it (dashed guide and its note), the named-layout picker
        app.set_module(Module::Layout);
        app.lay.tab = super::layout_view::LayTab::Editor;
        let names: Vec<String> = app.session.samples().iter().map(|s| s.name.clone()).collect();
        let chans = app.session.sample(0).channels.clone();
        let y_chan = if chans.iter().any(|c| c == "FSC-W") { "FSC-W" } else { "SSC-A" };
        let plot = |doc: &mut crate::layout_doc::LayoutDoc, at: (f32, f32), sample: &str| {
            let id = doc.add_tile(at, 206.0, 232.0);
            let t = doc.tile_mut(id).unwrap();
            (t.x_chan, t.y_chan) = ("FSC-A".into(), y_chan.into());
            t.add_layer(sample, LayerRole::Iterator);
            id
        };
        app.lay.ed.doc = crate::layout_doc::LayoutDoc::new("Treg figure 1");
        plot(&mut app.lay.ed.doc, (150.0, 178.0), &names[0]);
        plot(&mut app.lay.ed.doc, (396.0, 178.0), &names[1]);
        for n in ["FMO panel", "QC overview"] {
            let mut other = app.lay.ed.doc.clone();
            other.name = n.into();
            app.lay.ed.named.push(other);
        }
        app.layout_save_as("Treg figure 1").unwrap();
        let _ = run(&mut app, &mut snap, &mut t, 4);
        // the third plot is added (one undo step), then dragged up until its top meets the others'
        let third = plot(&mut app.lay.ed.doc, (642.0, 330.0), &names[2]);
        let _ = run(&mut app, &mut snap, &mut t, 4);
        let (rect, scale) = app.lay.ed.canvas.unwrap();
        let tile = app.lay.ed.doc.tile(third).unwrap().clone();
        let top = app.lay.ed.doc.tiles[0].y;
        let from = Pos2::new(rect.left() + (tile.x + 100.0) * scale, rect.top() + (tile.y + 120.0) * scale);
        let to = Pos2::new(from.x, from.y - (tile.y - top - 2.5) * scale);
        let held = |app: &mut App, snap: &mut super::snapshot::Snapshotter, t: &mut f64, events: Vec<egui::Event>| {
            *t += 0.05;
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(w as f32, h as f32))), time: Some(*t), events, ..Default::default() };
            let o = ctx.run(input, |c| app.show(c));
            snap.update(&o.textures_delta);
            o
        };
        held(&mut app, &mut snap, &mut t, vec![egui::Event::PointerMoved(from)]);
        held(&mut app, &mut snap, &mut t, vec![egui::Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() }]);
        let mut o = None;
        for k in 1..=8 {
            let f = k as f32 / 8.0;
            o = Some(held(&mut app, &mut snap, &mut t, vec![egui::Event::PointerMoved(Pos2::new(from.x, from.y + (to.y - from.y) * f))]));
        }
        for _ in 0..3 {
            o = Some(held(&mut app, &mut snap, &mut t, vec![]));
        }
        assert!(!app.lay.ed.guides.is_empty(), "the third plot snapped: {:?}", app.lay.ed.doc.tile(third));
        let rgba = snap.render(&ctx, o.as_ref().unwrap(), w, h);
        let suffix = if theme::is_dark() { "dark" } else { "light" };
        super::snapshot::write_png(&out.join(format!("layout-editor-{suffix}.png")), w, h, &rgba).unwrap();
        return;
    }
    if want.iter().any(|w| w == "review") {
        // the Inspector's Gate review tab on a scatter gate drawn on the first sample
        let g = app.run_tool("create_gate", &j(r#"{"sample":0,"parent":[],"name":"Cells","type":"rectangle","x_channel":"FSC-A","y_channel":"SSC-A","x_min":40000,"x_max":230000,"y_min":10000,"y_max":200000}"#));
        assert!(!g.is_error, "{}", g.text);
        app.set_module(Module::Workstation);
        app.set_dock(super::docks::Side::Right, true);
        app.ws.review_tab = true;
        app.run_gate_review(0, vec!["Cells".into()]);
        let o = run(&mut app, &mut snap, &mut t, 8);
        let rgba = snap.render(&ctx, &o, w, h);
        let suffix = if theme::is_dark() { "dark" } else { "light" };
        super::snapshot::write_png(&out.join(format!("review-{suffix}.png")), w, h, &rgba).unwrap();
        return;
    }
    if want.iter().any(|w| w == "differential") {
        // Stats Comparison asking which clusters change in abundance (MASC), after clustering the three samples
        app.set_headless();
        let c = app.run_tool("run_clustering", &j(r#"{"method":"kmeans","k":6,"seed":3,"events_per_sample":3000}"#));
        assert!(!c.is_error, "{}", c.text);
        app.run_tool("wait_for_job", &j("{}"));
        app.set_module(Module::StatsComparison);
        let _ = run(&mut app, &mut snap, &mut t, 2);
        app.cmp.groups = vec!["G1".into(), "G1".into(), "G2".into()];
        app.cmp.question = 1;
        app.run_comparison();
        let o = run(&mut app, &mut snap, &mut t, 8);
        let rgba = snap.render(&ctx, &o, w, h);
        let suffix = if theme::is_dark() { "dark" } else { "light" };
        super::snapshot::write_png(&out.join(format!("differential-{suffix}.png")), w, h, &rgba).unwrap();
        return;
    }
    if want.iter().any(|w| w == "panel") {
        // Panel Designer on the multi-stain single-stain controls: six named markers, dye brightness = each control's
        // stain index from compute_compensation
        let ms = sf_fcs::test_assets().join("fcs/multi stain");
        let choice = app.theme_choice;
        let mut app = App::new();
        app.theme_choice = choice;
        let files: Vec<std::path::PathBuf> = ["fitc alone", "pe alone", "apc alone", "AF700 alone", "bv421 alone", "bv711 alone", "unstained"].iter().map(|n| ms.join(format!("{n}.fcs"))).collect();
        app.load_files(&files);
        app.set_headless();
        let p = app.run_tool("set_panel", &j(r#"{"markers":{"FITC-A":"CD3","PE-A":"CD25","APC-A":"CD4","Alexa Fluor 700-A":"CD8","BV421-A":"FoxP3","BV711-A":"CD127"}}"#));
        assert!(!p.is_error, "{}", p.text);
        let c = app.run_tool("compute_compensation", &j(r#"{"method":"refined"}"#));
        assert!(!c.is_error, "{}", c.text);
        for (m, l) in [("CD25", super::panel_view::Level::Dim), ("FoxP3", super::panel_view::Level::Dim), ("CD3", super::panel_view::Level::Bright), ("CD4", super::panel_view::Level::Bright)] {
            app.pd.expr.insert(m.into(), l);
        }
        app.pd.measured = true;
        app.set_module(Module::PanelDesigner);
        app.pb.tab = super::panel_builder::Tab::Controls;
        app.pd_assign();
        let _ = run(&mut app, &mut snap, &mut t, 6);
        assert!(app.pd.report.is_some(), "{:?}", app.pd.note);
        let o = run(&mut app, &mut snap, &mut t, 4);
        let rgba = snap.render(&ctx, &o, w, h);
        let suffix = if theme::is_dark() { "dark" } else { "light" };
        super::snapshot::write_png(&out.join(format!("panel-{suffix}.png")), w, h, &rgba).unwrap();
        return;
    }
    if let Some(tab) = want.iter().find_map(|w| w.strip_prefix("panelbuilder")) {
        // the Panel Builder on the dye database and product list named by STREAMFLOW_DYE_LIBRARY and
        // STREAMFLOW_ANTIBODY_PRODUCTS, the example panel suggested: panelbuilder (Panel), panelbuilder-viewer,
        // panelbuilder-order, panelbuilder-alts (the alternatives of CD25 open)
        app.set_module(Module::PanelDesigner);
        app.pb_suggest();
        let _ = run(&mut app, &mut snap, &mut t, 4);
        match tab {
            "-viewer" => app.pb.tab = super::panel_builder::Tab::Viewer,
            "-order" => app.pb.tab = super::panel_builder::Tab::Order,
            "-selected" => app.pb.sel = app.pb.markers.iter().position(|m| m.name == "CD25"),
            "-spread" => app.pb.show_spread = true,
            "-edit" => app.pb.edit_cyt = true,
            "-rows" => app.pb.result = None, // before any suggestion
            t if t.starts_with("-full") => {
                // a panel too big for the cytometer: -full, -fullroom, -fulltry, -fullshared, -fulltubes, -fullblock
                let names = r#"{"cytometer":"16","markers":["CD45","CD3","CD4","CD8","CD45RA","CCR7","CD25","CD127","PD-1","CD19","IgD","CD38","CD14","CD16","CD56","HLA-DR","CD11c","CD123"]}"#;
                let names = if t.starts_with("-fullbig") { r#"{"cytometer":"16","any_fluorochrome":true,"markers":["CD45","CD3","CD4","CD8","CD45RA","CCR7","CD25","CD127","PD-1","CD19","IgD","CD38","CD14","CD16","CD56","HLA-DR","CD11c","CD123"]}"# } else if t == "-fullroom" { r#"{"cytometer":"16","markers":["CD45","CD3","CD4","CD8","PD-1","CD19","CD38","CD14","HLA-DR","CD11c"]}"# } else { names };
                let o = app.run_tool("plan_panel", &j(names));
                eprintln!("{}", o.text);
                use super::panel_builder::Act;
                let row = |app: &App, n: &str| app.pb.markers.iter().position(|m| m.name == n).unwrap_or(0);
                let (cd8, igd, by) = (row(&app, "CD8"), row(&app, "IgD"), row(&app, "CD19"));
                match t {
                    "-fullroom" => {
                        let d = app.pb.full.room.first().map(|r| r.detector);
                        app.pb_apply(vec![Act::Room(d)]);
                    }
                    "-fulltry" => {
                        let r = &app.pb.result.as_ref().unwrap().1;
                        let (from, to) = if r.assign[igd].is_none() { (igd, cd8) } else { (cd8, igd) };
                        let d = r.why[to].as_ref().unwrap().detector;
                        app.pb_apply(vec![Act::TryOn(from, d)]);
                    }
                    "-fullshared" | "-fullbig" => app.pb_apply(vec![Act::Share(cd8, igd, by)]),
                    "-fulltubes" => app.pb.tab = super::panel_builder::Tab::Tubes,
                    "-fullblock" => {
                        app.pb_apply(vec![Act::Share(cd8, igd, by), Act::FcBlock(true)]);
                        app.pb.tab = super::panel_builder::Tab::Tubes;
                    }
                    _ => {}
                }
            }
            r if r.starts_with("-rehearse") => {
                // the single stains in the folder SF_STAINS: -rehearse, -rehearsedim (APC at 2 % beside PE-Cy5)
                let choice = app.theme_choice;
                app.new_workspace_now();
                app.theme_choice = choice;
                let dir = std::env::var("SF_STAINS").expect("SF_STAINS: a folder of single-stain FCS files");
                let mut files: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|e| e == "fcs")).collect();
                files.sort();
                files.iter().for_each(|f| { app.session.load_fcs(f).unwrap(); });
                app.set_module(Module::PanelDesigner);
                let o = app.run_tool("plan_panel", &j(r#"{"cytometer":"16","any_fluorochrome":true,"markers":["CD45","CD3","CD4","CD8","CD25","CD127","PD-1","CD19","CD38","CD14"]}"#));
                eprintln!("{}", o.text.lines().take(14).collect::<Vec<_>>().join("\n"));
                eprintln!("{}", app.run_tool("rehearse_double_stain", &j("{}")).text);
                if r == "-rehearsedim" {
                    eprintln!("{}", app.run_tool("rehearse_double_stain", &j(r#"{"dye":"APC","beside":"PE-Cy5","dye_brightness_pct":2}"#)).text);
                }
            }
            "-alts" => {
                let i = app.pb.markers.iter().position(|m| m.name == "CD25").unwrap_or(0);
                ctx.memory_mut(|m| m.open_popup(egui::Id::new(("pb_alts", i))));
            }
            _ => {}
        }
        let o = run(&mut app, &mut snap, &mut t, 4);
        let rgba = snap.render(&ctx, &o, w, h);
        let suffix = if theme::is_dark() { "dark" } else { "light" };
        super::snapshot::write_png(&out.join(format!("panelbuilder{tab}-{suffix}.png")), w, h, &rgba).unwrap();
        eprintln!("{}", app.status);
        return;
    }
    if want.iter().any(|w| w == "assays") {
        // Assays opened on the three Treg tubes: Dose-response with its inputs, before any dose is given
        app.set_module(Module::Assays);
        let o = run(&mut app, &mut snap, &mut t, 4);
        let rgba = snap.render(&ctx, &o, w, h);
        let suffix = if theme::is_dark() { "dark" } else { "light" };
        super::snapshot::write_png(&out.join(format!("assays-{suffix}.png")), w, h, &rgba).unwrap();
        return;
    }
    if want.iter().any(|w| w == "batches") {
        // Cross-Sample's Batches tab: the three Treg tubes (one run batch) and compare_samples with the groups G1, G1, G2
        app.set_headless();
        app.cmp.groups = vec!["G1".into(), "G1".into(), "G2".into()];
        let d = app.run_tool("compare_samples", &j(r#"{"samples":[0,1,2],"groups":{"G1":[0,1],"G2":[2]}}"#));
        assert!(!d.is_error, "{}", d.text);
        app.set_module(Module::CrossSample);
        app.xs.tab = super::cross_view::Tab::Batches;
        let o = run(&mut app, &mut snap, &mut t, 8);
        let rgba = snap.render(&ctx, &o, w, h);
        let suffix = if theme::is_dark() { "dark" } else { "light" };
        super::snapshot::write_png(&out.join(format!("batches-{suffix}.png")), w, h, &rgba).unwrap();
        return;
    }
    if want.iter().any(|w| w == "mapquality" || w == "clusterstab") {
        // Dim. Reduction's Quality tab on a UMAP of the three samples; Clustering's Stability tab and Cluster table after FlowSOM with k auto
        app.set_headless();
        let d = app.run_tool("run_dim_reduction", &j(r#"{"samples":[0,1],"events_per_sample":1500,"method":"umap","seed":1}"#));
        assert!(!d.is_error, "{}", d.text);
        app.run_tool("wait_for_job", &j("{}"));
        let stab = want.iter().any(|w| w == "clusterstab");
        if stab {
            let c = app.run_tool("run_clustering", &j(r#"{"method":"flowsom","k":"auto","seed":3}"#));
            assert!(!c.is_error, "{}", c.text);
            app.run_tool("wait_for_job", &j("{}"));
            let s = app.run_tool("check_cluster_stability", &j("{}"));
            assert!(!s.is_error, "{}", s.text);
            app.set_module(Module::Clustering);
            app.disc.stability_tab = true;
        } else {
            app.set_module(Module::DimReduction);
            app.disc.quality_tab = true;
        }
        app.set_dock(super::docks::Side::Right, true);
        let o = run(&mut app, &mut snap, &mut t, 8);
        let rgba = snap.render(&ctx, &o, w, h);
        let suffix = if theme::is_dark() { "dark" } else { "light" };
        let name = if stab { "clusterstab" } else { "mapquality" };
        super::snapshot::write_png(&out.join(format!("{name}-{suffix}.png")), w, h, &rgba).unwrap();
        return;
    }
    if want.iter().any(|w| w == "clusters" || w == "qcrules") {
        // Clustering with one cluster approved and another looked at, the same map in Dim. Reduction, and the QC rules on three files
        let suffix = if theme::is_dark() { "dark" } else { "light" };
        let save = |app: &mut App, snap: &mut super::snapshot::Snapshotter, t: &mut f64, name: &str| {
            let o = run(app, snap, t, 8);
            super::snapshot::write_png(&out.join(format!("{name}-{suffix}.png")), w, h, &snap.render(&ctx, &o, w, h)).unwrap();
        };
        if want.iter().any(|w| w == "clusters") {
            app.set_headless();
            for (tool, input) in [("run_dim_reduction", r#"{"samples":[0,1,2],"events_per_sample":2000,"method":"umap","seed":1}"#), ("run_clustering", r#"{"method":"flowsom","k":8,"seed":3}"#)] {
                let r = app.run_tool(tool, &j(input));
                assert!(!r.is_error, "{}", r.text);
                app.run_tool("wait_for_job", &j("{}"));
            }
            app.set_module(Module::Clustering);
            let t0 = std::time::Instant::now();
            while t0.elapsed().as_secs() < 40 && app.disc.stability.is_none() {
                let _ = run(&mut app, &mut snap, &mut t, 1);
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            app.disc_look_at(Some(1), false);
            app.disc_name(&[1], "CD4 T cells");
            app.approve_now(&[1], embed::Scope::FullFile);
            app.disc_look_at(Some(4), false);
            save(&mut app, &mut snap, &mut t, "clusters");
            app.set_module(Module::DimReduction);
            save(&mut app, &mut snap, &mut t, "clusters-map");
            app.set_module(Module::Workstation);
            save(&mut app, &mut snap, &mut t, "clusters-tree");
        }
        if want.iter().any(|w| w == "qcrules") {
            app.set_module(Module::Qc);
            let _ = run(&mut app, &mut snap, &mut t, 1);
            app.qc.picked = Some(1);
            app.qc.view = qc_view::QcView::Cleaning;
            app.qc.own = vec![None, Some(2), None];
            app.qc.runs_kept.make_all = true;
            for _ in 0..2000 {
                let _ = run(&mut app, &mut snap, &mut t, 1);
                if app.qc_idle() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            app.qc.clean_method = 0;
            app.qc_want_all(Some(0));
            while !app.qc_idle() {
                let _ = run(&mut app, &mut snap, &mut t, 1);
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            save(&mut app, &mut snap, &mut t, "qcrules");
            app.set_module(Module::CrossSample);
            app.run_cross_sample();
            save(&mut app, &mut snap, &mut t, "qcrules-cross");
        }
        return;
    }
    if want.iter().any(|w| w == "engines") {
        // PHATE and the t mixture on three real files, ComBat between them, and an image wall (SF_CELLS = a folder of class folders)
        let suffix = if theme::is_dark() { "dark" } else { "light" };
        app.set_headless();
        let tool = |app: &mut App, name: &str, input: &str| {
            let t0 = std::time::Instant::now();
            let r = app.run_tool(name, &j(input));
            let w = if name.starts_with("run_") { app.run_tool("wait_for_job", &j("{}")).text } else { String::new() };
            println!("== {name} {input}: {:.1} s\n{}\n{w}\n", t0.elapsed().as_secs_f64(), r.text);
            assert!(!r.is_error && !w.starts_with("failed"), "{name}");
        };
        tool(&mut app, "run_dim_reduction", r#"{"method":"phate","events_per_sample":2000,"seed":1}"#);
        tool(&mut app, "run_clustering", r#"{"method":"tmix","k":6,"seed":3}"#);
        tool(&mut app, "describe_clusters", "{}");
        app.set_module(Module::Clustering);
        app.disc_look_at(Some(2), false);
        let o = run(&mut app, &mut snap, &mut t, 8);
        super::snapshot::write_png(&out.join(format!("phate-{suffix}.png")), w, h, &snap.render(&ctx, &o, w, h)).unwrap();
        for m in ["cluster_combat", "quantile"] {
            tool(&mut app, "normalize_batches", &format!(r#"{{"batches":{{"A":[0,1],"B":[2]}},"method":"{m}"}}"#));
        }
        return;
    }
    if want.iter().any(|w| w == "wall") {
        // an image wall (SF_CELLS = a folder of class folders)
        if let Ok(dir) = std::env::var("SF_CELLS") {
            let mut app = App::new();
            app.set_headless();
            let tool = |app: &mut App, name: &str, input: &str| assert!(!app.run_tool(name, &j(input)).is_error);
            tool(&mut app, "open_images", &format!(r#"{{"path":"{dir}"}}"#));
            let r = app.run_tool("image_wall", &j(r#"{"sample":0,"population":[]}"#));
            assert!(!r.is_error, "{}", r.text);
            std::fs::write(out.join("wall.png"), r.png.expect("a picture")).unwrap();
        }
        return;
    }
    if want.iter().any(|w| w == "grid") {
        // four graphs: three samples and a histogram, with the Inspector and the statistics table open
        for si in 1..3 {
            let _ = app.open_tab(si, GateTree::ROOT);
        }
        let hid = app.open_tab(0, GateTree::ROOT).unwrap();
        if let Some(w) = app.session.window_mut(hid) {
            w.x_chan = "BV711-A".into();
            w.x_scale = crate::session::default_scale("BV711-A", 262_144.0);
            w.kind = crate::density::PlotKind::Histogram;
        }
        app.set_module(Module::Workstation);
        app.ws.options_open = true;
        app.set_dock(super::docks::Side::Bottom, true);
        let o = run(&mut app, &mut snap, &mut t, 6);
        let rgba = snap.render(&ctx, &o, w, h);
        let suffix = if theme::is_dark() { "dark" } else { "light" };
        super::snapshot::write_png(&out.join(format!("grid-{suffix}.png")), w, h, &rgba).unwrap();
        return;
    }
    let all: Vec<Module> = Module::GROUPS.iter().flat_map(|(_, m)| m.iter().copied()).collect();
    for m in all {
        let name: String = m.label().to_lowercase().chars().filter(|c| c.is_ascii_alphanumeric()).collect();
        if !want.is_empty() && !want.contains(&name) {
            continue;
        }
        app.set_module(m);
        let _ = run(&mut app, &mut snap, &mut t, 2);
        match m {
            Module::CellCycle => app.run_cell_cycle(),
            Module::Proliferation => app.run_proliferation(),
            Module::Apoptosis => app.run_apoptosis(),
            Module::Statistics => {
                app.compute_statistics();
            }
            Module::CrossSample => app.run_cross_sample(),
            Module::Qc => app.run_qc_screen(),
            _ => {}
        }
        let o = run(&mut app, &mut snap, &mut t, 5);
        let rgba = snap.render(&ctx, &o, w, h);
        let suffix = if theme::is_dark() { "dark" } else { "light" };
        super::snapshot::write_png(&out.join(format!("{name}-{suffix}.png")), w, h, &rgba).unwrap();
    }
    eprintln!("snapshots in {}", out.display());
}

/// The icon family at 20 and 40 points with names, for review (run by hand like `snapshots`).
#[test]
#[ignore]
fn icon_sheet() {
    let out = std::env::var_os("SF_SNAPSHOT_DIR").map(std::path::PathBuf::from).unwrap_or_else(|| std::env::temp_dir().join("sf-snapshots"));
    std::fs::create_dir_all(&out).unwrap();
    let (w, h) = (1200usize, 760usize);
    for dark in [false, true] {
        let ctx = egui::Context::default();
        let mut snap = super::snapshot::Snapshotter::default();
        theme::apply(&ctx, dark);
        let mut last = None;
        for _ in 0..3 {
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(w as f32, h as f32))), ..Default::default() };
            let o = ctx.run(input, |c| {
                egui::CentralPanel::default().show(c, |ui| {
                    egui::Grid::new("icons").spacing([10.0, 6.0]).show(ui, |ui| {
                        for (k, i) in super::icons::ALL.iter().enumerate() {
                            let (r, _) = ui.allocate_exact_size(egui::vec2(20.0, 20.0), egui::Sense::hover());
                            super::icons::paint(ui.painter(), r, *i, theme::text());
                            let (r, _) = ui.allocate_exact_size(egui::vec2(40.0, 40.0), egui::Sense::hover());
                            super::icons::paint(ui.painter(), r, *i, theme::text());
                            ui.label(egui::RichText::new(format!("{i:?}")).size(11.0));
                            if k % 5 == 4 {
                                ui.end_row();
                            }
                        }
                    });
                });
            });
            snap.update(&o.textures_delta);
            last = Some(o);
        }
        let rgba = snap.render(&ctx, &last.unwrap(), w, h);
        super::snapshot::write_png(&out.join(format!("icons-{}.png", if dark { "dark" } else { "light" })), w, h, &rgba).unwrap();
    }
}

#[test]
fn docks_fold_with_their_keys_graphs_share_the_area_and_a_header_double_click_maximises() {
    use super::docks::Side;
    use super::graph_area::GraphLayout;
    let ctx = egui::Context::default();
    let mut app = three_sample_app();
    for s in 0..3 {
        app.open_tab(s, GateTree::ROOT).unwrap();
    }
    settle(&mut app, &ctx);
    // the Workstation has all three docks; Ctrl+Alt+B, Ctrl+J and F11 fold and open them
    assert!(app.has_dock(Side::Right).is_some() && app.has_dock(Side::Bottom).is_some());
    let alt_ctrl = |k| egui::Event::Key { key: k, physical_key: Some(k), pressed: true, repeat: false, modifiers: egui::Modifiers { ctrl: true, command: true, alt: true, ..Default::default() } };
    pointer(&mut app, &ctx, vec![alt_ctrl(egui::Key::B)]);
    assert!(app.dock_open(Side::Right), "Ctrl+Alt+B opens the Inspector");
    pointer(&mut app, &ctx, vec![key(egui::Key::J, true, false)]);
    assert!(app.dock_open(Side::Bottom), "Ctrl+J opens the statistics table");
    pointer(&mut app, &ctx, vec![key(egui::Key::F11, false, false)]);
    assert!(app.focus && !app.dock_open(Side::Left) && !app.dock_open(Side::Right));
    pointer(&mut app, &ctx, vec![key(egui::Key::Escape, false, false)]);
    assert!(!app.focus && app.dock_open(Side::Right), "Esc leaves focus and the docks come back as they were");
    // Auto fits every open graph: three graphs are drawn side by side, each with its own plot
    assert_eq!(app.ws.layout, GraphLayout::Auto);
    assert_eq!(GraphLayout::Auto.cells(3), (2, 2));
    settle(&mut app, &ctx);
    let rects: Vec<Rect> = app.session.windows.iter().map(|w| app.ws.graphs[&w.id].plot_rect.expect("every graph is drawn")).collect();
    assert_eq!(rects.len(), 3);
    for i in 0..3 {
        for j in i + 1..3 {
            assert!(!rects[i].intersects(rects[j]), "graphs do not overlap");
        }
    }
    // double-clicking a header maximises that graph; Esc restores the layout
    let id = app.session.windows[1].id;
    let head = egui::pos2(rects[1].center().x, rects[1].top() - 40.0);
    pointer(&mut app, &ctx, vec![egui::Event::PointerMoved(head), button(head, true)]);
    pointer(&mut app, &ctx, vec![button(head, false)]);
    pointer(&mut app, &ctx, vec![button(head, true)]);
    pointer(&mut app, &ctx, vec![button(head, false)]);
    settle(&mut app, &ctx);
    assert_eq!(app.ws.maxed, Some(id), "double-click on the header maximises the graph");
    assert_eq!(app.active_graph(), Some(id), "and makes it the active graph");
    pointer(&mut app, &ctx, vec![key(egui::Key::Escape, false, false)]);
    assert_eq!(app.ws.maxed, None);
    // the theme switches at run time
    app.set_theme(theme::Choice::Light);
    settle(&mut app, &ctx);
    assert!(!theme::is_dark());
    app.set_theme(theme::Choice::Dark);
    settle(&mut app, &ctx);
    assert!(theme::is_dark());
}

// ---- the AI assistant's tools ---------------------------------------------------------------------------------

fn j(s: &str) -> sf_core::json::Json {
    sf_core::json::Json::parse(s).unwrap()
}

/// Events of sample 0 as (FSC-A, SSC-A, CD3-A, CD4-A).
fn rows(app: &App) -> Vec<[f64; 4]> {
    app.session.sample(0).events.chunks(4).map(|c| [c[0] as f64, c[1] as f64, c[2] as f64, c[3] as f64]).collect()
}

#[test]
fn the_assistant_gates_reads_back_and_undoes_through_the_same_session_calls_as_a_click() {
    let mut app = app_with_sample();
    app.session.set_marker("CD3-A", Some("CD3"));
    let ov = app.run_tool("get_overview", &j("{}"));
    assert!(!ov.is_error && ov.text.contains("t.fcs - 3,000 events") && ov.text.contains("CD3-A (CD3) - logicle") && ov.text.contains("FSC-A - linear"), "{}", ov.text);

    let out = app.run_tool("create_gate", &j(r#"{"parent":[],"name":"Big","type":"rectangle","x_channel":"FSC-A","y_channel":"SSC-A","x_min":100000,"x_max":200000,"y_min":0,"y_max":100000}"#));
    let big = rows(&app).iter().filter(|r| r[0] >= 100_000.0 && r[0] < 200_000.0 && r[1] >= 0.0 && r[1] < 100_000.0).count();
    assert!(!out.is_error, "{}", out.text);
    assert!(out.text.contains(&format!("{} events", super::assistant_tools::fmt_count_for_tests(big))), "{} vs {big}", out.text);

    // a channel found by its marker; the bounds are data values even though the axis is logicle
    let out = app.run_tool("create_gate", &j(r#"{"parent":["Big"],"name":"CD3+","type":"interval","x_channel":"CD3","x_min":5000,"x_max":30000}"#));
    assert!(!out.is_error, "{}", out.text);
    let pos = rows(&app).iter().filter(|r| r[0] >= 100_000.0 && r[0] < 200_000.0 && r[1] < 100_000.0 && r[2] >= 5000.0 && r[2] < 30_000.0).count();
    let node = app.session.tree(0).find(&["Big", "CD3+"]).unwrap();
    let got = app.session.count(0, node);
    assert!((got as i64 - pos as i64).abs() <= 1, "interval count {got} vs {pos} by hand (one event may sit on an edge after the logicle round trip)");

    let tree = app.run_tool("get_gating_tree", &j(r#"{"sample":0}"#)).text;
    assert!(tree.contains("  - Big:") && tree.contains("    - CD3+:") && tree.contains("[interval on CD3-A]"), "{tree}");

    let st = app.run_tool("population_stats", &j(r#"{"populations":[["Big","CD3+"]],"metrics":["count","pct_parent","median"],"channels":["CD3"]}"#));
    assert!(!st.is_error, "{}", st.text);
    assert!(st.text.contains(&super::assistant_tools::fmt_count_for_tests(got)) && st.text.contains("Median CD3-A"), "{}", st.text);

    let summary = app.run_tool("channel_summary", &j(r#"{"population":["Big"],"channels":["CD3-A","CD4"]}"#));
    assert!(summary.is_error, "CD4 has no marker name here and is not a channel name: the error lists the channels");
    let summary = app.run_tool("channel_summary", &j(r#"{"population":["Big"],"channels":["CD3-A","CD4-A"]}"#));
    assert!(!summary.is_error && summary.text.contains("Otsu valley") && summary.text.contains("median"), "{}", summary.text);
    assert!(summary.text.contains("shape: ") && summary.text.contains("bimodality coefficient"), "{}", summary.text);
    let review = app.run_tool("review_gate", &j(r#"{"population":["Big","CD3+"]}"#));
    assert!(!review.is_error && review.text.contains("95% CI") && review.text.contains("Edge: moving the edge by 1%") && review.text.contains("out 4%"), "{}", review.text);
    assert!(app.run_tool("review_gate", &j(r#"{"population":[]}"#)).is_error, "All Events has no gate");

    let v = app.run_tool("view_plot", &j(r#"{"population":["Big"],"x_channel":"CD3-A","y_channel":"CD4-A"}"#));
    assert!(!v.is_error, "{}", v.text);
    let png = v.png.expect("a picture");
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    let h = app.run_tool("view_plot", &j(r#"{"population":["Big"],"x_channel":"CD3-A"}"#));
    assert!(!h.is_error && h.text.contains("Histogram of CD3-A") && h.text.contains("gates shown: CD3+"), "{}", h.text);

    // mistakes come back as clear errors and change nothing
    let dup = app.run_tool("create_gate", &j(r#"{"parent":[],"name":"Big","type":"interval","x_channel":"FSC-A","x_min":0,"x_max":1}"#));
    assert!(dup.is_error && dup.text.contains("already exists"));
    let lost = app.run_tool("view_plot", &j(r#"{"population":["Small"],"x_channel":"FSC-A"}"#));
    assert!(lost.is_error && lost.text.contains("there: \"Big\""), "{}", lost.text);

    let e = app.run_tool("edit_gate", &j(r#"{"population":["Big"],"x_min":150000,"x_max":200000,"y_min":0,"y_max":100000}"#));
    let smaller = rows(&app).iter().filter(|r| r[0] >= 150_000.0 && r[0] < 200_000.0 && r[1] < 100_000.0).count();
    assert!(!e.is_error && e.text.contains(&format!("→ {}", super::assistant_tools::fmt_count_for_tests(smaller))), "{}", e.text);
    assert!(app.session.tree(0).find(&["Big", "CD3+"]).is_some(), "the child survives an edit");

    let u = app.run_tool("undo", &j("{}"));
    assert!(!u.is_error);
    let big_node = app.session.tree(0).find(&["Big"]).unwrap();
    assert_eq!(app.session.count(0, big_node), big, "undo put the gate back where it was");

    let q = app.run_tool("create_gate", &j(r#"{"parent":["Big"],"type":"quadrant","x_channel":"CD3-A","y_channel":"CD4-A","x":5000,"y":5000}"#));
    assert!(!q.is_error && q.text.matches("Created").count() == 4, "{}", q.text);
    let d = app.run_tool("delete_population", &j(r#"{"population":["Big"]}"#));
    assert!(!d.is_error && app.session.tree(0).children(GateTree::ROOT).unwrap().is_empty());
}

#[test]
fn a_gate_drawn_by_the_assistant_goes_to_the_other_samples_on_request() {
    let mut app = app_with_sample();
    let mut rng = Rng::new(5);
    let events = (0..1000).flat_map(|_| [(rng.next_f64() * 200_000.0) as f32, (rng.next_f64() * 100_000.0) as f32, 1.0, 2.0]).collect();
    app.session.add_sample(LoadedSample::synthetic("u.fcs", &["FSC-A", "SSC-A", "CD3-A", "CD4-A"], vec![262_144.0; 4], events));
    let out = app.run_tool("create_gate", &j(r#"{"sample":0,"parent":[],"name":"Cells","type":"ellipse","x_channel":"FSC-A","y_channel":"SSC-A","x_min":50000,"x_max":150000,"y_min":20000,"y_max":80000,"apply_to":"all_samples"}"#));
    assert!(!out.is_error, "{}", out.text);
    assert!(out.text.contains("to 2 sample(s)") || out.text.contains("to 1 sample(s)"), "{}", out.text);
    assert!(app.session.tree(1).find(&["Cells"]).is_some(), "sample 1 has the gate");
    let st = app.run_tool("population_stats", &j(r#"{"populations":[["Cells"]],"metrics":["count"]}"#));
    assert_eq!(st.text.lines().count(), 3, "a header and one row per sample: {}", st.text);
    let bad = app.run_tool("apply_to_samples", &j(r#"{"population":["Cells"],"target":"Treated"}"#));
    assert!(bad.is_error && bad.text.contains("no sample group"));
}

#[test]
fn an_ai_app_reaches_the_open_window_through_the_local_link_and_its_work_is_listed() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    app.run_tool("create_gate", &j(r#"{"parent":[],"name":"Cells","type":"rectangle","x_channel":"FSC-A","y_channel":"SSC-A","x_min":0,"x_max":100000,"y_min":0,"y_max":50000}"#));
    let dir = std::env::temp_dir().join(format!("sf-link-{}", crate::assist::bridge::new_token()));
    let server = crate::assist::bridge::Server::start_in(app.ai.hub(), Some(dir.clone())).unwrap();
    let d2 = dir.clone();
    let client = std::thread::spawn(move || {
        let mut c = crate::assist::bridge::Client::connect(Some(d2)).unwrap();
        let tree = c.call("get_gating_tree", &j("{}")).unwrap();
        let plot = c.call("view_plot", &j(r#"{"population":["Cells"],"x_channel":"FSC-A","y_channel":"SSC-A"}"#)).unwrap();
        let gate = c.call("create_gate", &j(r#"{"parent":["Cells"],"name":"Small","type":"interval","x_channel":"FSC-A","x_min":0,"x_max":30000}"#)).unwrap();
        (tree, plot, gate)
    });
    while !client.is_finished() {
        frame(&mut app, &ctx); // the UI thread runs the commands between frames
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let (tree, plot, gate) = client.join().unwrap();
    assert!(!tree.is_error && tree.text.contains("- Cells:"), "{}", tree.text);
    assert!(plot.png_b64.map_or(false, |p| p.starts_with("iVBORw0KGgo")), "a base64 PNG");
    assert!(!gate.is_error, "{}", gate.text);
    assert!(app.session.tree(0).find(&["Cells", "Small"]).is_some(), "the agent's gate is in the window's own tree");
    assert!(app.session.can_undo(0), "and the user can undo it");
    let cmds: Vec<&str> = app.ai.activity.iter().map(|a| a.command.as_str()).collect();
    assert_eq!(cmds, vec!["get_gating_tree", "view_plot", "create_gate"], "the panel lists what the agent did");
    app.ai.open = true;
    settle(&mut app, &ctx); // the panel renders with its activity list
    server.stop();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_script_runs_commands_headless_and_saves_a_workspace_the_window_can_open() {
    let mut app = app_with_sample();
    let dir = std::env::temp_dir().join(format!("sf-cli-{}", crate::assist::bridge::new_token()));
    std::fs::create_dir_all(&dir).unwrap();
    let out = dir.join("gated.sfw");
    let cmds = vec![
        ("create_gate".to_string(), j(r#"{"parent":[],"name":"Cells","type":"polygon","x_channel":"FSC-A","y_channel":"SSC-A","vertices":[[20000,5000],[180000,5000],[180000,90000],[20000,90000]]}"#)),
        ("set_marker".to_string(), j(r#"{"channel":"CD4-A","marker":"CD4"}"#)),
        ("export_statistics".to_string(), sf_core::json::Json::parse(&format!(r#"{{"path":{},"populations":[["Cells"]],"metrics":["count","pct_parent","median"],"channels":["CD4"]}}"#, sf_core::json::Json::Str(dir.join("stats.csv").display().to_string()).write())).unwrap()),
        ("view_plot".to_string(), j(r#"{"population":["Cells"],"x_channel":"CD4"}"#)),
    ];
    let (text, code) = crate::cli::run_commands(&mut app, &cmds, Some(&out), Some(&dir.join("plots")));
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("== create_gate ==") && text.contains("Saved"), "{text}");
    let csv = std::fs::read_to_string(dir.join("stats.csv")).unwrap();
    assert!(csv.starts_with("sample,population,Count,% of parent,Median CD4-A") && csv.contains("t.fcs,Cells,"), "{csv}");
    assert!(std::fs::read_dir(dir.join("plots")).unwrap().count() == 1, "the plot picture was saved");
    // the workspace opens again with the gate and the marker
    let mut again = App::new();
    again.session.add_sample(LoadedSample::synthetic("t.fcs", &["FSC-A", "SSC-A", "CD3-A", "CD4-A"], vec![262_144.0; 4], app.session.sample(0).events.clone()));
    let doc = sf_core::json::Json::parse(&std::fs::read_to_string(&out).unwrap()).unwrap();
    again.apply_workspace_document(&doc).unwrap();
    assert!(again.session.tree(0).find(&["Cells"]).is_some());
    // a failing command stops the run with exit code 1 and says why
    let (text, code) = crate::cli::run_commands(&mut app, &[("view_plot".into(), j(r#"{"population":["Nope"],"x_channel":"FSC-A"}"#))], None, None);
    assert_eq!(code, 1);
    assert!(text.contains("error: sample 0 has no population \"Nope\""), "{text}");
    let (_, code) = crate::cli::run_commands(&mut app, &[("screenshot".into(), j("{}"))], None, None);
    assert_eq!(code, 1, "no window to photograph on the command line");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_agent_cannot_open_another_workspace_over_unsaved_work() {
    let mut app = app_with_sample();
    app.run_tool("create_gate", &j(r#"{"parent":[],"name":"Cells","type":"interval","x_channel":"FSC-A","x_min":0,"x_max":100000}"#));
    // full paths on every system
    let nowhere = |f: &str| sf_core::json::Json::Str(std::env::temp_dir().join("sf-nowhere").join(f).display().to_string()).write();
    let r = app.run_tool("open_workspace", &j(&format!(r#"{{"path":{}}}"#, nowhere("x.sfw"))));
    assert!(r.is_error && r.text.contains("unsaved changes"), "{}", r.text);
    let r = app.run_tool("save_workspace", &j("{}"));
    assert!(r.is_error && r.text.contains("never been saved"), "{}", r.text);
    let r = app.run_tool("open_files", &j(&format!(r#"{{"paths":[{}]}}"#, nowhere("a.fcs"))));
    assert!(r.is_error && r.text.contains("no such file"), "{}", r.text);
}

/// Two single-stain controls and a stained sample with known spillover: FITC puts 15 % into PE, PE 4 % into FITC.
fn comp_app() -> App {
    let mut app = App::new();
    let mut rng = Rng::new(21);
    let mut make = |name: &str, fitc_on: bool, pe_on: bool| {
        let ev: Vec<f32> = (0..6000)
            .flat_map(|i| {
                let pos = i % 2 == 0; // half the events stained, half negative
                let f = if fitc_on && pos { 2000.0 + rng.next_f64() * 20_000.0 } else { rng.next_f64() * 200.0 };
                let p = if pe_on && pos { 2000.0 + rng.next_f64() * 20_000.0 } else { rng.next_f64() * 200.0 };
                [50_000.0 + rng.next_f64() as f32 * 1000.0, 20_000.0, (f + 0.04 * p) as f32, (p + 0.15 * f) as f32]
            })
            .collect();
        LoadedSample::synthetic(name, &["FSC-A", "SSC-A", "FITC-A", "PE-A"], vec![262_144.0; 4], ev)
    };
    let (a, b, c) = (make("fitc alone.fcs", true, false), make("pe alone.fcs", false, true), make("sample.fcs", true, true));
    app.session.add_sample(a);
    app.session.add_sample(b);
    app.session.add_sample(c);
    app
}

#[test]
fn an_agent_computes_compensation_with_the_wizards_regression_methods_and_sees_their_quality() {
    let mut app = comp_app();
    app.run_tool("create_gate", &j(r#"{"sample":0,"parent":[],"name":"Cells","type":"interval","x_channel":"FSC-A","x_min":40000,"x_max":60000,"apply_to":"all_samples"}"#));
    for method in ["refined", "huber", "ols"] {
        let r = app.run_tool("compute_compensation", &j(&format!(r#"{{"method":"{method}","population":["Cells"],"unstained":-1}}"#)));
        assert!(!r.is_error, "{method}: {}", r.text);
        assert!(r.text.contains("Controls:") && r.text.contains("stain index") && r.text.contains("Condition number") && r.text.contains("Spillover spreading"), "{method}: {}", r.text);
        assert!(!r.text.contains("No scatter clean-up"), "a gated population is already clean: {}", r.text);
        let m = app.comp.matrix.clone().unwrap();
        let (fi, pi) = (m.detectors.iter().position(|d| d == "FITC-A").unwrap(), m.detectors.iter().position(|d| d == "PE-A").unwrap());
        let n = m.detectors.len();
        assert!((m.spill[fi * n + pi] - 0.15).abs() < 0.01 && (m.spill[pi * n + fi] - 0.04).abs() < 0.01, "{method}: {:?}", m.spill);
    }
    let r = app.run_tool("compute_compensation", &j(r#"{"method":"medians","population":["Cells"]}"#));
    assert!(r.text.contains("Condition number") && r.text.contains("measured by methods refined"), "{}", r.text);
    assert!(app.run_tool("compute_compensation", &j(r#"{"method":"magic"}"#)).text.contains("refined, huber or ols"));
}

#[test]
fn an_agent_computes_applies_checks_and_tunes_compensation_and_sees_it() {
    let mut app = comp_app();
    let found = app.run_tool("find_single_stain_controls", &j("{}")).text;
    assert!(found.contains("0: fitc alone.fcs - control for FITC-A") && found.contains("1: pe alone.fcs - control for PE-A"), "{found}");
    assert!(found.contains("2: sample.fcs - not named as a control"), "{found}");

    // computed on a gated population (here the cells: every event) it gives the same matrix
    app.run_tool("create_gate", &j(r#"{"sample":0,"parent":[],"name":"Cells","type":"interval","x_channel":"FSC-A","x_min":40000,"x_max":60000,"apply_to":"all_samples"}"#));
    let g = app.run_tool("compute_compensation", &j(r#"{"method":"medians","population":["Cells"]}"#));
    assert!(!g.is_error && g.text.contains("on Cells"), "{}", g.text);
    let missing = app.run_tool("compute_compensation", &j(r#"{"population":["Lymphocytes"]}"#));
    assert!(missing.is_error && missing.text.contains("no population Lymphocytes"), "{}", missing.text);
    let c = app.run_tool("compute_compensation", &j(r#"{"method":"medians"}"#));
    assert!(!c.is_error, "{}", c.text);
    let m = app.comp.matrix.clone().expect("the matrix is in the Compensation editor, for the user to see");
    let (fi, pi) = (m.detectors.iter().position(|d| d == "FITC-A").unwrap(), m.detectors.iter().position(|d| d == "PE-A").unwrap());
    let n = m.detectors.len();
    assert!((m.spill[fi * n + pi] - 0.15).abs() < 0.01, "FITC into PE {} (true 0.15)", m.spill[fi * n + pi]);
    assert!((m.spill[pi * n + fi] - 0.04).abs() < 0.01, "PE into FITC {} (true 0.04)", m.spill[pi * n + fi]);
    assert!(app.session.sample(0).comp.is_none(), "computing does not apply");

    let a = app.run_tool("apply_compensation", &j(r#"{"matrix":"editor"}"#));
    assert!(a.text.contains("Applied to 3 sample(s)"), "{}", a.text);
    assert!(app.session.sample(2).channels.iter().any(|c| c == "Comp-PE-A"));

    let chk = app.run_tool("check_compensation", &j(r#"{"sample":0}"#));
    assert!(!chk.is_error, "{}", chk.text);
    assert!(chk.text.contains("single-stain control for FITC-A") && chk.text.contains("No pair with FITC-A correlates"), "{}", chk.text);
    assert_eq!(&chk.png.expect("a before/after picture")[..4], b"\x89PNG");

    // a deliberately wrong value shows up as under-compensation, and the agent can put it right
    let t = app.run_tool("set_spillover", &j(r#"{"from":"FITC-A","into":"PE-A","percent":5}"#));
    assert!(t.text.contains("15.") && t.text.contains("→ 5.00 %") && t.text.contains("Applied to 3 sample(s)"), "{}", t.text);
    // FR-4: the editor held the same matrix, so it follows the edit
    assert!(t.text.contains("editor's matrix was changed"), "{}", t.text);
    let em = app.comp.matrix.clone().unwrap();
    let (fi, pi) = (em.detectors.iter().position(|d| d == "FITC-A").unwrap(), em.detectors.iter().position(|d| d == "PE-A").unwrap());
    assert!((em.spill[fi * em.detectors.len() + pi] - 0.05).abs() < 1e-9);
    // Undo takes the edit back in the editor too (applying it brought the undone value back); Redo puts it there again
    app.do_undo(0);
    assert_eq!(app.comp.matrix, app.session.sample(0).comp);
    assert!((app.comp.matrix.as_ref().unwrap().spill[fi * n + pi] - 0.15).abs() < 0.01);
    app.do_redo(0);
    assert_eq!(app.comp.matrix.as_ref().unwrap().spill, em.spill);
    // a matrix that is only in the editor is left alone
    let mut own = em.clone();
    own.spill[fi * n + pi] = 0.33;
    app.comp.matrix = Some(own.clone());
    app.do_undo(0);
    assert_eq!(app.comp.matrix, Some(own));
    app.do_redo(0);
    app.comp.matrix = Some(em);
    let bad = app.run_tool("check_compensation", &j(r#"{"sample":0}"#)).text;
    assert!(bad.contains("FITC-A vs PE-A: r = +") && bad.contains("under-compensated"), "{bad}");
    // the value to try is worked back through the matrix (ALTRA-7): about the true 15 %, not 5 % plus a residual
    if let Some(k) = bad.find("try about ") {
        let v: f64 = bad[k + 10..].split(' ').next().unwrap().parse().unwrap();
        assert!((v - 15.0).abs() < 3.0, "suggested {v} %, true 15 %: {bad}");
    }
    app.run_tool("set_spillover", &j(r#"{"from":"FITC-A","into":"PE-A","percent":15}"#));
    assert!(app.run_tool("check_compensation", &j(r#"{"sample":0}"#)).text.contains("No pair with FITC-A correlates"));

    let g = app.run_tool("get_compensation", &j("{}")).text;
    assert!(g.contains("0: fitc alone.fcs - compensated (edited") && g.contains("15.00"), "{g}");
    let custom = app.run_tool("apply_compensation", &j(r#"{"matrix":"custom","detectors":["FITC-A","PE-A"],"spillover":[[1,15],[4,1]]}"#));
    assert!(custom.is_error && custom.text.contains("percentage"), "fractions, not percent: {}", custom.text);
    let r = app.run_tool("remove_compensation", &j(r#"{"samples":[2]}"#));
    assert!(r.text.contains("1 sample") && app.session.sample(2).comp.is_none() && app.session.sample(0).comp.is_some());
}

#[test]
fn the_compensation_screen_computes_on_the_gated_cells_and_renders_the_choice() {
    let ctx = egui::Context::default();
    let mut app = comp_app();
    app.run_tool("create_gate", &j(r#"{"sample":0,"parent":[],"name":"Cells","type":"interval","x_channel":"FSC-A","x_min":50000,"x_max":50500,"apply_to":"all_samples"}"#));
    let cells = app.session.count(0, app.session.tree(0).find(&["Cells"]).unwrap());
    assert!(cells > 1000 && cells < 6000, "about half the events: {cells}");
    app.set_module(Module::Compensation);
    settle(&mut app, &ctx); // the screen with the population choice renders
    app.comp.quick_pop = vec!["Cells".into()];
    assert!(app.compensation_from_controls(), "{}", app.status);
    assert!(app.comp.notes.iter().any(|n| n.contains(&format!("of {cells} events"))), "computed on the {cells} gated events: {:?}", app.comp.notes);
    let m = app.comp.matrix.clone().unwrap();
    let n = m.detectors.len();
    let (fi, pi) = (m.detectors.iter().position(|d| d == "FITC-A").unwrap(), m.detectors.iter().position(|d| d == "PE-A").unwrap());
    assert!((m.spill[fi * n + pi] - 0.15).abs() < 0.015, "{}", m.spill[fi * n + pi]);
    settle(&mut app, &ctx);
}

#[test]
fn boolean_populations_and_combination_gates_split_the_parent_exactly() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    app.run_tool("create_gate", &j(r#"{"parent":[],"name":"CD3+","type":"interval","x_channel":"CD3-A","x_min":5000,"x_max":30000}"#));
    app.run_tool("create_gate", &j(r#"{"parent":[],"name":"CD4+","type":"interval","x_channel":"CD4-A","x_min":8000,"x_max":30000}"#));
    let both = rows(&app).iter().filter(|r| r[2] >= 5000.0 && r[3] >= 8000.0).count();
    let and = app.run_tool("create_boolean", &j(r#"{"populations":[["CD3+"],["CD4+"]],"op":"and"}"#));
    assert!(!and.is_error && and.text.contains(&format!("\"CD3+ & CD4+\" {both} events")), "{} (expected {both})", and.text);
    // combinations whose first name is taken: refused, and nothing is left half made
    let before = app.session.tree(0).children(GateTree::ROOT).unwrap().len();
    let clash = app.run_tool("create_boolean", &j(r#"{"populations":[["CD3+"],["CD4+"]],"op":"combinations","include_all_negative":true}"#));
    assert!(clash.is_error && clash.text.contains("already has a population"), "{}", clash.text);
    assert_eq!(app.session.tree(0).children(GateTree::ROOT).unwrap().len(), before);
    app.run_tool("undo", &j("{}")); // the AND population goes
    let combos = app.run_tool("create_boolean", &j(r#"{"populations":[["CD3+"],["CD4+"]],"op":"combinations","include_all_negative":true}"#));
    assert!(!combos.is_error, "{}", combos.text);
    let t = app.session.tree(0).clone();
    let kids = t.children(GateTree::ROOT).unwrap().to_vec();
    let combo: Vec<usize> = kids.iter().filter(|&&k| t.name(k).unwrap().contains('&')).copied().collect();
    assert_eq!(combo.len(), 4);
    assert_eq!(combo.iter().map(|&k| app.session.count(0, k)).sum::<usize>(), 3000, "the four +/- combinations split All Events exactly");
    assert_eq!(app.session.count(0, t.find(&["CD3+ & CD4+"]).unwrap()), both);
    let not = app.run_tool("create_boolean", &j(r#"{"populations":[["CD3+"]],"op":"not"}"#));
    let neg = rows(&app).iter().filter(|r| !(r[2] >= 5000.0 && r[2] < 30000.0)).count();
    assert!(not.text.contains(&format!("\"NOT CD3+\" {neg} events")), "{}", not.text);
    assert!(app.run_tool("create_boolean", &j(r#"{"populations":[["CD3+"]],"op":"and"}"#)).is_error, "AND needs two");
    // the tree shows them, undo takes the last one back, the dialog renders
    assert!(app.run_tool("get_gating_tree", &j("{}")).text.contains("[boolean combination]"));
    app.run_tool("undo", &j("{}"));
    assert!(app.session.tree(0).find(&["NOT CD3+"]).is_none());
    app.bool_dlg.open = true;
    settle(&mut app, &ctx);
}

#[test]
fn an_agent_runs_apoptosis_against_a_control_groups_samples_and_compares_them() {
    let dir = sf_fcs::test_assets().join("fcs/dual stain");
    let files: Vec<std::path::PathBuf> = ["Unstained.fcs", "dual-stain-pe-fitc.fcs", "annexin alone.fcs", "pe alone.fcs"].iter().map(|f| dir.join(f)).collect();
    if !files.iter().all(|f| f.is_file()) {
        eprintln!("SKIPPED: dual stain fixtures not found");
        return;
    }
    let mut app = App::new();
    crate::cli::load_inputs(&mut app, &files).unwrap();
    let with = app.run_tool("run_apoptosis", &j(r#"{"sample":1,"annexin_channel":"FITC-A","viability_channel":"PE-A","control_sample":0}"#));
    assert!(!with.is_error && with.text.contains("(Control)") && !with.text.contains("Warning"), "{}", with.text);
    assert_eq!(app.module(), Module::Apoptosis, "the screen shows the result");
    let (_, r, _) = app.ana.apop.clone().unwrap();
    let q = r.quadrants;
    assert!((q.live + q.early + q.late + q.necrotic - 100.0).abs() < 1e-6);
    assert!(q.live > 70.0, "with the unstained tube as control most cells are live: {}", with.text);
    let without = app.run_tool("run_apoptosis", &j(r#"{"sample":1,"annexin_channel":"FITC-A","viability_channel":"PE-A"}"#));
    assert!(without.text.contains("Warning: a threshold is an automatic guess"), "an unreliable result says so: {}", without.text);
    let g = app.run_tool("create_sample_group", &j(r#"{"name":"Stained","samples":[1,2]}"#));
    assert!(!g.is_error, "{}", g.text);
    app.run_tool("create_sample_group", &j(r#"{"name":"Other","samples":[0,3]}"#));
    let c = app.run_tool("compare_groups", &j(r#"{"groups":["Stained","Other"],"metric":"median","channel":"FITC-A"}"#));
    assert!(!c.is_error && c.text.contains("Mann-Whitney") && c.text.contains("sample 2 annexin alone.fcs"), "{}", c.text);
    assert!(app.run_tool("show_module", &j(r#"{"module":"stats"}"#)).text.contains("Stats Comparison"));
    assert!(app.run_tool("run_cell_cycle", &j(r#"{"channel":"Nope"}"#)).is_error);
}

#[test]
fn intercept_lines_show_the_share_on_each_side_and_drag_without_panning() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    let (w, plot) = ready_tab(&mut app, &ctx);
    // FSC-A is uniform on 0..200k and SSC-A on 0..100k: a crosshair at the middle splits the events in four
    app.ws.graphs.get_mut(&w).unwrap().intercept = Some((100_000.0, 50_000.0));
    settle(&mut app, &ctx);
    let win = app.session.window(w).unwrap().clone();
    let sh = app.intercept_shares(w, &win).expect("shares");
    assert!((sh.iter().sum::<f64>() - 100.0).abs() < 1e-9);
    let by_hand = rows(&app).iter().filter(|r| r[0] >= 100_000.0 && r[1] >= 50_000.0).count() as f64 / 30.0;
    assert!((sh[1] - by_hand).abs() < 1e-9, "upper right {} vs {by_hand} by hand", sh[1]);
    assert!(sh.iter().all(|v| (v - 25.0).abs() < 4.0), "{sh:?}");
    // drag the vertical line to the right: the crosshair moves, the view does not
    let range_before = app.ws.graphs[&w].range;
    let map = Mapper { rect: plot, range: range_before.unwrap() };
    let sx = map.to_screen((100_000.0, 0.0)).x;
    let (a, b) = (egui::pos2(sx, plot.center().y + 30.0), egui::pos2(sx + 80.0, plot.center().y + 30.0));
    pointer(&mut app, &ctx, vec![egui::Event::PointerMoved(a), button(a, true)]);
    pointer(&mut app, &ctx, vec![egui::Event::PointerMoved(egui::pos2(sx + 40.0, a.y))]);
    pointer(&mut app, &ctx, vec![egui::Event::PointerMoved(b)]);
    pointer(&mut app, &ctx, vec![button(b, false)]);
    settle(&mut app, &ctx);
    let (x, y) = app.ws.graphs[&w].intercept.unwrap();
    assert!(x > 110_000.0, "the line followed the drag: x = {x}");
    assert_eq!(y, 50_000.0, "the other line stayed");
    assert_eq!(app.ws.graphs[&w].range, range_before, "dragging a line never pans the plot");
    assert!(children(&app).is_empty(), "and gates nothing");
}

#[test]
fn a_dragged_gate_label_stays_put_on_every_sample_is_saved_and_reaches_exports() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    let mut rng = Rng::new(9);
    let events = (0..2000).flat_map(|_| [(rng.next_f64() * 200_000.0) as f32, (rng.next_f64() * 100_000.0) as f32, 1.0, 2.0]).collect();
    app.session.add_sample(LoadedSample::synthetic("u.fcs", &["FSC-A", "SSC-A", "CD3-A", "CD4-A"], vec![262_144.0; 4], events));
    let (w, plot) = ready_tab(&mut app, &ctx);
    app.session.commit_shape(w, &Shape::Rect { x0: 20_000.0, x1: 120_000.0, y0: 10_000.0, y1: 60_000.0 }, "Cells").unwrap();
    settle(&mut app, &ctx);
    let label = app.ws.graphs[&w].label_rects.first().map(|(_, r)| *r).expect("the label was drawn");
    let gate_before = app.session.gate_of(0, app.session.tree(0).find(&["Cells"]).unwrap());
    let range = app.ws.graphs[&w].range;
    let (a, b) = (label.center(), label.center() + egui::vec2(60.0, -40.0));
    pointer(&mut app, &ctx, vec![egui::Event::PointerMoved(a), button(a, true)]);
    pointer(&mut app, &ctx, vec![egui::Event::PointerMoved(a + egui::vec2(30.0, -20.0))]);
    pointer(&mut app, &ctx, vec![egui::Event::PointerMoved(b)]);
    pointer(&mut app, &ctx, vec![button(b, false)]);
    settle(&mut app, &ctx);
    let off = *app.session.label_offsets.get(&vec!["Cells".to_string()]).expect("offset stored by population path");
    assert!((off.0 - 60.0 / plot.width()).abs() < 0.01 && (off.1 + 40.0 / plot.height()).abs() < 0.01, "{off:?}");
    assert_eq!(app.ws.graphs[&w].range, range, "moving a label does not pan");
    let moved = app.ws.graphs[&w].label_rects[0].1;
    assert!((moved.center().x - b.x).abs() < 3.0 && (moved.center().y - b.y).abs() < 3.0, "the label is drawn where it was dropped");
    let gate = app.session.tree(0).find(&["Cells"]).unwrap();
    assert_eq!(app.session.gate_of(0, gate), gate_before, "the gate itself did not move");
    // saved with the workspace and read back
    let doc = app.session.to_workspace_json();
    let mut s2 = crate::session::Session::new();
    s2.add_sample(app.session.sample(0).clone());
    s2.apply_workspace_json(&doc).unwrap();
    assert_eq!(s2.label_offsets.get(&vec!["Cells".to_string()]), Some(&off));
    // exports place the label with the same offset
    let fig = app.window_figure(w, 400.0, 360.0).unwrap();
    assert!(fig.texts().iter().any(|t| t == "Cells"));
}

#[test]
fn on_plot_statistics_follow_the_population_to_every_sample_and_are_saved() {
    use crate::stats_table::Metric;
    let mut app = app_with_sample();
    let mut rng = Rng::new(11);
    let events = (0..2000).flat_map(|_| [(rng.next_f64() * 200_000.0) as f32, (rng.next_f64() * 100_000.0) as f32, (rng.next_f64() * 9000.0) as f32, 2.0]).collect();
    app.session.add_sample(LoadedSample::synthetic("u.fcs", &["FSC-A", "SSC-A", "CD3-A", "CD4-A"], vec![262_144.0; 4], events));
    app.run_tool("create_gate", &j(r#"{"parent":[],"name":"Cells","type":"interval","x_channel":"FSC-A","x_min":0,"x_max":100000,"apply_to":"all_samples"}"#));
    let (c0, c1) = (app.session.tree(0).find(&["Cells"]).unwrap(), app.session.tree(1).find(&["Cells"]).unwrap());
    app.gate_add_stat(0, c0, Metric::Median, "CD3-A");
    app.gate_add_stat(0, c0, Metric::Percentile(95.0), "CD3-A");
    let l1 = app.gate_stat_lines(1, c1);
    assert_eq!(l1.len(), 2, "chosen on sample 0, shown on sample 1: {l1:?}");
    let p95 = crate::stats_table::node_stat(&mut app.session, 1, c1, Metric::Percentile(95.0), "CD3-A").unwrap();
    assert!(l1[1].starts_with("P95 CD3-A: ") && l1[1].ends_with(&format!("{p95:.1}")), "{l1:?} vs {p95}");
    let doc = app.session.to_workspace_json();
    let mut s2 = crate::session::Session::new();
    s2.add_sample(app.session.sample(0).clone());
    s2.apply_workspace_json(&doc).unwrap();
    assert_eq!(s2.gate_stats.get(&vec!["Cells".to_string()]).map(Vec::len), Some(2), "saved and read back");
    app.gate_remove_stat(1, c1, 0);
    assert_eq!(app.gate_stat_lines(0, c0).len(), 1, "removing it anywhere removes it everywhere");
    for m in Metric::COMMON.iter().copied().chain([Metric::RobustSd, Metric::PctGrandparent, Metric::Percentile(2.5)]) {
        assert_eq!(Metric::from_code(&m.code().unwrap()), Ok(m), "{m:?} round-trips");
    }
}

#[test]
fn snapping_lands_a_drawn_edge_on_the_valley_and_gates_report_how_cleanly_they_cut() {
    let ctx = egui::Context::default();
    let mut app = App::new();
    // two populations on FSC-A (around 50k and 150k), one wide on SSC-A
    let mut rng = Rng::new(17);
    let events: Vec<f32> = (0..6000)
        .flat_map(|i| {
            let c = if i % 2 == 0 { 50_000.0 } else { 150_000.0 };
            let n = |r: &mut Rng| (0..6).map(|_| r.next_f64()).sum::<f64>() - 3.0; // roughly normal, sd 0.7
            [(c + 12_000.0 * n(&mut rng)) as f32, (50_000.0 + 15_000.0 * n(&mut rng)) as f32, 1.0, 1.0]
        })
        .collect();
    app.session.add_sample(LoadedSample::synthetic("two.fcs", &["FSC-A", "SSC-A", "CD3-A", "CD4-A"], vec![262_144.0; 4], events));
    let (w, plot) = ready_tab(&mut app, &ctx);
    app.ws.graphs.get_mut(&w).unwrap().style.snap = true;
    app.ws.graphs.get_mut(&w).unwrap().style.confidence = true;
    settle(&mut app, &ctx);
    let vx = app.ws.graphs[&w].quality.as_ref().map(|q| q.1.clone()).expect("valleys computed");
    assert_eq!(vx.len(), 1, "{vx:?}");
    assert!((vx[0] - 100_000.0).abs() < 8_000.0, "between the two populations: {vx:?}");
    // draw a rectangle whose left edge starts 8 px from the valley: it lands on it
    app.session.window_mut(w).unwrap().tool = Tool::Rectangle;
    settle(&mut app, &ctx);
    let map = Mapper { rect: plot, range: app.ws.graphs[&w].range.unwrap() };
    let start = map.to_screen((vx[0], 80_000.0)) + egui::vec2(8.0, 0.0);
    let end = Pos2::new(plot.right() - 10.0, plot.bottom() - 10.0);
    pointer(&mut app, &ctx, vec![egui::Event::PointerMoved(start)]);
    pointer(&mut app, &ctx, vec![button(start, true)]);
    pointer(&mut app, &ctx, vec![egui::Event::PointerMoved(Pos2::new((start.x + end.x) / 2.0, (start.y + end.y) / 2.0))]);
    pointer(&mut app, &ctx, vec![egui::Event::PointerMoved(end)]);
    pointer(&mut app, &ctx, vec![button(end, false)]);
    frame(&mut app, &ctx);
    let k = *children(&app).first().unwrap_or_else(|| panic!("no gate drawn; status: {}", app.status));
    let g = app.session.gate_of(0, k).unwrap();
    let left = g.xs.iter().cloned().fold(f64::INFINITY, f64::min);
    assert!((left - vx[0]).abs() < 1e-6, "the edge snapped onto the valley: {left} vs {}", vx[0]);
    // the agents' reply says how cleanly a gate cuts: one through the middle of a population is flagged
    let clean = app.run_tool("create_gate", &j(r#"{"parent":[],"name":"Right","type":"rectangle","x_channel":"FSC-A","y_channel":"SSC-A","x_min":100000,"x_max":260000,"y_min":-50000,"y_max":200000}"#));
    assert!(clean.text.contains("Outline: clean"), "{}", clean.text);
    let cut = app.run_tool("create_gate", &j(r#"{"parent":[],"name":"Half","type":"rectangle","x_channel":"FSC-A","y_channel":"SSC-A","x_min":150000,"x_max":260000,"y_min":-50000,"y_max":200000}"#));
    assert!(cut.text.contains("Outline: uncertain") || cut.text.contains("Outline: fair"), "{}", cut.text);
    settle(&mut app, &ctx); // the dots draw
}

#[test]
fn the_panel_check_opens_from_the_samples_menu_text_and_agents_get_the_same_report() {
    let ctx = egui::Context::default();
    let mut app = comp_app();
    let r = app.run_tool("check_panel", &j(r#"{"sample":2}"#));
    assert!(!r.is_error && r.text.contains("FITC-A = FITC (519 nm)") && r.text.contains("PE-A = PE (578 nm)"), "{}", r.text);
    app.dlg.panel = Some(app.panel_report(2));
    settle(&mut app, &ctx); // the window renders
    assert_eq!(app.dlg.panel.as_deref(), Some(r.text.as_str()));
}

#[test]
fn apoptosis_thresholds_set_by_hand_recount_every_event_and_say_so() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    let r = app.run_tool("run_apoptosis", &j(r#"{"annexin_channel":"CD3-A","viability_channel":"CD4-A"}"#));
    assert!(!r.is_error, "{}", r.text);
    settle(&mut app, &ctx); // the screen with the draggable lines renders
    app.apoptosis_set_thresholds(5000.0, 8000.0);
    let (_, res, _) = app.ana.apop.clone().unwrap();
    let late = rows(&app).iter().filter(|r| r[2] >= 5000.0 && r[3] >= 8000.0).count();
    assert_eq!(res.counts[2], late, "late apoptotic counted on all events at the new thresholds");
    assert_eq!(res.annexin_basis, sf_core::analysis::ThresholdBasis::Manual);
    assert!(!res.annexin_basis.is_doubtful(), "a threshold placed by a person is not flagged as a weak guess");
    assert!(app.status.contains("set by hand"));
    settle(&mut app, &ctx);
}

#[test]
fn every_sample_card_shows_a_qc_dot_that_opens_the_fcs_diagnostics() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    let mut rng = Rng::new(2);
    let events = (0..600).flat_map(|_| [(rng.next_f64() * 200_000.0) as f32, 262_143.9, 1.0, 2.0]).collect(); // SSC-A all saturated
    app.session.add_sample(LoadedSample::synthetic("bad.fcs", &["FSC-A", "SSC-A", "CD3-A", "CD4-A"], vec![262_144.0; 4], events));
    let (good, bad) = (app.qc_verdict(0), app.qc_verdict(1));
    assert!(bad.status == crate::fcs_diag::Status::Fail && bad.line().contains("saturated on SSC-A"), "{}", bad.line());
    assert!(good.status <= crate::fcs_diag::Status::Fail);
    let r = app.run_tool("fcs_diagnostics", &j(r#"{"sample":1}"#));
    assert!(r.text.starts_with("QC: FAIL") && r.text.contains("Parameters ("), "{}", r.text);
    settle(&mut app, &ctx); // the Overview draws the dots
    for tab in 0..3u8 {
        app.dlg.diag = Some((1, tab, String::new()));
        settle(&mut app, &ctx); // each tab renders
    }
    assert!(app.dlg.diag.is_some());
}

#[test]
fn the_map_colours_by_every_rule_exports_with_a_legend_and_split_panels_can_be_hidden() {
    let ctx = egui::Context::default();
    let mut app = marker_app();
    app.set_module(Module::DimReduction);
    settle(&mut app, &ctx);
    app.disc.per_sample = 500;
    app.disc_run_embedding();
    wait_for(&mut app, &ctx, "the embedding", |a| a.disc.emb.is_some());
    app.disc.rules.push(discover_view::RuleUi { name: "CD4 T".into(), clauses: vec![("CD3-A".into(), true), ("CD4-A".into(), true)] });
    app.disc.rules.push(discover_view::RuleUi { name: "CD8 T".into(), clauses: vec![("CD3-A".into(), true), ("CD8-A".into(), true)] });
    let input = app.disc.input.clone().unwrap();
    for (j, f) in input.request.features.iter().enumerate() {
        app.disc.thresholds.insert(f.clone(), sf_core::stats::otsu(&input.column(j)));
    }
    app.disc.color = discover_view::ColorBy::AllRules;
    settle(&mut app, &ctx); // the map and its legend draw
    let fig = app.single_map_figure(200).expect("a single map figure");
    let texts = fig.texts();
    assert!(texts.iter().any(|t| t == "CD4 T") && texts.iter().any(|t| t == "CD8 T") && texts.iter().any(|t| t == "no rule"), "legend: {texts:?}");
    let out = std::env::temp_dir().join(format!("sf-map-{}.png", crate::assist::bridge::new_token()));
    assert!(app.save_map(&out).unwrap().starts_with("Saved"));
    assert_eq!(&std::fs::read(&out).unwrap()[..4], b"\x89PNG");
    let _ = std::fs::remove_file(&out);
    // split by sample: two panels; hiding one leaves one (and the export follows)
    app.disc.split = crate::map_split::SplitBy::Sample;
    settle(&mut app, &ctx);
    let both = app.split_map_figure(64).unwrap().texts().iter().filter(|t| t.contains("events)")).count();
    let second = crate::map_split::split_panels(&app.session, &app.disc.emb.as_ref().unwrap().input, crate::map_split::SplitBy::Sample)[1].title.clone();
    app.disc.split_hidden.insert(second);
    settle(&mut app, &ctx);
    let one = app.split_map_figure(64).unwrap().texts().iter().filter(|t| t.contains("events)")).count();
    assert!(both >= 2 && one < both, "{both} panels, then {one}");
}

#[test]
fn exported_plots_take_a_text_size_and_keep_the_labels_inside_the_figure() {
    use crate::figure::Item;
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    let (w, _) = ready_tab(&mut app, &ctx);
    let fig_at = |app: &mut App, k: f32| app.window_figure_with(w, 360.0, 312.0, &layout_view::FigOpts { gates: true, fmo: true, titles: true, footer: true, text: k }, crate::density::PlotStyle::default()).unwrap();
    let size_of = |f: &crate::figure::Figure, label: &str| f.items.iter().find_map(|i| if let Item::Text(t) = i { (t.text == label).then_some(t.size) } else { None });
    let (small, big) = (fig_at(&mut app, 1.0), fig_at(&mut app, 2.0));
    let (a, b) = (size_of(&small, "FSC-A").unwrap(), size_of(&big, "FSC-A").unwrap());
    assert!((b / a - 2.0).abs() < 1e-4, "the axis title doubles: {a} -> {b}");
    // every label still lies inside the figure
    for i in &big.items {
        if let Item::Text(t) = i {
            assert!(t.x >= 0.0 && t.x <= big.width && t.y >= 0.0 && t.y <= big.height, "{:?} outside {}x{}", t.text, big.width, big.height);
        }
    }
    // the setting is kept with the export preferences
    let mut set = plot_export::Settings::default();
    set.text = 1.5;
    assert_eq!(plot_export::Settings::from_json(&set.to_json()).unwrap().text, 1.5);
}

#[test]
fn the_gating_strategy_figure_follows_the_tree_and_keeps_every_label_on_the_page() {
    use crate::figure::Item;
    let mut app = app_with_sample();
    app.run_tool("create_gate", &j(r#"{"parent":[],"name":"Cells","type":"rectangle","x_channel":"FSC-A","y_channel":"SSC-A","x_min":20000,"x_max":180000,"y_min":0,"y_max":90000}"#));
    // two gates on the same axes under Cells, one reaching far beyond the data (its corner is off the view)
    app.run_tool("create_gate", &j(r#"{"parent":["Cells"],"name":"CD3+","type":"rectangle","x_channel":"CD3-A","y_channel":"CD4-A","x_min":5000,"x_max":900000,"y_min":-900000,"y_max":900000}"#));
    app.run_tool("create_gate", &j(r#"{"parent":["Cells"],"name":"CD3-","type":"rectangle","x_channel":"CD3-A","y_channel":"CD4-A","x_min":-900000,"x_max":5000,"y_min":-900000,"y_max":900000}"#));
    app.run_tool("create_gate", &j(r#"{"parent":["Cells","CD3+"],"name":"Bright","type":"interval","x_channel":"CD4-A","x_min":10000,"x_max":30000}"#));
    let steps = app.strategy_steps(0);
    assert_eq!(steps.len(), 3, "{steps:?}");
    assert_eq!((steps[0].parent.len(), steps[1].gates.clone(), steps[2].y.is_none()), (0, vec!["CD3+".to_string(), "CD3-".to_string()], true));
    let fig = app.strategy_figure(0, 4, 200.0).unwrap();
    // every text, gate names included, lies inside the page
    let mut names = Vec::new();
    // a text inside a clipped region (the plot frame) must lie inside that region, or it is cut away
    fn walk(items: &[Item], names: &mut Vec<String>, b: (f32, f32, f32, f32)) {
        for i in items {
            match i {
                Item::Text(t) => {
                    assert!(t.x >= b.0 - 0.01 && t.x <= b.2 + 0.01 && t.y >= b.1 - 0.01 && t.y <= b.3 + 0.01, "{:?} at {},{} outside {b:?}", t.text, t.x, t.y);
                    names.push(t.text.clone());
                }
                Item::Clip { x, y, w, h, items } => walk(items, names, (*x, *y, x + w, y + h)),
                _ => {}
            }
        }
    }
    walk(&fig.items, &mut names, (0.0, 0.0, fig.width, fig.height));
    for n in ["CD3+", "CD3-", "Bright", "1. All Events", "3. CD3+"] {
        assert!(names.iter().any(|t| t == n), "{n} missing from {names:?}");
    }
    let r = app.run_tool("gating_strategy", &j("{}"));
    assert!(!r.is_error && r.png.is_some() && r.text.contains("3 step(s)"), "{}", r.text);
}

#[test]
fn a_gating_template_from_a_flowjo_workspace_reproduces_its_counts_on_the_bare_file() {
    let dir = sf_fcs::test_assets().join("workspace files/ARUN COCULTURE 29102024");
    let (wsp, fcs) = (dir.join("31-Oct-2024.wsp"), dir.join("COCULTURE_TTI 2_3_014.fcs"));
    if !wsp.is_file() || !fcs.is_file() {
        eprintln!("SKIPPED: fixture workspace not found");
        return;
    }
    let mut src = App::new();
    crate::cli::load_inputs(&mut src, &[wsp]).unwrap();
    let si = (0..src.session.samples().len()).find(|&i| src.session.sample(i).name == "COCULTURE_TTI 2_3_014.fcs").unwrap();
    let tpl = std::env::temp_dir().join(format!("sf-tpl-{}.sfg", crate::assist::bridge::new_token()));
    src.save_gating_template(si, &tpl).unwrap();
    let pops: [&[&str]; 4] = [&["Singlets"], &["Singlets", "P1"], &["Singlets", "P1", "CD8-"], &["Singlets", "P1", "CD8-", "Live"]];
    let want: Vec<usize> = pops.iter().map(|p| src.session.count(si, src.session.tree(si).find(p).unwrap())).collect();
    let mut bare = App::new();
    crate::cli::load_inputs(&mut bare, &[fcs]).unwrap();
    // without the template's compensation the gates on Comp- channels mean something else
    let msg = bare.apply_gating_template(&tpl, &[0], true).unwrap();
    assert!(msg.contains("compensation was applied"), "{msg}");
    let got: Vec<usize> = pops.iter().map(|p| bare.session.count(0, bare.session.tree(0).find(p).unwrap_or_else(|| panic!("{p:?}: {msg}")))).collect();
    assert_eq!(got, want, "the template reproduces FlowJo's counts on the bare file");
    let _ = std::fs::remove_file(&tpl);
}

#[test]
fn the_count_inside_a_gate_shows_while_it_is_being_drawn() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    let (w, plot) = ready_tab(&mut app, &ctx);
    app.session.window_mut(w).unwrap().tool = Tool::Rectangle;
    settle(&mut app, &ctx);
    let map = Mapper { rect: plot, range: app.ws.graphs[&w].range.unwrap() };
    let (a, mid) = (map.to_screen((0.0, 50_000.0)), map.to_screen((100_000.0, 0.0)));
    pointer(&mut app, &ctx, vec![egui::Event::PointerMoved(a)]);
    pointer(&mut app, &ctx, vec![button(a, true)]);
    pointer(&mut app, &ctx, vec![egui::Event::PointerMoved(Pos2::new((a.x + mid.x) / 2.0, (a.y + mid.y) / 2.0))]);
    pointer(&mut app, &ctx, vec![egui::Event::PointerMoved(mid)]);
    let win = app.session.window(w).unwrap().clone();
    let (n, pct, approx) = app.live_count(w, &win).expect("a live count while the button is down");
    let corner = win.drawing.points()[1];
    let by_hand = rows(&app).iter().filter(|r| r[0] < corner.0 && r[1] < 50_000.0 && r[1] >= corner.1.max(0.0) && r[0] >= 0.0).count();
    assert!(!approx);
    assert!((n as i64 - by_hand as i64).abs() <= 30, "live {n} vs {by_hand} by hand (the corner is where the pointer is)");
    assert!((pct - 100.0 * n as f64 / 3000.0).abs() < 1e-9);
    pointer(&mut app, &ctx, vec![button(mid, false)]);
    settle(&mut app, &ctx);
    assert!(app.live_count(w, &app.session.window(w).unwrap().clone()).is_none(), "nothing being drawn, no count");
}

#[test]
fn the_bisector_works_on_a_histogram_too() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    let (w, _) = ready_tab(&mut app, &ctx);
    app.session.window_mut(w).unwrap().kind = crate::density::PlotKind::Histogram;
    settle(&mut app, &ctx);
    let plot = app.ws.graphs[&w].plot_rect.expect("plot drawn");
    app.session.window_mut(w).unwrap().tool = Tool::Bisector;
    let at = plot.center();
    pointer(&mut app, &ctx, vec![egui::Event::PointerMoved(at)]);
    pointer(&mut app, &ctx, vec![button(at, true)]);
    pointer(&mut app, &ctx, vec![button(at, false)]);
    settle(&mut app, &ctx);
    assert_eq!(children(&app).len(), 2, "status: {}", app.status);
}

#[test]
fn the_bisector_splits_a_population_in_two_with_one_click() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    let (w, plot) = ready_tab(&mut app, &ctx);
    pointer(&mut app, &ctx, vec![key(egui::Key::B, false, false)]);
    assert_eq!(app.session.window(w).unwrap().tool, Tool::Bisector);
    let at = egui::pos2(plot.center().x, plot.center().y);
    pointer(&mut app, &ctx, vec![egui::Event::PointerMoved(at)]);
    pointer(&mut app, &ctx, vec![button(at, true)]);
    pointer(&mut app, &ctx, vec![button(at, false)]);
    settle(&mut app, &ctx);
    let kids = children(&app);
    assert_eq!(kids.len(), 2, "status: {}", app.status);
    let names: Vec<String> = kids.iter().map(|&k| app.session.tree(0).name(k).unwrap().to_string()).collect();
    assert!(names[0].ends_with('-') && names[1].ends_with('+'), "{names:?}");
    let total: usize = kids.iter().map(|&k| app.session.count(0, k)).sum();
    assert_eq!(total, 3000, "the two halves hold every event");
    assert_eq!(app.session.window(w).unwrap().tool, Tool::Pointer);
    pointer(&mut app, &ctx, vec![key(egui::Key::Z, true, false)]);
    assert!(children(&app).is_empty(), "one Ctrl+Z takes both back");
    // agents: the same split by value
    let r = app.run_tool("create_gate", &j(r#"{"parent":[],"type":"bisector","x_channel":"CD3-A","x":5000}"#));
    let below = rows(&app).iter().filter(|r| r[2] < 5000.0).count();
    assert!(!r.is_error && r.text.contains(&format!("{} events", super::assistant_tools::fmt_count_for_tests(below))), "{} (expected {below} below)", r.text);
}

#[test]
fn a_flowjo_workspace_written_by_the_app_reads_back_to_the_same_counts() {
    let dir = sf_fcs::test_assets().join("workspace files/ARUN COCULTURE 29102024");
    let wsp = dir.join("31-Oct-2024.wsp");
    if !wsp.is_file() {
        eprintln!("SKIPPED: fixture workspace not found");
        return;
    }
    let mut a = App::new();
    crate::cli::load_inputs(&mut a, &[wsp]).unwrap();
    // add what FlowJo's file has none of: a Boolean, an ellipse, a quadrant and a bisector (on sample 0)
    a.run_tool("create_boolean", &j(r#"{"sample":0,"populations":[["Singlets","P1","CD8-"]],"op":"not","parent":["Singlets","P1"],"name":"Not CD8-"}"#));
    a.run_tool("create_gate", &j(r#"{"sample":0,"parent":["Singlets"],"name":"Blob","type":"ellipse","x_channel":"FSC-A","y_channel":"SSC-A","x_min":40000,"x_max":120000,"y_min":10000,"y_max":60000}"#));
    a.run_tool("create_gate", &j(r#"{"sample":0,"parent":["Singlets","P1"],"type":"quadrant","x_channel":"Comp-PE-Cy7-A","y_channel":"SSC-A","x":500,"y":30000}"#));
    a.run_tool("create_gate", &j(r#"{"sample":0,"parent":["Singlets","P1"],"type":"bisector","x_channel":"Comp-APC-A","x":200}"#));
    let n = a.session.samples().len();
    let counts = |app: &mut App, si: usize| -> Vec<(Vec<String>, usize)> {
        let t = app.session.tree(si).clone();
        t.self_and_descendants(GateTree::ROOT).unwrap().into_iter().filter(|&k| k != GateTree::ROOT).map(|k| (t.path(k).unwrap(), app.session.count(si, k))).collect()
    };
    let before: Vec<_> = (0..n).map(|si| counts(&mut a, si)).collect();
    let out = std::env::temp_dir().join(format!("sf-export-{}", crate::assist::bridge::new_token()));
    std::fs::create_dir_all(&out).unwrap();
    let msg = a.export_flowjo_workspace(&out.join("export.wsp")).unwrap();
    assert!(!msg.contains("Not written"), "{msg}");
    // a fresh app with the same files, then the exported workspace
    let mut b = App::new();
    let files: Vec<std::path::PathBuf> = (0..n).map(|i| dir.join(&a.session.sample(i).name)).collect();
    b.load_files(&files);
    let rep = b.session.import_wsp(&std::fs::read_to_string(out.join("export.wsp")).unwrap(), &out).unwrap();
    assert_eq!(rep.imported.len(), n, "{:?}", rep.skipped);
    for si in 0..n {
        let after = counts(&mut b, si);
        for (path, c) in &before[si] {
            let got = after.iter().find(|(p, _)| p == path).map(|x| x.1).unwrap_or_else(|| panic!("sample {si}: {path:?} missing after the round trip; warnings {:?}", rep.warnings));
            // the ellipse travels as a 64-point polygon: an event on its rim may change side
            let tol = if path.last().map_or(false, |l| l == "Blob") { (*c / 100).max(2) } else { 0 };
            assert!(got.abs_diff(*c) <= tol, "sample {si} {path:?}: {got} after, {c} before");
        }
    }
    let _ = std::fs::remove_dir_all(&out);
}

#[test]
fn an_agent_maps_clusters_names_and_approves_populations_without_a_window() {
    // two clear populations on CD3 x CD4 in each of two samples
    let mut app = App::new();
    for (si, name) in ["a.fcs", "b.fcs"].iter().enumerate() {
        let mut rng = Rng::new(10 + si as u64);
        let events: Vec<f32> = (0..1200)
            .flat_map(|i| {
                let hi = i % 3 == 0;
                let (cd3, cd4) = if hi { (8000.0, 6000.0) } else { (300.0, 200.0) };
                [(rng.next_f64() * 200_000.0) as f32, (rng.next_f64() * 100_000.0) as f32, (cd3 * (0.8 + 0.4 * rng.next_f64())) as f32, (cd4 * (0.8 + 0.4 * rng.next_f64())) as f32]
            })
            .collect();
        app.session.add_sample(LoadedSample::synthetic(name, &["FSC-A", "SSC-A", "CD3-A", "CD4-A"], vec![262_144.0; 4], events));
    }
    app.set_headless();
    let run = |app: &mut App, name: &str, input: &str| {
        let out = app.run_tool(name, &j(input));
        assert!(!out.is_error, "{name}: {}", out.text);
        out
    };
    let started = run(&mut app, "run_dim_reduction", r#"{"markers":["CD3-A","CD4-A"],"events_per_sample":400,"method":"umap","n_neighbors":10,"seed":1}"#);
    assert!(started.text.contains("Started UMAP") && started.text.contains("2 sample(s)"), "{}", started.text);
    let busy = app.run_tool("run_clustering", &j(r#"{"method":"kmeans"}"#));
    assert!(busy.is_error || app.run_tool("job_status", &j("{}")).text.starts_with("done"), "one job at a time: {}", busy.text);
    let done = run(&mut app, "wait_for_job", "{}");
    assert!(done.text.starts_with("done") && done.text.contains("800 pooled events"), "{}", done.text);
    run(&mut app, "run_clustering", r#"{"method":"kmeans","k":2,"seed":3}"#);
    let done = run(&mut app, "wait_for_job", "{}");
    assert!(done.text.contains("2 clusters from k-means"), "{}", done.text);
    let desc = run(&mut app, "describe_clusters", "{}");
    assert!(desc.text.contains("Cluster 1") && desc.text.contains("Cluster 2") && desc.text.contains("CD3"), "{}", desc.text);
    // the two clusters split 1:2 (a third of the events are CD3+ CD4+)
    let pct: Vec<f64> = desc.text.lines().filter(|l| l.starts_with("Cluster ")).filter_map(|l| l.split('(').nth(1)?.split('%').next()?.parse().ok()).collect();
    assert_eq!(pct.len(), 2, "{}", desc.text);
    assert!(pct.iter().any(|&p| (p - 33.3).abs() < 3.0), "{pct:?}");
    // MEM labels: the CD3+ CD4+ cluster is enriched (the strongest score is +10 or -10, one per cluster)
    let mems: Vec<&str> = desc.text.lines().map(str::trim_start).filter(|l| l.starts_with("MEM:")).collect();
    assert_eq!(mems.len(), 2, "{}", desc.text);
    assert!(mems.iter().any(|l| l.contains("+10")) || mems.iter().any(|l| l.contains("-10")), "{mems:?}");
    let st = run(&mut app, "check_cluster_stability", r#"{"runs":4}"#);
    assert!(st.text.contains("re-run 4 times") && st.text.matches(": stable").count() == 2 && st.text.contains("No cluster dissolves"), "two well-separated clusters come back every time: {}", st.text);
    // FlowSOM choosing its own number of metaclusters: the two populations
    let started = run(&mut app, "run_clustering", r#"{"method":"flowsom","k":"auto","seed":3}"#);
    assert!(started.text.contains("k chosen by consensus"), "{}", started.text);
    let done = run(&mut app, "wait_for_job", "{}");
    let desc = run(&mut app, "describe_clusters", "{}");
    assert!(done.text.contains("FlowSOM made 2 clusters"), "two populations, two metaclusters: {}", done.text);
    assert!(desc.text.contains("metaclusters chosen by consensus clustering") && desc.text.contains("PAC by k: 2:"), "{}", desc.text);
    assert!(app.run_tool("run_clustering", &j(r#"{"method":"kmeans","k":"auto"}"#)).is_error);
    run(&mut app, "run_clustering", r#"{"method":"kmeans","k":2,"seed":3}"#);
    run(&mut app, "wait_for_job", "{}");
    let map = run(&mut app, "view_map", r#"{"color_by":"cluster"}"#);
    assert!(map.png.as_ref().is_some_and(|p| p.starts_with(&[0x89, b'P', b'N', b'G'])) && map.text.contains("Legend"), "{}", map.text);
    assert!(run(&mut app, "view_map", r#"{"color_by":"marker","marker":"CD4-A"}"#).png.is_some());
    let named = run(&mut app, "set_cluster_naming", r#"{"thresholds":{"CD3-A":2000,"CD4-A":1500},"rules":[{"name":"T helper","positive":["CD3-A","CD4-A"]}],"name_method":"thresholds"}"#);
    assert!(named.text.contains("T helper = CD3-A+CD4-A+") || named.text.contains("T helper = CD3+CD4+") || named.text.contains("T helper ="), "{}", named.text);
    assert!(named.text.contains("Cluster names now") && named.text.contains("T helper"), "the CD3+ CD4+ cluster takes the rule's name: {}", named.text);
    let ok = run(&mut app, "approve_clusters", r#"{"scope":"pooled"}"#);
    assert!(ok.text.contains("T helper to the gating tree") && ok.text.contains("in 2 samples (map events only)"), "{}", ok.text);
    assert!(app.session.tree(0).find(&["T helper"]).is_some() && app.session.tree(1).find(&["T helper"]).is_some(), "{}", app.run_tool("get_gating_tree", &j(r#"{"sample":0}"#)).text);
    let dir = std::env::temp_dir().join(format!("sf-disc-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    run(&mut app, "export_map", &format!(r#"{{"path":{}}}"#, sf_core::json::Json::Str(dir.join("map.csv").display().to_string()).write()));
    let csv = std::fs::read_to_string(dir.join("map.csv")).unwrap();
    assert!(csv.starts_with("sample,event,map_1,map_2,cluster,cluster_name,") && csv.lines().count() == 801, "{}", &csv[..200.min(csv.len())]);
    run(&mut app, "export_map", &format!(r#"{{"path":{}}}"#, sf_core::json::Json::Str(dir.join("map.png").display().to_string()).write()));
    assert!(dir.join("map.png").is_file());
    assert!(app.run_tool("approve_clusters", &j(r#"{"clusters":[9]}"#)).is_error);
    let _ = std::fs::remove_dir_all(&dir);
    // ALTRA-35: a new map on the same transform keeps the thresholds the rules rest on
    run(&mut app, "run_dim_reduction", r#"{"markers":["CD3-A","CD4-A"],"events_per_sample":300,"method":"umap","n_neighbors":10,"seed":4}"#);
    run(&mut app, "wait_for_job", "{}");
    assert_eq!(app.disc.thresholds.len(), 2, "{:?}", app.disc.thresholds);
    let again = run(&mut app, "set_cluster_naming", "{}");
    assert!(again.text.contains("kept from the previous map") && !again.text.contains("Warning: no threshold"), "{}", again.text);
}

#[test]
fn an_agent_compares_groups_on_the_map_gates_on_it_and_approves_under_the_pooled_population() {
    // what an agent could not do before (found on the WGA blood data): cross entropy test, groups inside clusters,
    // changed regions, gating on the map; and approved clusters went under All Events, labelling debris too
    let mut app = App::new();
    for (si, name) in ["c1.fcs", "c2.fcs", "t1.fcs", "t2.fcs"].iter().enumerate() {
        let mut rng = Rng::new(40 + si as u64);
        let treated = si >= 2;
        let events: Vec<f32> = (0..900)
            .flat_map(|i| {
                // a tenth is debris (low FSC, outside "Cells"); of the cells, a third (control) or two thirds (treated) are CD3+ CD4+
                let debris = i % 10 == 0;
                let hi = if treated { i % 3 != 0 } else { i % 3 == 0 };
                let fsc = if debris { 5_000.0 } else { 60_000.0 + 100_000.0 * rng.next_f64() };
                let (cd3, cd4) = if hi { (8000.0, 6000.0) } else { (300.0, 200.0) };
                [fsc as f32, (rng.next_f64() * 100_000.0) as f32, (cd3 * (0.8 + 0.4 * rng.next_f64())) as f32, (cd4 * (0.8 + 0.4 * rng.next_f64())) as f32]
            })
            .collect();
        app.session.add_sample(LoadedSample::synthetic(name, &["FSC-A", "SSC-A", "CD3-A", "CD4-A"], vec![262_144.0; 4], events));
    }
    app.set_headless();
    let run = |app: &mut App, name: &str, input: &str| {
        let out = app.run_tool(name, &j(input));
        assert!(!out.is_error, "{name}: {}", out.text);
        out
    };
    // compensated data: a marker name also names the raw detector, and the compensated channel is taken
    run(&mut app, "apply_compensation", r#"{"matrix":"custom","detectors":["CD3-A","CD4-A"],"spillover":[[1,0.01],[0,1]]}"#);
    run(&mut app, "set_marker", r#"{"channel":"CD3-A","marker":"CD3"}"#);
    run(&mut app, "set_marker", r#"{"channel":"CD4-A","marker":"CD4"}"#);
    run(&mut app, "create_gate", r#"{"parent":[],"name":"Cells","type":"rectangle","x_channel":"FSC-A","y_channel":"SSC-A","x_min":40000,"x_max":200000,"y_min":0,"y_max":120000,"apply_to":"all_samples"}"#);
    run(&mut app, "create_sample_group", r#"{"name":"Control","samples":[0,1]}"#);
    run(&mut app, "create_sample_group", r#"{"name":"Treated","samples":[2,3]}"#);
    let started = run(&mut app, "run_dim_reduction", r#"{"population":["Cells"],"markers":["CD3","CD4"],"events_per_sample":300,"method":"umap","n_neighbors":10,"seed":2}"#);
    assert!(started.text.contains("Comp-CD3-A") && started.text.contains("Comp-CD4-A"), "{}", started.text);
    run(&mut app, "wait_for_job", "{}");
    run(&mut app, "run_clustering", r#"{"method":"flowsom","k":2,"seed":1}"#);
    run(&mut app, "wait_for_job", "{}");
    let desc = run(&mut app, "describe_clusters", "{}");
    assert!(desc.text.contains("[in brackets]") && desc.text.contains('['), "medians also in data values: {}", desc.text);

    // approved whole-file clusters sit under the pooled population and hold exactly its events
    run(&mut app, "approve_clusters", r#"{"names":["A","B"],"scope":"all_events"}"#);
    for s in 0..4 {
        let cells = app.session.count(s, app.session.tree(s).find(&["Cells"]).unwrap());
        let (a, b) = (app.session.tree(s).find(&["Cells", "A"]), app.session.tree(s).find(&["Cells", "B"]));
        assert!(a.is_some() && b.is_some() && app.session.tree(s).find(&["A"]).is_none(), "sample {s}: {}", app.run_tool("get_gating_tree", &j(&format!(r#"{{"sample":{s}}}"#))).text);
        assert_eq!(app.session.count(s, a.unwrap()) + app.session.count(s, b.unwrap()), cells, "sample {s}: every Cells event, and no debris");
    }

    // the cross entropy test: a background job, then the result
    let first = run(&mut app, "compare_on_map", r#"{"test":"cross_entropy","by":"group"}"#);
    assert!(first.text.contains("wait_for_job"), "{}", first.text);
    let w = run(&mut app, "wait_for_job", "{}");
    assert!(w.text.starts_with("done"), "{}", w.text);
    let ce = run(&mut app, "compare_on_map", r#"{"test":"cross_entropy","by":"group"}"#);
    assert!(ce.text.contains("Cross entropy test between sample groups") && ce.text.contains("Control") && ce.text.contains("Treated") && ce.text.contains("KS D"), "{}", ce.text);
    // another partition reuses the computed values at once
    let by_sample = run(&mut app, "compare_on_map", r#"{"test":"cross_entropy","by":"sample"}"#);
    assert!(by_sample.text.contains("c1") && by_sample.text.contains("t2"), "{}", by_sample.text);
    // ALTRA-30: groups that overlap earlier ones are left out (and named); the agent can name the groups to compare
    run(&mut app, "create_sample_group", r#"{"name":"Early","samples":[0,2]}"#);
    run(&mut app, "create_sample_group", r#"{"name":"Late","samples":[1,3]}"#);
    let dflt = run(&mut app, "compare_on_map", r#"{"test":"cross_entropy","by":"group"}"#);
    assert!(dflt.text.contains("Early (shares samples with Control)") && dflt.text.contains("Treated"), "{}", dflt.text);
    let named = run(&mut app, "compare_on_map", r#"{"test":"cross_entropy","by":"group","groups":["Early","Late"]}"#);
    assert!(named.text.contains("Early") && named.text.contains("Late") && !named.text.contains("Left out") && !named.text.contains("Treated"), "{}", named.text);
    let both = app.run_tool("compare_on_map", &j(r#"{"test":"cross_entropy","by":"group","groups":["Control","Early"]}"#));
    assert!(both.is_error && both.text.contains("is in both 'Control' and 'Early'"), "{}", both.text);
    assert!(app.run_tool("compare_on_map", &j(r#"{"test":"cross_entropy","by":"group","groups":["Early"]}"#)).is_error);
    for g in ["Early", "Late"] {
        app.session.delete_group(g, crate::session::GroupDelete::ToSamples).unwrap();
    }

    // changed regions: the CD3+ CD4+ cluster is dominated by Treated, the other by Control
    let ch = run(&mut app, "compare_on_map", r#"{"test":"changed_regions","group_a":"Control","group_b":"Treated"}"#);
    assert!(ch.png.is_some() && ch.text.contains("dominated by Treated") && ch.text.contains("% B-dominated"), "{}", ch.text);
    assert!(run(&mut app, "view_map", r#"{"color_by":"changed"}"#).text.contains("mostly Treated"), "the legend names the bands");
    assert!(app.run_tool("compare_on_map", &j(r#"{"test":"changed_regions","group_a":"Control","group_b":"Nobody"}"#)).is_error);
    // T-REX: equal seeded subsamples, the bins, degree and direction, and the same answer from the same seed
    let tx = run(&mut app, "compare_on_map", r#"{"test":"trex","group_a":"Control","group_b":"Treated","k":30,"seed":3}"#);
    let d = tx.data.as_ref().expect("trex data");
    let per = d.get("events_per_group").and_then(|v| v.as_f64()).unwrap();
    assert!(per >= 30.0 && tx.text.contains("T-REX") && tx.text.contains("Degree of change") && tx.text.contains("[0,5]"), "{}", tx.text);
    let bins: f64 = d.get("bins").and_then(Json::as_arr).unwrap().iter().map(|b| b.get("events").and_then(|v| v.as_f64()).unwrap()).sum();
    assert_eq!(bins, 2.0 * per, "every subsampled event is in one bin");
    let again = run(&mut app, "compare_on_map", r#"{"test":"trex","group_a":"Control","group_b":"Treated","k":30,"seed":3}"#);
    assert_eq!(again.text, tx.text, "seeded");
    assert!(app.run_tool("compare_on_map", &j(r#"{"test":"trex","group_a":"Control","group_b":"Control"}"#)).is_error);

    // groups tested inside each cluster
    run(&mut app, "compare_on_map", r#"{"test":"inside_clusters"}"#);
    run(&mut app, "wait_for_job", "{}");
    let inside = run(&mut app, "compare_on_map", r#"{"test":"inside_clusters"}"#);
    assert!(inside.text.contains("inside each cluster") && inside.text.contains("A\t") && inside.text.contains("B\t"), "{}", inside.text);

    // the map as a plot an agent gates on
    let g = run(&mut app, "map_to_gating", "{}");
    // the reply gives the map population's real path (under the pooled population)
    assert!(g.text.contains("Map-1 runs from") && g.text.contains(r#"["Cells","Map events"]"#), "{}", g.text);
    let v = run(&mut app, "view_plot", r#"{"sample":0,"population":["Cells","Map events"],"x_channel":"Map-1","y_channel":"Map-2"}"#);
    assert!(v.png.is_some());
    let made = run(&mut app, "create_gate", r#"{"sample":0,"parent":["Cells","Map events"],"name":"Everywhere","type":"rectangle","x_channel":"Map-1","y_channel":"Map-2","x_min":-1000,"x_max":1000,"y_min":-1000,"y_max":1000,"apply_to":"all_samples"}"#);
    assert!(made.text.contains("Created \"Everywhere\""), "{}", made.text);
    for s in 0..4 {
        let n = app.session.count(s, app.session.tree(s).find(&["Cells", "Map events", "Everywhere"]).unwrap());
        assert_eq!(n, 300, "sample {s}: every pooled event of the sample is on the map");
    }
    // TriMap and EmbedSOM maps on the same pooled events
    for m in ["trimap", "embedsom"] {
        let started = run(&mut app, "run_dim_reduction", &format!(r#"{{"population":["Cells"],"markers":["CD3","CD4"],"events_per_sample":300,"method":"{m}","seed":2}}"#));
        assert!(started.text.contains(if m == "trimap" { "TriMap" } else { "EmbedSOM" }), "{}", started.text);
        let w = run(&mut app, "wait_for_job", "{}");
        assert!(w.text.starts_with("done"), "{m}: {}", w.text);
        let e = app.disc.emb.as_ref().unwrap();
        assert!(e.xy.iter().all(|v| v.is_finite()) && e.xy.len() == 2 * e.input.rows.len() && e.input.rows.len() == 1200, "{m}");
    }
}

#[test]
fn an_agent_draws_summary_graphs_names_a_panel_and_estimates_spillover_from_tube_pairs() {
    // two donors, each with a tube without and with a bright FITC dye that spills 260 % into AmCyan (the WGA blood data)
    let mut app = App::new();
    for (si, name) in ["d1 mock.fcs", "d2 mock.fcs", "d1 dye.fcs", "d2 dye.fcs"].iter().enumerate() {
        let mut rng = Rng::new(70 + si as u64);
        let dyed = si >= 2;
        let events: Vec<f32> = (0..1500)
            .flat_map(|i| {
                let cell = i % 5 != 0; // a fifth are "debris"
                // every cell has the same FITC background; the dye adds to it, and only the dye spills
                let dye = if dyed { 2500.0 * (0.8 + 0.4 * rng.next_f64()) } else { 0.0 };
                let fitc = 100.0 * (0.8 + 0.4 * rng.next_f64()) + dye;
                let cd45 = 1000.0 * (0.9 + 0.2 * rng.next_f64());
                let amcyan = cd45 + 2.6 * dye;
                [if cell { 120_000.0 } else { 5_000.0 } as f32, (rng.next_f64() * 100_000.0) as f32, fitc as f32, amcyan as f32]
            })
            .collect();
        app.session.add_sample(LoadedSample::synthetic(name, &["FSC-A", "SSC-A", "FITC-A", "AmCyan-A"], vec![262_144.0; 4], events));
    }
    app.set_headless();
    let run = |app: &mut App, name: &str, input: &str| {
        let out = app.run_tool(name, &j(input));
        assert!(!out.is_error, "{name}: {}", out.text);
        out
    };
    // the whole panel in one call; a typo changes nothing
    assert!(app.run_tool("set_panel", &j(r#"{"markers":{"FITC-A":"WGA","AmCyn-A":"CD45"}}"#)).is_error);
    assert_eq!(app.session.marker("FITC-A"), None, "nothing named when one channel is wrong");
    run(&mut app, "set_panel", r#"{"markers":{"FITC-A":"WGA","AmCyan-A":"CD45"}}"#);
    assert_eq!(app.session.marker("AmCyan-A").as_deref(), Some("CD45"));

    run(&mut app, "create_gate", r#"{"parent":[],"name":"Cells","type":"interval","x_channel":"FSC-A","x_min":50000,"x_max":200000,"apply_to":"all_samples"}"#);
    let est = run(&mut app, "estimate_spillover", r#"{"pairs":[{"stained":2,"unstained":0},{"stained":3,"unstained":1}],"from":"FITC-A","into":["AmCyan-A"],"population":["Cells"]}"#);
    let last = est.text.lines().find(|l| l.starts_with("median of the pairs")).unwrap();
    let pct: f64 = last.split('\t').nth(1).unwrap().trim().parse().unwrap();
    assert!((pct - 260.0).abs() < 8.0, "about 260 %: {}", est.text);
    assert!(est.text.contains("FITC-A into AmCyan-A ="), "{}", est.text);

    // summary graphs of every kind, with the test on them and the numbers returned
    run(&mut app, "create_sample_group", r#"{"name":"Mock","samples":[0,1]}"#);
    run(&mut app, "create_sample_group", r#"{"name":"Dye","samples":[2,3]}"#);
    let dir = std::env::temp_dir().join(format!("sf-sum-{}", crate::assist::bridge::new_token()));
    std::fs::create_dir_all(&dir).unwrap();
    for kind in ["bar", "box", "dot", "paired"] {
        let out = run(&mut app, "summary_plot", &format!(r#"{{"groups":["Mock","Dye"],"population":["Cells"],"metric":"median","channel":"WGA","kind":"{kind}"}}"#));
        assert!(out.png.is_some() && out.text.contains("Mock\t2\t") && out.text.contains("Dye\t2\t"), "{kind}: {}", out.text);
        assert!(out.text.contains("p ="), "{kind}: the group test is on the graph: {}", out.text);
    }
    let p = |f: &str| sf_core::json::Json::Str(dir.join(f).display().to_string()).write();
    run(&mut app, "summary_plot", &format!(r#"{{"groups":["Mock","Dye"],"population":["Cells"],"kind":"bar","error":"sem","path":{}}}"#, p("cells.png")));
    run(&mut app, "summary_plot", &format!(r#"{{"groups":["Mock","Dye"],"populations":[["Cells"]],"kind":"stacked","path":{}}}"#, p("stack.svg")));
    run(&mut app, "summary_plot", &format!(r#"{{"groups":{{"A":[0,2],"B":[1,3]}},"population":["Cells"],"path":{}}}"#, p("numbers.csv")));
    assert!(std::fs::read(dir.join("cells.png")).unwrap().starts_with(&[0x89, b'P', b'N', b'G']));
    assert!(std::fs::read_to_string(dir.join("stack.svg")).unwrap().contains("<svg"));
    assert!(std::fs::read_to_string(dir.join("numbers.csv")).unwrap().starts_with("group,n,mean,SD,SEM,median"));
    assert!(app.run_tool("summary_plot", &j(r#"{"groups":["Mock"],"kind":"stacked"}"#)).is_error, "stacked needs populations");
    assert!(app.run_tool("summary_plot", &j(r#"{"groups":["Nobody"]}"#)).is_error);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_population_is_deleted_from_every_sample_in_one_call() {
    // leaked copies in many samples took one delete call each (16 on the apoptosis data)
    let mut app = app_with_sample();
    app.session.add_sample(panel_two("p2.fcs", ["450", "220", "347", "489"], 5));
    app.session.add_sample(panel_two("p3.fcs", ["450", "220", "347", "489"], 6));
    for s in 0..3 {
        let r = app.run_tool("create_gate", &j(&format!(r#"{{"sample":{s},"parent":[],"name":"Big","type":"interval","x_channel":"FSC-A","x_min":100000,"x_max":200000}}"#)));
        assert!(!r.is_error, "{}", r.text);
    }
    let r = app.run_tool("delete_population", &j(r#"{"population":["Big"],"all_samples":true}"#));
    assert!(!r.is_error && r.text.contains("from 3 sample(s)"), "{}", r.text);
    assert!((0..3).all(|s| app.session.tree(s).find(&["Big"]).is_none()));
    assert!(app.run_tool("delete_population", &j(r#"{"population":["Big"],"all_samples":true}"#)).is_error, "nothing left to delete");
}

#[test]
fn fresh_run_fixes_gate_copies_panels_stacked_n_spillover_signs_and_control_tubes() {
    // B5: an edit on one sample says which copies it left; all_samples moves them too
    let mut app = app_with_sample();
    app.session.add_sample(panel_two("p2.fcs", ["450", "220", "347", "489"], 5));
    app.session.add_sample(panel_two("p3.fcs", ["450", "220", "347", "489"], 6));
    let run = |app: &mut App, name: &str, input: &str| {
        let out = app.run_tool(name, &j(input));
        assert!(!out.is_error, "{name}: {}", out.text);
        out
    };
    run(&mut app, "create_gate", r#"{"sample":0,"parent":[],"name":"Big","type":"interval","x_channel":"FSC-A","x_min":100000,"x_max":200000}"#);
    run(&mut app, "apply_to_samples", r#"{"sample":0,"population":["Big"],"target":"all_samples"}"#);
    // applied to all samples, the gate belongs to them: an edit reaches every copy unless asked otherwise (ALTRA-22)
    let one = run(&mut app, "edit_gate", r#"{"sample":0,"population":["Big"],"x_min":120000,"x_max":200000,"only_this_sample":true}"#);
    assert!(one.text.contains("Only sample 0 changed"), "{}", one.text);
    // sample 0 has its own position now, so a plain edit there stays there and says how to reach the rest
    let own = run(&mut app, "edit_gate", r#"{"sample":0,"population":["Big"],"x_min":125000,"x_max":200000}"#);
    assert!(own.text.contains("Only sample 0 changed") && own.text.contains("all_samples true"), "{}", own.text);
    let all = run(&mut app, "edit_gate", r#"{"sample":0,"population":["Big"],"x_min":130000,"x_max":200000,"all_samples":true}"#);
    assert!(all.text.contains("on its 2 other member(s)"), "{}", all.text);
    let g0 = app.session.gate_of(0, app.session.tree(0).find(&["Big"]).unwrap()).unwrap();
    assert!((1..3).all(|s| app.session.gate_of(s, app.session.tree(s).find(&["Big"]).unwrap()).as_ref() == Some(&g0)), "the copies moved with it");

    // B7: a stacked graph knows its samples (it said n = 0)
    run(&mut app, "create_sample_group", r#"{"name":"A","samples":[0,1]}"#);
    let st = run(&mut app, "summary_plot", r#"{"groups":{"A":[0,1],"B":[2]},"populations":[["Big"]],"kind":"stacked"}"#);
    assert!(st.text.contains("A\t2\t") && st.text.contains("B\t1\t") && !st.text.contains("(no values)"), "{}", st.text);

    // B22: a negative estimate is not "above 0.5 %"
    let mut sp = App::new();
    for (si, name) in ["m1.fcs", "m2.fcs", "d1.fcs", "d2.fcs"].iter().enumerate() {
        let mut rng = Rng::new(90 + si as u64);
        let dyed = si >= 2;
        let events: Vec<f32> = (0..1000)
            .flat_map(|_| {
                let dye = if dyed { 3000.0 } else { 0.0 };
                // the dye spills +10 % into PE and nothing into APC, whose tubes differ by -50 (a tube difference)
                [120_000.0, (rng.next_f64() * 100_000.0) as f32, (100.0 + dye) as f32, (500.0 + 0.1 * dye) as f32, (800.0 - if dyed { 50.0 } else { 0.0 }) as f32]
            })
            .collect();
        sp.session.add_sample(LoadedSample::synthetic(name, &["FSC-A", "SSC-A", "FITC-A", "PE-A", "APC-A"], vec![262_144.0; 5], events));
    }
    sp.set_headless();
    let est = sp.run_tool("estimate_spillover", &j(r#"{"pairs":[{"stained":2,"unstained":0},{"stained":3,"unstained":1}],"from":"FITC-A","into":["PE-A","APC-A"]}"#));
    assert!(!est.is_error, "{}", est.text);
    let above = est.text.lines().find(|l| l.starts_with("Above 0.5 %")).unwrap_or_default();
    assert!(above.contains("PE-A") && !above.contains("APC-A"), "{}", est.text);
    assert!(est.text.contains("Negative (no spillover") && est.text.contains("APC-A -1.67 %"), "{}", est.text);

    // B15: two panels in one workspace are named in the overview
    let mut two = app_with_sample();
    let other = LoadedSample::synthetic("other panel.fcs", &["FSC-A", "SSC-A", "BV421-A"], vec![262_144.0; 3], vec![1.0; 30]);
    two.session.add_sample(other);
    let ov = two.run_tool("get_overview", &j("{}"));
    assert!(ov.text.contains("2 different fluorescence channel sets") && ov.text.contains("panel 2: samples 1 - BV421-A"), "{}", ov.text);

    // B1/B8: FMO tubes written without a space, and a single stain named after its one dye, are control tubes
    let named = |n: &str| LoadedSample::synthetic(n, &["FSC-A", "FITC-A", "PE-A", "APC-A"], vec![262_144.0; 4], vec![1.0; 8]);
    assert!(crate::positivity::is_control_sample(&named("TREG_CD48FMO_013.fcs")));
    assert!(crate::positivity::is_control_sample(&named("TREG_CD45 FITC_008.fcs")), "a single stain named after its dye");
    assert!(!crate::positivity::is_control_sample(&named("TREG_G1-1_014.fcs")));
    let mut fmo = App::new();
    fmo.session.add_sample(named("TREG_CD4 FMO_012.fcs"));
    fmo.set_headless();
    let f = fmo.run_tool("find_single_stain_controls", &j("{}"));
    assert!(f.text.contains("FMO control, by its name for CD4"), "{}", f.text);

    // an FMO tube's percentile becomes the channel's threshold, with the share above it in each stained sample
    let mut ft = App::new();
    let tube = |n: &str, pe: f32| LoadedSample::synthetic(n, &["FSC-A", "PE-A"], vec![262_144.0; 2], (0..200).flat_map(|i| [100_000.0, if i % 4 == 0 { pe } else { i as f32 }]).collect());
    ft.session.add_sample(tube("PE FMO.fcs", 150.0));
    ft.session.add_sample(tube("sample 1.fcs", 5000.0));
    ft.set_headless();
    let r = ft.run_tool("set_fmo_threshold", &j(r#"{"sample":0,"population":[],"channel":"PE-A","percentile":99}"#));
    assert!(!r.is_error && r.text.contains("FMO threshold for PE-A") && r.text.contains("1 sample 1: 2"), "{}", r.text);
    assert!(ft.session.fmo("PE-A").is_some(), "recorded for the app");
    let warn = ft.run_tool("set_fmo_threshold", &j(r#"{"sample":1,"population":[],"channel":"PE-A"}"#));
    assert!(warn.text.contains("not named as an FMO"), "{}", warn.text);
    // validation C-1: a plot with the FMO line on it (dashed) aborted the whole process at view_plot's 130 dpi
    let mut fv = App::new();
    let spread = |n: &str, pe: f32| LoadedSample::synthetic(n, &["FSC-A", "PE-A"], vec![262_144.0; 2], (0..400).flat_map(|i| [20_000.0 + 400.0 * i as f32, pe * (1.0 + (i % 50) as f32)]).collect());
    fv.session.add_sample(spread("PE FMO.fcs", 3.0));
    fv.session.add_sample(spread("sample 1.fcs", 60.0));
    fv.set_headless();
    assert!(!fv.run_tool("set_fmo_threshold", &j(r#"{"sample":0,"population":[],"channel":"PE-A"}"#)).is_error);
    for args in [r#"{"sample":1,"population":[],"x_channel":"PE-A","y_channel":"FSC-A"}"#, r#"{"sample":1,"population":[],"x_channel":"FSC-A","y_channel":"PE-A"}"#, r#"{"sample":1,"population":[],"x_channel":"PE-A"}"#] {
        let v = fv.run_tool("view_plot", &j(args));
        assert!(!v.is_error && v.png.as_ref().is_some_and(|p| p.len() > 1000), "{args}: {}", v.text);
    }
}

#[test]
fn an_fmo_series_is_read_right_and_a_control_from_other_settings_or_with_misfit_gates_is_flagged() {
    // the shape of the 17-colour PBMC FMO set of the validation: a full stain "for FMOs" and FMO tubes named
    // "FMO <marker>_Unmixed", one of them recorded at another FSC voltage with its cells elsewhere on FSC
    let tube = |n: &str, fsc_v: &str, pe: f32, fsc_lo: f32| {
        let ev: Vec<f32> = (0..400).flat_map(|i| [fsc_lo + 400.0 * (i % 200) as f32, pe * (1.0 + (i % 50) as f32)]).collect();
        let mut s = LoadedSample::synthetic(n, &["FSC-A", "PE-A"], vec![262_144.0; 2], ev);
        for (k, v) in [("$PAR", "2"), ("$P1N", "FSC-A"), ("$P2N", "PE-A"), ("$P1V", fsc_v), ("$P2V", "450")] {
            s.keywords.insert(k.into(), v.into());
        }
        s
    };
    let mut app = App::new();
    app.session.add_sample(tube("PBMC multicolor for FMOs_Unmixed.fcs", "150", 60.0, 20_000.0));
    app.session.add_sample(tube("FMO CD25_Unmixed.fcs", "150", 3.0, 20_000.0));
    app.session.add_sample(tube("FMO CD69_Unmixed.fcs", "120", 3.0, 45_000.0));
    app.set_headless();
    // validation B-1 and B-2
    let f = app.run_tool("find_single_stain_controls", &j("{}"));
    assert!(f.text.contains("0: PBMC multicolor for FMOs_Unmixed.fcs - fully stained sample"), "{}", f.text);
    assert!(f.text.contains("1: FMO CD25_Unmixed.fcs - FMO control, by its name for CD25 "), "{}", f.text);
    assert!(!f.text.contains("for Unmixed"), "{}", f.text);
    assert!(!crate::positivity::is_control_sample(app.session.sample(0)), "the full stain stays in maps and comparisons");
    let g = app.run_tool("create_gate", &j(r#"{"parent":[],"name":"G","type":"rectangle","x_channel":"FSC-A","y_channel":"PE-A","x_min":20000,"x_max":60000,"y_min":-1000,"y_max":1000000,"apply_to":"all_samples"}"#));
    assert!(!g.is_error, "{}", g.text);
    // a control recorded with the sample, whose gates fit: no caution, and the full stain is the stained sample
    let ok = app.run_tool("set_fmo_threshold", &j(r#"{"sample":1,"population":["G"],"channel":"PE-A"}"#));
    assert!(!ok.is_error && !ok.text.contains("CAUTION") && ok.text.contains("0 PBMC multicolor for FMOs_Unmixed: "), "{}", ok.text);
    // validation M-3: another FSC voltage, and the copied gate holds a far smaller share of its parent
    let bad = app.run_tool("set_fmo_threshold", &j(r#"{"sample":2,"population":["G"],"channel":"PE-A"}"#));
    assert!(!bad.is_error, "{}", bad.text);
    assert!(bad.text.contains("CAUTION: this control was recorded at different detector settings from 1 stained sample(s): 0 PBMC multicolor for FMOs_Unmixed (FSC 150 V (here 120))"), "{}", bad.text);
    assert!(bad.text.contains("CAUTION: the gates may not fit this control tube: \"G\" holds 19."), "{}", bad.text);
}

#[test]
fn every_agent_call_is_logged_and_the_log_is_saved_and_old_messages_do_not_linger() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    app.run_tool("view_plot", &j(r#"{"population":[],"x_channel":"FSC-A","y_channel":"SSC-A"}"#));
    app.run_tool("population_stats", &j(r#"{"populations":[[]],"metrics":["count"]}"#));
    assert!(app.journal.iter().any(|(_, m)| m.starts_with("Agent · view_plot")), "{:?}", app.journal);
    assert!(app.journal.iter().any(|(_, m)| m.starts_with("Agent · population_stats")), "a call that changes nothing on screen is logged too");
    let dir = std::env::temp_dir().join(format!("sf-log-{}", crate::assist::bridge::new_token()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("run log.md");
    let r = app.run_tool("save_analysis_log", &j(&format!(r#"{{"path":{}}}"#, Json::Str(path.display().to_string()).write())));
    assert!(!r.is_error, "{}", r.text);
    let doc = std::fs::read_to_string(&path).unwrap();
    assert!(doc.contains("StreamFLOW analysis log") && doc.contains("Agent · view_plot") && doc.contains("Data: 1 FCS file(s)"), "{doc}");
    // the MIFlowCyt checklist: what the session records is ticked, what the author must add is not
    assert!(doc.contains("MIFlowCyt checklist") && doc.contains("[x] 2. Samples: 1 FCS file(s)") && doc.contains("[ ] 1. Experiment overview"), "{doc}");
    assert!(!doc.contains("References:"), "no method with a paper was used: {doc}");
    // a logicle gate brings its paper into the methods text
    app.run_tool("create_gate", &j(r#"{"parent":[],"name":"Bright","type":"interval","x_channel":"CD3-A","x_min":1000,"x_max":100000}"#));
    let m = app.methods_text();
    assert!(m.to_lowercase().contains("logicle") && m.contains("[1] Parks DR") && m.contains("doi:10.1002/cyto.a.20258"), "{m}");
    assert!(m.contains("Input files (SHA-256):
  not from a file  t.fcs"), "a synthetic sample has no file to fingerprint: {m}");
    let _ = std::fs::remove_dir_all(&dir);

    // a message from one screen is not left standing on the next
    app.status = "10 sample(s) × 7 population(s).".into();
    settle(&mut app, &ctx);
    app.module = Module::Statistics;
    settle(&mut app, &ctx);
    assert_ne!(app.status, "10 sample(s) × 7 population(s).", "the old message was cleared on the screen change");
}

#[test]
fn each_experiment_gets_its_own_workspace() {
    // one workspace per experiment: an agent can start an empty one, and is told when it adds another experiment
    let mut app = app_with_sample();
    app.run_tool("create_gate", &j(r#"{"parent":[],"name":"Big","type":"interval","x_channel":"FSC-A","x_min":100000,"x_max":200000}"#));
    let r = app.run_tool("new_workspace", &j("{}"));
    assert!(r.is_error && r.text.contains("unsaved"), "{}", r.text);
    let r = app.run_tool("new_workspace", &j(r#"{"discard_unsaved":true}"#));
    assert!(!r.is_error && r.text.contains("1 sample(s) closed"), "{}", r.text);
    assert!(app.session.samples().is_empty());
    // the log of the new experiment holds nothing of the one before, and neither does the job report
    let steps = app.steps_json().write();
    assert!(!steps.contains("create_gate") && steps.contains("new_workspace"), "{steps}");
    app.ai.job_note = Some("FlowSOM made 8 clusters.".into());
    app.run_tool("new_workspace", &j(r#"{"discard_unsaved":true}"#));
    let w = app.run_tool("wait_for_job", &j("{}"));
    assert!(!w.text.contains("FlowSOM"), "{}", w.text);
    // a full path on the system the test runs on: only Windows has drive letters
    let wsp = if cfg!(windows) { "C:/x/a.wsp" } else { "/x/a.wsp" };
    let r = app.run_tool("open_workspace", &j(&format!(r#"{{"path":"{wsp}"}}"#)));
    assert!(r.is_error && r.text.contains("open_files"), "{}", r.text);

    let Ok(base) = std::env::var("STREAMFLOW_TEST_ASSETS") else { return };
    let (wga, eos) = (std::path::Path::new(&base).join("FlowRepository_FR-FCM-ZZQ9_files").join("Specimen_003_8006wga_P1_010.fcs"), std::path::Path::new(&base).join("FlowRepository_FR-FCM-ZYNE_files").join("Patient_10_Baseline_None.fcs"));
    if !wga.is_file() || !eos.is_file() {
        return;
    }
    let open = |app: &mut App, p: &std::path::Path| app.run_tool("open_files", &j(&format!(r#"{{"paths":[{}]}}"#, Json::Str(p.display().to_string()).write())));
    assert!(!open(&mut app, &wga).text.contains("its own workspace"), "the first experiment needs no note");
    let r = open(&mut app, &eos);
    assert!(!r.is_error && r.text.contains("its own workspace") && r.text.contains("new_workspace"), "{}", r.text);
}

#[test]
fn cluster_names_are_made_unique() {
    let n = crate::embed::unique_names(vec!["Eosinophils".into(), "Neutrophils".into(), "Eosinophils".into(), "Eosinophils".into()]);
    assert_eq!(n, vec!["Eosinophils", "Neutrophils", "Eosinophils (2)", "Eosinophils (3)"]);
}

#[test]
fn an_agent_exports_figures_event_files_and_spreadsheets() {
    let mut app = app_with_sample();
    app.set_headless();
    let run = |app: &mut App, name: &str, input: String| {
        let out = app.run_tool(name, &j(&input));
        assert!(!out.is_error, "{name}: {}", out.text);
        out
    };
    run(&mut app, "create_gate", r#"{"parent":[],"name":"Cells","type":"rectangle","x_channel":"FSC-A","y_channel":"SSC-A","x_min":20000,"x_max":180000,"y_min":5000,"y_max":90000}"#.into());
    // the user has this population open on other axes: an export must leave that window as it was
    let node = app.session.tree(0).find(&["Cells"]).unwrap();
    let id = app.open_tab(0, node).unwrap();
    app.session.window_mut(id).unwrap().x_chan = "CD3-A".into();
    let before = app.session.window(id).cloned().unwrap();
    let dir = std::env::temp_dir().join(format!("sf-xport-{}", crate::assist::bridge::new_token()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = |f: &str| sf_core::json::Json::Str(dir.join(f).display().to_string()).write();
    let png = run(&mut app, "export_plot", format!(r#"{{"population":["Cells"],"x_channel":"CD3-A","y_channel":"CD4-A","path":{},"dpi":150}}"#, p("cd3cd4.png")));
    assert!(png.png.is_some() && png.text.contains("at 150 dpi"), "{}", png.text);
    assert!(std::fs::read(dir.join("cd3cd4.png")).unwrap().starts_with(&[0x89, b'P', b'N', b'G']));
    let win = app.session.window(id).unwrap();
    assert!(win.x_chan == before.x_chan && win.y_chan == before.y_chan && win.kind == before.kind, "the user's window is put back");
    run(&mut app, "export_plot", format!(r#"{{"x_channel":"CD4-A","path":{}}}"#, p("hist.svg")));
    assert!(std::fs::read_to_string(dir.join("hist.svg")).unwrap().starts_with("<svg") || std::fs::read_to_string(dir.join("hist.svg")).unwrap().contains("<svg"));
    let windows = app.session.windows.len();
    run(&mut app, "export_plot", format!(r#"{{"population":[],"x_channel":"FSC-A","y_channel":"SSC-A","path":{},"kind":"contour"}}"#, p("all.pdf")));
    assert_eq!(app.session.windows.len(), windows, "a window opened only for the export is closed again");
    assert!(std::fs::read(dir.join("all.pdf")).unwrap().starts_with(b"%PDF"));
    assert!(app.run_tool("export_plot", &j(&format!(r#"{{"x_channel":"CD4-A","path":{}}}"#, p("x.jpg")))).is_error);
    // events
    let ev = run(&mut app, "export_events", format!(r#"{{"population":["Cells"],"folder":{},"format":"fcs"}}"#, p("fcs")));
    assert!(ev.text.contains("Wrote 1 file(s)"), "{}", ev.text);
    let fcs = std::fs::read_dir(dir.join("fcs")).unwrap().flatten().next().unwrap().path();
    let back = crate::sample::LoadedSample::from_fcs(&fcs).unwrap();
    let want = app.session.count(0, node);
    assert_eq!(back.n_events, want, "the FCS holds exactly the population's events");
    run(&mut app, "export_events", format!(r#"{{"population":["Cells"],"folder":{},"format":"csv"}}"#, p("csv")));
    let csv = std::fs::read_dir(dir.join("csv")).unwrap().flatten().next().unwrap().path();
    assert_eq!(std::fs::read_to_string(csv).unwrap().lines().count(), want + 1);
    // statistics as a spreadsheet
    let x = run(&mut app, "export_statistics", format!(r#"{{"path":{},"populations":[["Cells"]],"metrics":["count","pct_parent","median"],"channels":["CD4-A"]}}"#, p("stats.xlsx")));
    assert!(x.text.contains("row(s)"), "{}", x.text);
    assert!(std::fs::read(dir.join("stats.xlsx")).unwrap().starts_with(b"PK"), "an xlsx is a zip");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_agent_runs_cross_sample_classifier_kinetics_and_longitudinal() {
    let mut app = App::new();
    for (si, name) in ["c1.fcs", "c2.fcs", "c3.fcs", "t1.fcs", "t2.fcs", "t3.fcs"].iter().enumerate() {
        let mut rng = Rng::new(40 + si as u64);
        let treated = si >= 3;
        let events: Vec<f32> = (0..1500)
            .flat_map(|i| {
                let hi = (i % 10) < if treated { 6 } else { 2 };
                let t = i as f64 / 15.0;
                let signal = if hi { 6000.0 } else { 300.0 } * if treated && t > 50.0 { 2.0 } else { 1.0 };
                [(rng.next_f64() * 200_000.0) as f32, (rng.next_f64() * 100_000.0) as f32, (signal * (0.8 + 0.4 * rng.next_f64())) as f32, t as f32]
            })
            .collect();
        app.session.add_sample(LoadedSample::synthetic(name, &["FSC-A", "SSC-A", "CD4-A", "Time"], vec![262_144.0, 262_144.0, 262_144.0, 1024.0], events));
    }
    app.set_headless();
    let run = |app: &mut App, name: &str, input: &str| {
        let out = app.run_tool(name, &j(input));
        assert!(!out.is_error, "{name}: {}", out.text);
        out.text
    };
    run(&mut app, "create_gate", r#"{"parent":[],"name":"CD4+","type":"interval","x_channel":"CD4-A","x_min":2000,"x_max":200000,"apply_to":"all_samples"}"#);
    let m = run(&mut app, "cross_sample_matrix", r#"{"drift_population":["CD4+"]}"#);
    assert!(m.contains("6 samples x 1 populations") && m.contains("CD4+\t") && m.contains("Median fluorescence of CD4+"), "{m}");
    // the drift table is one row per channel with one value per sample (it was printed transposed: a sample's
    // medians under a channel's name, found on the WGA data)
    let drift: Vec<&str> = m.split("drift across the run").nth(1).unwrap().lines().skip(2).filter(|l| !l.trim().is_empty()).collect();
    assert!(drift.iter().any(|l| l.starts_with("CD4-A")), "{m}");
    for l in &drift {
        assert_eq!(l.split('\t').count(), 1 + 6, "channel + 6 samples: {l}");
    }
    run(&mut app, "create_sample_group", r#"{"name":"Control","samples":[0,1,2]}"#);
    run(&mut app, "create_sample_group", r#"{"name":"Treated","samples":[3,4,5]}"#);
    let c = run(&mut app, "classify_samples", "{}");
    assert!(c.contains("PCA: PC1 explains") && c.contains("Control") && c.contains("Treated"), "{c}");
    let k = run(&mut app, "run_kinetics", r#"{"channel":"CD4-A","population":["CD4+"],"bins":10,"groups":["Control","Treated"]}"#);
    assert!(k.contains("Control (3 samples)") && k.contains("Treated (3 samples)"), "{k}");
    let l = run(&mut app, "run_longitudinal", r#"{"timepoints":[{"sample":0,"subject":"P1","time":0},{"sample":3,"subject":"P1","time":7},{"sample":1,"subject":"P2","time":0},{"sample":4,"subject":"P2","time":7}],"population":["CD4+"],"metric":"pct_total"}"#);
    assert!(l.contains("P1\t0") && l.contains("P2\t7"), "{l}");
    assert!(app.run_tool("run_longitudinal", &j("{}")).is_error);
}

#[test]
fn an_agent_reads_and_writes_only_in_the_folders_the_user_allows() {
    let mut app = app_with_sample();
    let base = std::env::temp_dir().join(format!("sf-allow-{}", crate::assist::bridge::new_token()));
    let (inbox, outbox, other) = (base.join("in"), base.join("out"), base.join("other"));
    for d in [&inbox, &outbox, &other] {
        std::fs::create_dir_all(d).unwrap();
    }
    app.ai.folders = Some(crate::assist::folders::Folders { read: Some(vec![inbox.clone()]), write: Some(vec![outbox.clone()]) });
    let p = |d: &std::path::Path, f: &str| sf_core::json::Json::Str(d.join(f).display().to_string()).write();
    let told = app.run_tool("agent_folders", &j("{}"));
    assert!(told.text.contains(&inbox.display().to_string()) && told.text.contains(&outbox.display().to_string()), "{}", told.text);
    let refused = app.run_tool("export_statistics", &j(&format!(r#"{{"path":{},"populations":[[]],"metrics":["count"]}}"#, p(&other, "s.csv"))));
    assert!(refused.is_error && refused.text.contains("refused") && !other.join("s.csv").exists(), "{}", refused.text);
    let ok = app.run_tool("export_statistics", &j(&format!(r#"{{"path":{},"populations":[[]],"metrics":["count"]}}"#, p(&outbox, "s.csv"))));
    assert!(!ok.is_error && outbox.join("s.csv").is_file(), "{}", ok.text);
    // reading is checked against the read folders: the out folder is not readable, and .. does not climb out
    let r = app.run_tool("open_files", &j(&format!(r#"{{"paths":[{}]}}"#, p(&outbox, "s.csv"))));
    assert!(r.is_error && r.text.contains("read"), "{}", r.text);
    let up = app.run_tool("open_workspace", &j(&format!(r#"{{"path":{}}}"#, p(&inbox, "../other/w.sfw"))));
    assert!(up.is_error && up.text.contains("refused"), "{}", up.text);
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn a_gating_strategy_with_a_bisector_draws_its_open_halves_as_finite_bands() {
    // a bisector's halves reach ±1e300; drawn as a histogram band that used to give an infinite width, NaN corners,
    // and a panic in the rasterizer (found by an agent's analysis run over MCP)
    let mut app = app_with_sample();
    // the halves are named after the channel's marker when it has one (TCR- / TCR+), as the tool promises
    app.run_tool("set_marker", &j(r#"{"channel":"CD3-A","marker":"TCR"}"#));
    let r = app.run_tool("create_gate", &j(r#"{"parent":[],"type":"bisector","x_channel":"CD3-A","x":5000}"#));
    assert!(!r.is_error && r.text.contains("\"TCR-\"") && r.text.contains("\"TCR+\""), "{}", r.text);
    let r = app.run_tool("create_gate", &j(r#"{"parent":["TCR+"],"name":"Bright","type":"interval","x_channel":"CD4-A","x_min":10000,"x_max":1e12}"#));
    assert!(!r.is_error, "{}", r.text);
    let r = app.run_tool("gating_strategy", &j("{}"));
    assert!(!r.is_error && r.png.is_some(), "{}", r.text);
    let svg = crate::figure::to_svg(&app.strategy_figure(0, 4, 200.0).unwrap());
    assert!(!svg.contains("NaN") && !svg.contains("inf"), "non-finite coordinates in the figure");
    // saved into a subfolder that does not exist yet: the folder is made
    let base = std::env::temp_dir().join(format!("sf-strat-{}", crate::assist::bridge::new_token()));
    let out = base.join("experiment 1").join("strategy.png");
    let r = app.run_tool("gating_strategy", &j(&format!(r#"{{"path":{}}}"#, Json::Str(out.display().to_string()).write())));
    assert!(!r.is_error && out.is_file(), "{}", r.text);
    let _ = std::fs::remove_dir_all(&base);
}

/// A sample of a second panel (FITC / PerCP) with its parameter keywords and detector voltages.
fn panel_two(name: &str, volts: [&str; 4], seed: u64) -> LoadedSample {
    let mut rng = Rng::new(seed);
    let events = (0..2000).flat_map(|_| [(rng.next_f64() * 200_000.0) as f32, (rng.next_f64() * 100_000.0) as f32, (rng.next_f64() * 20_000.0 - 500.0) as f32, (rng.next_f64() * 20_000.0 - 500.0) as f32]).collect();
    let chans = ["FSC-A", "SSC-A", "FITC-A", "PerCP-A"];
    let mut s = LoadedSample::synthetic(name, &chans, vec![262_144.0; 4], events);
    s.keywords.insert("$PAR".into(), "4".into());
    for (i, (c, v)) in chans.iter().zip(volts).enumerate() {
        s.keywords.insert(format!("$P{}N", i + 1), c.to_string());
        s.keywords.insert(format!("$P{}V", i + 1), v.to_string());
    }
    s
}

#[test]
fn an_agent_works_on_a_workspace_holding_two_panels() {
    // found gating two FlowRepository sets in one workspace over MCP: gates leaked into the other panel, controls
    // and markers were looked up in sample 0's panel only, quadrants could not be moved, group gates not deleted
    let mut app = app_with_sample(); // sample 0: CD3 / CD4 panel
    app.session.add_sample(panel_two("p2_base.fcs", ["450", "220", "347", "489"], 5));
    app.session.add_sample(panel_two("p2_120min.fcs", ["330", "250", "401", "511"], 6));
    app.session.add_sample(panel_two("p2_FITC_control.fcs", ["450", "220", "347", "489"], 7));
    app.session.draw_target = crate::session::DrawTarget::app_default(); // the app shares new gates with all samples

    // create_gate keeps the gate in its sample unless apply_to says otherwise
    let r = app.run_tool("create_gate", &j(r#"{"sample":1,"parent":[],"name":"Cells","type":"rectangle","x_channel":"FSC-A","y_channel":"SSC-A","x_min":10000,"x_max":190000,"y_min":5000,"y_max":95000}"#));
    assert!(!r.is_error, "{}", r.text);
    for s in [0, 2, 3] {
        assert!(app.session.tree(s).find(&["Cells"]).is_none(), "the gate leaked into sample {s}");
    }
    // a subtree applied to all samples reports the samples it reached, not the gates it copied
    app.run_tool("create_gate", &j(r#"{"sample":1,"parent":["Cells"],"name":"Big","type":"interval","x_channel":"FSC-A","x_min":100000,"x_max":200000}"#));
    let r = app.run_tool("apply_to_samples", &j(r#"{"sample":1,"population":["Cells"],"target":"all_samples","include_children":true}"#));
    assert!(!r.is_error && r.text.contains("(2 gate(s)) to 3 sample(s)"), "{}", r.text);

    // a quadrant applied to the group is moved by its crosshair, and deleted from the group on request
    let r = app.run_tool("create_gate", &j(r#"{"sample":1,"parent":["Cells"],"type":"quadrant","x_channel":"FITC-A","y_channel":"PerCP-A","x":5000,"y":5000,"apply_to":"all_samples"}"#));
    assert!(!r.is_error, "{}", r.text);
    let q = ["Cells", "FITC+ PerCP+"];
    let before = app.session.count(1, app.session.tree(1).find(&q).unwrap());
    let r = app.run_tool("edit_gate", &j(r#"{"sample":1,"population":["Cells","FITC+ PerCP+"],"x":10000,"y":10000,"only_this_sample":true}"#));
    assert!(!r.is_error && r.text.contains("Moved the quadrant"), "{}", r.text);
    let after = app.session.count(1, app.session.tree(1).find(&q).unwrap());
    assert!(after < before, "{before} -> {after}");
    // figures name each quadrant sector in its corner (besides the panel's subtitle listing them)
    let svg = crate::figure::to_svg(&app.strategy_figure(1, 4, 200.0).unwrap());
    assert!(svg.matches("FITC- PerCP-").count() >= 2, "no quadrant labels in the figure");
    let r = app.run_tool("delete_population", &j(r#"{"sample":2,"population":["Cells","FITC+ PerCP-"]}"#));
    assert!(r.is_error && r.text.contains("group \"delete\""), "{}", r.text);
    let r = app.run_tool("delete_population", &j(r#"{"sample":2,"population":["Cells","FITC+ PerCP-"],"group":"delete"}"#));
    assert!(!r.is_error && r.text.contains("from 3 sample(s)") && r.text.contains("kept where a sample had changed it"), "{}", r.text);
    for s in [0, 2, 3] {
        assert!(app.session.tree(s).find(&["Cells", "FITC+ PerCP-"]).is_none(), "still in sample {s}");
    }
    // sample 1's copy was moved after it was applied, so it is that sample's own now and stays
    assert!(app.session.tree(1).find(&["Cells", "FITC+ PerCP-"]).is_some());

    // markers, controls and compensation use each sample's own channels
    let r = app.run_tool("set_marker", &j(r#"{"channel":"PerCP-A","marker":"7-AAD"}"#));
    assert!(!r.is_error, "{}", r.text);
    let r = app.run_tool("find_single_stain_controls", &j("{}"));
    assert!(r.text.contains("2 different detector sets") && r.text.contains("3: p2_FITC_control.fcs - named for FITC-A") || r.text.contains("3: p2_FITC_control.fcs - control for FITC-A"), "{}", r.text);
    let r = app.run_tool("compute_compensation", &j(r#"{"controls":[{"sample":3,"detector":"FITC-A"}],"method":"slope"}"#));
    assert!(!r.text.contains("is not a detector"), "{}", r.text);

    // two groups may own a gate of the same name in their own samples: renaming one group's leaves the other's
    app.run_tool("create_sample_group", &j(r#"{"name":"PA","samples":[1,3]}"#));
    app.run_tool("create_sample_group", &j(r#"{"name":"PB","samples":[0,2]}"#));
    let r = app.run_tool("create_gate", &j(r#"{"sample":1,"parent":[],"name":"Big","type":"interval","x_channel":"FSC-A","x_min":100000,"x_max":200000,"apply_to":"PA"}"#));
    assert!(!r.is_error, "{}", r.text);
    let r = app.run_tool("create_gate", &j(r#"{"sample":2,"parent":[],"name":"Big","type":"interval","x_channel":"FSC-A","x_min":120000,"x_max":200000,"apply_to":"PB"}"#));
    assert!(!r.is_error, "{}", r.text);
    app.run_tool("rename_population", &j(r#"{"sample":1,"population":["Big"],"new_name":"Large"}"#));
    assert!(app.session.tree(3).find(&["Large"]).is_some() && app.session.tree(0).find(&["Big"]).is_some() && app.session.tree(2).find(&["Big"]).is_some());
    app.run_tool("rename_population", &j(r#"{"sample":2,"population":["Big"],"new_name":"Huge"}"#));
    assert!(app.session.tree(0).find(&["Huge"]).is_some(), "group PB still owned its gate after PA's was applied and renamed");
    assert!(app.session.tree(1).find(&["Large"]).is_some() && app.session.tree(3).find(&["Large"]).is_some());

    // diagnostics show the voltages and name the same-panel sample recorded at others
    let r = app.run_tool("fcs_diagnostics", &j(r#"{"sample":1}"#));
    assert!(r.text.contains("different detector voltages") && r.text.contains("p2_120min.fcs (FSC 330 V (here 450)") && !r.text.contains("p2_FITC_control"), "{}", r.text);
}

#[test]
fn an_agent_finds_a_shifted_batch_normalises_it_and_the_normalisation_survives_a_saved_workspace() {
    // four run days, two samples each; on day D3 the CD3 signal reads twice as bright
    let mut app = App::new();
    let mut rng = Rng::new(11);
    let mut normal = move || {
        let (u, v) = (rng.next_f64().max(1e-12), rng.next_f64());
        (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
    };
    for day in 0..4 {
        for k in 0..2 {
            let gain = if day == 2 { 2.0 } else { 1.0 };
            let events: Vec<f32> = (0..4000).flat_map(|_| [(50_000.0 + 10_000.0 * normal()) as f32, (gain * (8.0 + 0.5 * normal()).exp()) as f32]).collect();
            app.session.add_sample(LoadedSample::synthetic(&format!("d{}_{k}.fcs", day + 1), &["FSC-A", "CD3-A"], vec![262_144.0; 2], events));
        }
    }
    let batches = r#""batches":{"D1":[0,1],"D2":[2,3],"D3":[4,5],"D4":[6,7]}"#;
    let c = app.run_tool("check_batches", &j(&format!(r#"{{{batches},"channels":["CD3-A"]}}"#)));
    assert!(!c.is_error, "{}", c.text);
    assert!(c.text.contains("batch D3 on CD3-A: median"), "the shifted day is flagged on its median: {}", c.text);
    assert!(!c.text.contains("batch D1 on") && !c.text.contains("batch D2 on") && !c.text.contains("batch D4 on"), "only D3 stands out: {}", c.text);
    assert!(c.text.contains("batch D3 on CD3-A: EMD"), "and on its distribution: {}", c.text);
    assert!(app.run_tool("check_batches", &j(r#"{"batches":{"D1":[0,1]},"channels":["CD3-A"]}"#)).is_error, "one batch cannot be compared");
    assert!(app.run_tool("check_batches", &j(r#"{"batches":{"D1":[0,1],"D2":[1,2]}}"#)).text.contains("in two batches"));

    let n = app.run_tool("normalize_batches", &j(&format!(r#"{{{batches},"channels":["CD3-A"]}}"#)));
    assert!(!n.is_error, "{}", n.text);
    assert!(n.text.contains("8 sample(s) now carry Norm- channels") && n.text.contains("% less") && n.text.contains("CytoNorm"), "{}", n.text);
    assert!(n.text.contains("Caution: learned from all files"), "the all-files design states its assumption: {}", n.text);
    let median_of = |app: &App, si: usize, ch: &str| {
        let s = app.session.sample(si);
        let c = s.channel_index(ch).unwrap();
        let d = s.channels.len();
        sf_core::stats::median(&(0..s.n_events).map(|r| s.events[r * d + c] as f64).collect::<Vec<_>>())
    };
    let (d1, d3) = (median_of(&app, 0, "Norm-CD3-A"), median_of(&app, 4, "Norm-CD3-A"));
    assert!((d3 / d1 - 1.0).abs() < 0.06, "after normalisation the days agree: {d1} vs {d3}");
    assert!((median_of(&app, 4, "CD3-A") / median_of(&app, 0, "CD3-A") - 2.0).abs() < 0.2, "the file's own values are untouched");

    // saved and reopened: the Norm- channels come back, so gates on them still work
    let doc = app.session.to_workspace_json();
    app.run_tool("normalize_batches", &j(r#"{"clear":true}"#));
    assert!(app.session.sample(4).channel_index("Norm-CD3-A").is_none());
    app.session.apply_workspace_json(&doc).unwrap();
    assert!((median_of(&app, 4, "Norm-CD3-A") - d3).abs() < 1e-3 * d3, "restored exactly");

    let t = app.run_tool("normalize_batches", &j(&format!(r#"{{{batches},"channels":["CD3-A"],"train_on":{{"D1":[0],"D2":[2],"D3":[4],"D4":[6]}},"goal":"D1"}}"#)));
    assert!(!t.is_error && t.text.contains("reference controls") && !t.text.contains("Caution"), "{}", t.text);
    assert!(app.run_tool("normalize_batches", &j(&format!(r#"{{{batches},"train_on":{{"D1":[0]}}}}"#))).text.contains("no control for batch"));

    // ComBat: the days agree, the file's own values stay, and a reopened workspace has the same values again
    for method in ["cluster_combat", "combat"] {
        let r = app.run_tool("normalize_batches", &j(&format!(r#"{{{batches},"channels":["CD3-A","FSC-A"],"method":"{method}"}}"#)));
        assert!(!r.is_error && r.text.contains("Johnson et al. 2007") && r.text.contains("no condition was given"), "{}", r.text);
        assert_eq!(r.text.contains("same mix of cells ("), method == "cluster_combat", "{}", r.text);
        let (d1, d3) = (median_of(&app, 0, "Norm-CD3-A"), median_of(&app, 4, "Norm-CD3-A"));
        assert!((d3 / d1 - 1.0).abs() < 0.08, "{method}: {d1} vs {d3}");
        let doc = app.session.to_workspace_json();
        app.run_tool("normalize_batches", &j(r#"{"clear":true}"#));
        app.session.apply_workspace_json(&doc).unwrap();
        assert_eq!(median_of(&app, 4, "Norm-CD3-A"), d3, "{method}: worked out again to the same values");
    }
    // a condition that is the batch cannot be protected from it
    let r = app.run_tool("normalize_batches", &j(&format!(r#"{{{batches},"channels":["CD3-A","FSC-A"],"method":"cluster_combat","condition":{{"a":[0,1,2,3],"b":[4,5,6,7]}}}}"#)));
    assert!(r.is_error && r.text.contains("cannot tell the batch from the biology"), "{}", r.text);
}

#[test]
fn an_agent_compares_a_composition_with_covariates_and_whole_composition_tests() {
    // three populations under All Events; in group B the first doubles at the others' expense
    let mut app = App::new();
    let mut rng = Rng::new(5);
    let shares = [[0.20, 0.30, 0.50], [0.40, 0.25, 0.35]];
    for s in 0..8 {
        let g = s / 4;
        let n = 10_000usize;
        let events: Vec<f32> = (0..n).map(|_| rng.next_f64() as f32).collect();
        app.session.add_sample(LoadedSample::synthetic(&format!("s{s}.fcs"), &["FSC-A"], vec![1.0], events));
        let jitter = 0.02 * (rng.next_f64() - 0.5);
        let a = ((shares[g][0] + jitter) * n as f64) as u32;
        let b = a + (shares[g][1] * n as f64) as u32;
        let parts = vec![("P1".to_string(), (0..a).collect()), ("P2".to_string(), (a..b).collect()), ("P3".to_string(), (b..n as u32).collect())];
        app.session.add_index_populations(s, GateTree::ROOT, parts).unwrap();
    }
    let groups = r#""groups":{"A":[0,1,2,3],"B":[4,5,6,7]}"#;
    let r = app.run_tool("compare_composition", &j(&format!(r#"{{{groups},"covariates":{{"age":{{"0":30,"1":41,"2":52,"3":38,"4":33,"5":47,"6":55,"7":40}}}}}}"#)));
    assert!(!r.is_error, "{}", r.text);
    assert!(r.text.contains("3 parts, 8 samples") && !r.text.contains("rest of parent"), "{}", r.text);
    let p1 = r.text.lines().find(|l| l.trim_start().starts_with("P1")).unwrap();
    let cols: Vec<&str> = p1.split_whitespace().collect();
    assert!((cols[1].parse::<f64>().unwrap() - 20.0).abs() < 1.5 && (cols[2].parse::<f64>().unwrap() - 40.0).abs() < 1.5, "{p1}");
    let q = |s: &str| s.parse::<f64>().unwrap_or(0.0);
    assert!(q(cols[4]) < 0.01 && q(cols[7]) < 0.01, "P1 changed, by CLR and by the model: {p1}");
    assert!(q(cols[5]) > 0.0 && cols[5].parse::<f64>().unwrap() > 0.0, "{p1}");
    assert!(r.text.contains("adjusted for age") && r.text.contains("PERMANOVA (Aitchison distance)") && r.text.contains("Dirichlet-multinomial") && r.text.contains("CODAK"), "{}", r.text);
    // only some of the parts: the rest of the parent becomes a part; and the errors say what is wrong
    let s = app.run_tool("compare_composition", &j(&format!(r#"{{{groups},"populations":[["P1"],["P2"]]}}"#)));
    assert!(s.text.contains("(rest of parent)"), "{}", s.text);
    assert!(app.run_tool("compare_composition", &j(&format!(r#"{{{groups},"covariates":{{"age":{{"0":30}}}}}}"#))).text.contains("no value for sample 1"));
    assert!(app.run_tool("compare_composition", &j(&format!(r#"{{{groups},"populations":[["P1"]]}}"#))).is_error);
    assert!(app.run_tool("compare_composition", &j(&format!(r#"{{{groups},"model":"magic"}}"#))).is_error);
}

#[test]
fn an_agent_finds_the_sample_that_stands_apart_by_optimal_transport() {
    // six samples alike on CD3 / CD4; sample 4 has a CD4 population shifted up
    let mut app = App::new();
    let mut rng = Rng::new(21);
    for s in 0..6 {
        let shift = if s == 4 { 8.0 } else { 1.0 };
        let events: Vec<f32> = (0..3000).flat_map(|_| {
            let (a, b) = (rng.next_f64(), rng.next_f64());
            [(500.0 + 3000.0 * a) as f32, (shift * (300.0 + 2000.0 * b)) as f32]
        }).collect();
        app.session.add_sample(LoadedSample::synthetic(&format!("p{s}.fcs"), &["CD3-A", "CD4-A"], vec![262_144.0; 2], events));
    }
    let r = app.run_tool("compare_samples", &j(r#"{"markers":["CD3-A","CD4-A"],"groups":{"A":[0,1,2],"B":[3,4,5]}}"#));
    assert!(!r.is_error, "{}", r.text);
    let first = r.text.lines().skip_while(|l| !l.starts_with("Median distance")).nth(1).unwrap();
    assert!(first.contains("sample 4") && first.contains("stands apart"), "{}", r.text);
    assert!(r.text.contains("Sample 4 differs from the others most on: CD4-A"), "{}", r.text);
    assert!(r.text.contains("PERMANOVA on these distances") && r.text.contains("sliced Wasserstein-2"), "{}", r.text);
    let again = app.run_tool("compare_samples", &j(r#"{"markers":["CD3-A","CD4-A"],"groups":{"A":[0,1,2],"B":[3,4,5]}}"#));
    assert_eq!(r.text, again.text, "seeded: the same call gives the same answer");
    let s = app.run_tool("compare_samples", &j(r#"{"markers":["CD3-A","CD4-A"],"method":"sinkhorn","events_per_sample":200}"#));
    assert!(!s.is_error && s.text.contains("Sinkhorn divergence") && s.text.lines().skip_while(|l| !l.starts_with("Median distance")).nth(1).unwrap().contains("sample 4"), "{}", s.text);
    assert!(app.run_tool("compare_samples", &j(r#"{"samples":[0]}"#)).is_error);
    assert!(app.run_tool("compare_samples", &j(r#"{"method":"magic"}"#)).is_error);
    // linear optimal transport: one map per sample from a shared reference finds the same outlier
    let l = app.run_tool("compare_samples", &j(r#"{"markers":["CD3-A","CD4-A"],"method":"lot","events_per_sample":400}"#));
    assert!(!l.is_error && l.text.contains("linear optimal transport (LOT") && l.text.lines().skip_while(|l| !l.starts_with("Median distance")).nth(1).unwrap().contains("sample 4"), "{}", l.text);
    // and with groups it says where they differ: group B reads brighter on CD4 only
    let mut app = App::new();
    let mut rng = Rng::new(22);
    for s in 0..6 {
        let gain = if s >= 3 { 3.0 } else { 1.0 };
        let events: Vec<f32> = (0..2000).flat_map(|_| {
            let (a, b) = (rng.next_f64(), rng.next_f64());
            [(500.0 + 3000.0 * a) as f32, (gain * (300.0 + 2000.0 * b)) as f32]
        }).collect();
        app.session.add_sample(LoadedSample::synthetic(&format!("g{s}.fcs"), &["CD3-A", "CD4-A"], vec![262_144.0; 2], events));
    }
    let g = app.run_tool("compare_samples", &j(r#"{"markers":["CD3-A","CD4-A"],"method":"lot","events_per_sample":400,"groups":{"A":[0,1,2],"B":[3,4,5]}}"#));
    let line = g.text.lines().find(|l| l.starts_with("Where B differs from A")).unwrap_or_else(|| panic!("{}", g.text));
    let share: f64 = line.split("carried by CD4-A ").nth(1).unwrap().split('%').next().unwrap().parse().unwrap();
    assert!(share > 90.0 && line.contains("moves by +"), "{line}");
}

#[test]
fn densmap_pacmap_and_localmap_maps_run_report_their_quality_and_say_what_they_cannot_do() {
    let ctx = egui::Context::default();
    let mut app = marker_app();
    app.set_module(Module::DimReduction);
    settle(&mut app, &ctx);
    for (method, label) in [("phate", "PHATE"), ("densmap", "densMAP"), ("pacmap", "PaCMAP"), ("localmap", "LocalMAP")] {
        let r = app.run_tool("run_dim_reduction", &j(&format!(r#"{{"method":"{method}","events_per_sample":300}}"#)));
        assert!(!r.is_error && r.text.contains(label), "{}", r.text);
        wait_for(&mut app, &ctx, "the map", |a| a.disc.emb.is_some() && !a.disc.is_busy());
        let e = app.disc.emb.as_ref().unwrap();
        assert_eq!(e.input.request.method.label(), label, "the map is what was asked for");
        let q = e.quality.as_ref().expect("every map is assessed");
        assert!(q.trustworthiness > 0.85, "{label}: trustworthiness {}", q.trustworthiness);
        let status = app.run_tool("job_status", &j("{}"));
        assert!(status.text.contains(label), "{}", status.text);
    }
    // PaCMAP has no affinities: a cross-entropy comparison says so instead of computing something else
    let e = app.disc.emb.clone().unwrap();
    let err = crate::map_compare::point_cross_entropy(&e).unwrap_err();
    assert!(err.contains("LocalMAP") && err.contains("UMAP or t-SNE"), "{err}");
    assert!(app.run_tool("run_dim_reduction", &j(r#"{"method":"isomap"}"#)).text.contains("densmap, pacmap"));
}

#[test]
fn an_agent_finds_a_marker_that_shifts_inside_one_cluster_between_groups() {
    // six samples, two clusters on CD3/CD4; pSTAT5 (not clustered on) is higher in the treated group, in the CD3+
    // cluster only; CD4 does not differ
    let mut app = App::new();
    let age = [30.0, 44.0, 52.0, 35.0, 47.0, 58.0];
    for s in 0..6 {
        let treated = s >= 3;
        let mut rng = Rng::new(70 + s as u64);
        // sample-to-sample biological variation of pSTAT5, per cluster (+-10%)
        let bio = [0.9 + 0.2 * rng.next_f64(), 0.9 + 0.2 * rng.next_f64()];
        let events: Vec<f32> = (0..1500)
            .flat_map(|i| {
                let hi = i % 3 == 0;
                let (cd3, cd4) = if hi { (8000.0, 6000.0) } else { (300.0, 200.0) };
                // every channel of a sample a little brighter with age (the covariate explains it)
                let base = (if hi && treated { 3000.0 } else { 800.0 }) * (1.0 + 0.01 * (age[s] - 45.0)) * bio[hi as usize];
                let j = |r: &mut Rng| 0.8 + 0.4 * r.next_f64();
                [(cd3 * j(&mut rng)) as f32, (cd4 * j(&mut rng)) as f32, (base * j(&mut rng)) as f32]
            })
            .collect();
        app.session.add_sample(LoadedSample::synthetic(&format!("s{s}.fcs"), &["CD3-A", "CD4-A", "pSTAT5-A"], vec![262_144.0; 3], events));
    }
    app.set_headless();
    let run = |app: &mut App, name: &str, input: &str| {
        let out = app.run_tool(name, &j(input));
        assert!(!out.is_error, "{name}: {}", out.text);
        out
    };
    let no = app.run_tool("differential_state", &j(r#"{"groups":{"C":[0,1,2],"T":[3,4,5]}}"#));
    assert!(no.is_error && no.text.contains("no clusters yet"), "{}", no.text);
    run(&mut app, "run_clustering", r#"{"method":"kmeans","k":2,"seed":1,"markers":["CD3-A","CD4-A"],"events_per_sample":1500}"#);
    run(&mut app, "wait_for_job", "{}");
    let r = run(&mut app, "differential_state", r#"{"groups":{"C":[0,1,2],"T":[3,4,5]},"markers":["pSTAT5-A","CD4-A"],"covariates":{"age":{"0":30,"1":44,"2":52,"3":35,"4":47,"5":58}}}"#);
    let rows: Vec<&str> = r.text.lines().filter(|l| l.starts_with("  ") && (l.contains(" pSTAT5-A ") || l.contains(" CD4-A "))).collect();
    assert_eq!(rows.len(), 4, "{}", r.text);
    // the one hit: pSTAT5 in one cluster, up in T, listed first
    assert!(r.text.contains("1 row(s) with q < 0.05") && rows[0].contains("pSTAT5-A") && rows[0].trim_end().ends_with('*') && rows[0].contains(" +"), "{}", r.text);
    assert!(r.text.contains("adjusted for age") && r.text.contains("moderated t"), "{}", r.text);
    // CD4 was clustered on: the caveat is there
    assert!(r.text.contains("partly defines them"), "{}", r.text);
    let bad = app.run_tool("differential_state", &j(r#"{"groups":{"C":[0,1],"T":[2,3],"U":[4,5]}}"#));
    assert!(bad.is_error && bad.text.contains("exactly two"), "{}", bad.text);
}

#[test]
fn an_agent_fits_a_dose_response_from_the_wells_and_reads_the_ec50() {
    // a plate: 10 doses x 2 rows (wells A1-A10, B1-B10) whose CD69 median follows a 4PL with EC50 1 and slope 1.2,
    // plus two stimulated (C1, C2) and two unstimulated (C3, C4) control wells
    let curve = |x: f64| 100.0 + 900.0 / (1.0 + (x / 1.0).powf(-1.2));
    let doses = [0.0, 0.01, 0.03, 0.1, 0.3, 1.0, 3.0, 10.0, 30.0, 100.0];
    let mut app = App::new();
    let add = |app: &mut App, well: &str, level: f64, seed: u64| {
        let mut rng = Rng::new(seed);
        let ev: Vec<f32> = (0..2000).flat_map(|_| [50_000.0f32, (level * (0.9 + 0.2 * rng.next_f64()) * (1.0 + 0.02 * (rng.next_f64() - 0.5))) as f32]).collect();
        let mut smp = LoadedSample::synthetic(&format!("{well}.fcs"), &["FSC-A", "CD69-A"], vec![262_144.0; 2], ev);
        smp.keywords.insert("$WELLID".into(), well.into());
        app.session.add_sample(smp);
    };
    let mut seed = 400;
    for row in ["A", "B"] {
        for (k, &x) in doses.iter().enumerate() {
            seed += 1;
            add(&mut app, &format!("{row}{}", k + 1), curve(x), seed);
        }
    }
    for (k, level) in [1000.0, 1000.0, 100.0, 100.0].iter().enumerate() {
        add(&mut app, &format!("C{}", k + 1), *level, 900 + k as u64);
    }
    let wells: Vec<String> = ["A", "B"].iter().flat_map(|r| doses.iter().enumerate().map(move |(k, x)| format!(r#""{r}{}":{x}"#, k + 1))).collect();
    let q = format!(r#"{{"metric":"median","channel":"CD69-A","doses_by_well":{{{}}},"positive_controls":[20,21],"negative_controls":[22,23]}}"#, wells.join(","));
    let r = app.run_tool("fit_dose_response", &j(&q));
    assert!(!r.is_error, "{}", r.text);
    let ec50: f64 = r.text.split("EC50 (dose giving the response half-way between the plateaus) ").nth(1).unwrap().split(' ').next().unwrap().parse().unwrap();
    assert!((ec50 - 1.0).abs() < 0.08, "{}", r.text);
    assert!(r.text.contains("20 sample(s)") && r.text.contains("Z' factor") && r.text.contains("excellent"), "{}", r.text);
    assert!(!r.text.contains("Left out"), "{}", r.text);
    // no dose source is an error that names the three ways
    let e = app.run_tool("fit_dose_response", &j(r#"{"metric":"median","channel":"CD69-A"}"#));
    assert!(e.is_error && e.text.contains("doses_by_well"), "{}", e.text);
}

#[test]
fn an_agent_finds_where_cells_became_more_or_less_abundant_without_clusters() {
    // three populations; in the treated samples CD3+ CD4+ grows (30% -> 50%) at the cost of CD3+ CD4- (30% -> 10%);
    // CD3- stays at 40%
    let mut app = App::new();
    for s in 0..6 {
        let treated = s >= 3;
        let mut rng = Rng::new(500 + s as u64);
        let wobble = 0.03 * (rng.next_f64() - 0.5);
        let (a, b) = if treated { (0.5 + wobble, 0.1 - wobble) } else { (0.3 + wobble, 0.3 - wobble) };
        let events: Vec<f32> = (0..1500)
            .flat_map(|_| {
                let u = rng.next_f64();
                let (cd3, cd4) = if u < a { (6000.0, 5000.0) } else if u < a + b { (6000.0, 150.0) } else { (150.0, 150.0) };
                let j = |r: &mut Rng| 0.75 + 0.5 * r.next_f64();
                [(cd3 * j(&mut rng)) as f32, (cd4 * j(&mut rng)) as f32]
            })
            .collect();
        app.session.add_sample(LoadedSample::synthetic(&format!("h{s}.fcs"), &["CD3-A", "CD4-A"], vec![262_144.0; 2], events));
    }
    app.set_headless();
    let run = |app: &mut App, name: &str, input: &str| {
        let out = app.run_tool(name, &j(input));
        assert!(!out.is_error, "{name}: {}", out.text);
        out
    };
    run(&mut app, "run_clustering", r#"{"method":"kmeans","k":3,"seed":2,"markers":["CD3-A","CD4-A"],"events_per_sample":1500}"#);
    run(&mut app, "wait_for_job", "{}");
    let r = run(&mut app, "compare_hyperspheres", r#"{"groups":{"C":[0,1,2],"T":[3,4,5]},"hyperspheres":300}"#);
    let head = r.text.lines().find(|l| l.contains("with spatial FDR < 0.1")).unwrap();
    let up: usize = head.split(": ").nth(1).unwrap().split(' ').next().unwrap().parse().unwrap();
    let down: usize = head.split(", ").nth(1).unwrap().split(' ').next().unwrap().parse().unwrap();
    assert!(up > 10 && down > 10, "{head}");
    // the CD3- cluster did not change: none (or almost none) of its hyperspheres
    let by: Vec<&str> = r.text.lines().filter(|l| l.starts_with("  ") && l.contains(" / ")).collect();
    assert_eq!(by.len(), 3, "{}", r.text);
    assert!(by.iter().any(|l| { let v: Vec<usize> = l.split(": ").nth(1).unwrap().split(" / ").map(|t| t.trim().split(' ').next().unwrap().parse().unwrap()).collect(); v[1] + v[2] <= v[0] / 10 }), "{by:?}");
    let e = app.run_tool("compare_hyperspheres", &j(r#"{"groups":{"C":[0,1,2],"T":[3,4,5]},"model":"magic"}"#));
    assert!(e.is_error, "{}", e.text);
}

#[test]
fn an_agent_tests_clusters_with_a_random_effect_per_donor() {
    // four donors, each with a control and a treated sample; donors differ a lot in their CD3+ share (20-40%), and
    // treatment raises it by about a quarter within every donor: only the paired (subject) model sees that clearly
    let base = [0.20, 0.35, 0.25, 0.40];
    let mut app = App::new();
    for s in 0..8 {
        let (donor, treated) = (s / 2, s % 2 == 1);
        let share = base[donor] * if treated { 1.25 } else { 1.0 };
        let mut rng = Rng::new(800 + s as u64);
        let events: Vec<f32> = (0..2000)
            .flat_map(|i| {
                let hi = (i as f64 + 0.5) / 2000.0 < share;
                let j = 0.8 + 0.4 * rng.next_f64();
                [(if hi { 6000.0 } else { 150.0 } * j) as f32, (300.0 * (0.8 + 0.4 * rng.next_f64())) as f32]
            })
            .collect();
        app.session.add_sample(LoadedSample::synthetic(&format!("d{donor}{}.fcs", if treated { "t" } else { "c" }), &["CD3-A", "CD4-A"], vec![262_144.0; 2], events));
    }
    app.set_headless();
    let r = app.run_tool("run_clustering", &j(r#"{"method":"kmeans","k":2,"seed":4,"markers":["CD3-A","CD4-A"],"events_per_sample":2000}"#));
    assert!(!r.is_error, "{}", r.text);
    app.run_tool("wait_for_job", &j("{}"));
    let groups = r#""groups":{"C":[0,2,4,6],"T":[1,3,5,7]}"#;
    let paired = app.run_tool("compare_clusters_mixed", &j(&format!(r#"{{{groups},"subjects":{{"0":"a","1":"a","2":"b","3":"b","4":"c","5":"c","6":"d","7":"d"}}}}"#)));
    let unpaired = app.run_tool("compare_clusters_mixed", &j(&format!("{{{groups}}}")));
    assert!(!paired.is_error && !unpaired.is_error, "{}
{}", paired.text, unpaired.text);
    let p_of = |t: &str| -> f64 { t.lines().filter(|l| l.starts_with("  ") && !l.contains("95% CI")).map(|l| l.split_whitespace().rev().nth(if l.trim_end().ends_with('*') { 2 } else { 1 }).unwrap().parse::<f64>().unwrap()).fold(1.0, f64::min) };
    let (pp, pu) = (p_of(&paired.text), p_of(&unpaired.text));
    assert!(pp < 1e-3 && pp < pu / 10.0, "paired {pp} vs unpaired {pu}
{}
{}", paired.text, unpaired.text);
    assert!(paired.text.contains("(1 | subject)") && paired.text.contains("4 random-effect unit(s)") && paired.text.contains("q < 0.05"), "{}", paired.text);
    // the odds ratio of the CD3+ cluster is about 1.3 (a share 1.25x higher)
    assert!(paired.text.lines().any(|l| l.starts_with("  ") && l.split_whitespace().nth(4).and_then(|v| v.parse::<f64>().ok()).is_some_and(|or| (or - 1.32).abs() < 0.12 || (1.0 / or - 1.32).abs() < 0.12)), "{}", paired.text);
}

#[test]
fn an_agent_reads_a_titration_and_picks_the_saturating_concentration() {
    // 7 concentrations; positives (30%) brighten as 4000 c / (0.1 + c) above a negative body at 200; at the top
    // concentration the negatives brighten too (non-specific binding)
    let conc = [0.0625, 0.125, 0.25, 0.5, 1.0, 2.0, 4.0];
    let mut app = App::new();
    for (s, &c) in conc.iter().enumerate() {
        let mut rng = Rng::new(60 + s as u64);
        let neg_level = if s == 6 { 500.0 } else { 200.0 };
        let pos_level = neg_level + 4000.0 * c / (0.1 + c);
        let ev: Vec<f32> = (0..3000)
            .flat_map(|i| {
                let z = sf_core::distrib::norm_ppf((rng.next_f64() * 0.998) + 0.001);
                let v = if i % 10 < 3 { pos_level * (1.0 + 0.15 * z) } else { neg_level + 40.0 * z };
                [50_000.0f32, v as f32]
            })
            .collect();
        app.session.add_sample(LoadedSample::synthetic(&format!("t{s}.fcs"), &["FSC-A", "CD4-A"], vec![262_144.0; 2], ev));
    }
    let cs: Vec<String> = conc.iter().enumerate().map(|(i, c)| format!(r#""{i}":{c}"#)).collect();
    let r = app.run_tool("analyze_titration", &j(&format!(r#"{{"channel":"CD4-A","concentrations":{{{}}}}}"#, cs.join(","))));
    assert!(!r.is_error, "{}", r.text);
    assert!(r.text.contains("Saturation fit") && r.text.contains("Recommendation:"), "{}", r.text);
    assert_eq!(r.text.matches("negatives brighter").count(), 1, "{}", r.text);
    // SI rises then saturates: the recommendation is one of the upper middle concentrations, not the top one
    let rec: f64 = r.text.split("Recommendation: ").nth(1).unwrap().split(' ').next().unwrap().parse().unwrap();
    assert!((0.5..=2.0).contains(&rec), "{}", r.text);
    assert!(app.run_tool("analyze_titration", &j(r#"{"channel":"CD4-A"}"#)).is_error);
}

#[test]
fn an_agent_counts_cells_per_microlitre_from_beads_or_the_acquired_volume() {
    // 3000 cells and 1000 beads; 50000 beads per tube in 50 uL of blood: 2% of the tube acquired = 1 uL -> 3000 cells/uL
    let mut app = App::new();
    let ev = |cells: usize, beads: usize| -> Vec<f32> { (0..cells).flat_map(|i| [50_000.0f32 + (i % 7) as f32, 300.0]).chain((0..beads).flat_map(|i| [5_000.0f32 + (i % 5) as f32, 200_000.0])).collect() };
    app.session.add_sample(LoadedSample::synthetic("bead.fcs", &["FSC-A", "Bead-A"], vec![262_144.0; 2], ev(3000, 1000)));
    let mut vol = LoadedSample::synthetic("vol.fcs", &["FSC-A", "Bead-A"], vec![262_144.0; 2], ev(3000, 0));
    vol.keywords.insert("$VOL".into(), "2000".into()); // nL
    app.session.add_sample(vol);
    for si in 0..2 {
        let gate = |name: &str, lo: f64, hi: f64| format!(r#"{{"sample":{si},"parent":[],"name":"{name}","type":"interval","x_channel":"FSC-A","x_min":{lo},"x_max":{hi}}}"#);
        assert!(!app.run_tool("create_gate", &j(&gate("Cells", 30_000.0, 80_000.0))).is_error);
        assert!(!app.run_tool("create_gate", &j(&gate("Beads", 1_000.0, 10_000.0))).is_error);
    }
    let r = app.run_tool("absolute_counts", &j(r#"{"samples":[0],"populations":[["Cells"]],"beads":["Beads"],"beads_per_test":50000,"sample_volume_ul":50}"#));
    assert!(!r.is_error, "{}", r.text);
    assert!(r.text.contains("3000.0 cells/uL") && r.text.contains("1000 bead events"), "{}", r.text);
    // CV = sqrt(1/3000 + 1/1000) = 3.7%
    assert!(r.text.contains("CV 3.7%"), "{}", r.text);
    // 2000 nL acquired: 1500 cells/uL; a dilution of 2 doubles it
    let v = app.run_tool("absolute_counts", &j(r#"{"samples":[1],"populations":[["Cells"]],"dilution":2}"#));
    assert!(!v.is_error && v.text.contains("2.00 uL acquired") && v.text.contains("3000.0 cells/uL"), "{}", v.text);
    // a bead gate with no events gives no count, and beads without their number are refused
    let none = app.run_tool("absolute_counts", &j(r#"{"samples":[1],"populations":[["Cells"]],"beads":["Beads"],"beads_per_test":50000,"sample_volume_ul":50}"#));
    assert!(none.is_error && none.text.contains("no events in the bead gate"), "{}", none.text);
    assert!(app.run_tool("absolute_counts", &j(r#"{"populations":[["Cells"]],"beads":["Beads"]}"#)).is_error);
}

#[test]
fn an_agent_names_samples_and_writes_population_paths_as_text() {
    let mut app = App::new();
    let ev = |n: usize| -> Vec<f32> { (0..n).flat_map(|i| [if i % 2 == 0 { 50_000.0f32 } else { 5_000.0 }, if i % 4 < 2 { 9_000.0 } else { 100.0 }]).collect() };
    for name in ["donor1_ctrl.fcs", "donor1_stim.fcs", "donor2_stim.fcs"] {
        app.session.add_sample(LoadedSample::synthetic(name, &["FSC-A", "CD3-A"], vec![262_144.0; 2], ev(400)));
    }
    // a sample by name, a parent path as text, a population name containing '/'
    let g = app.run_tool("create_gate", &j(r#"{"sample":"donor1_stim","parent":"All Events","name":"Cells","type":"interval","x_channel":"FSC-A","x_min":30000,"x_max":80000}"#));
    assert!(!g.is_error, "{}", g.text);
    assert!(app.session.tree(1).find(&["Cells"]).is_some() && app.session.tree(0).find(&["Cells"]).is_none());
    let g = app.run_tool("create_gate", &j(r#"{"sample":1,"parent":"Cells","name":"CD3+/hi","type":"interval","x_channel":"CD3-A","x_min":1000,"x_max":200000}"#));
    assert!(!g.is_error, "{}", g.text);
    let r = app.run_tool("population_stats", &j(r#"{"samples":["donor1_stim.fcs"],"populations":["All Events > Cells > CD3+/hi", "Cells/CD3+/hi"],"metrics":["count"]}"#));
    assert!(!r.is_error, "{}", r.text);
    assert_eq!(r.text.matches("CD3+/hi").count() >= 2, true, "{}", r.text);
    assert!(r.text.contains("100"), "{}", r.text);
    // an ambiguous name says which samples it could be; an unknown one lists them
    let amb = app.run_tool("population_stats", &j(r#"{"samples":["stim"],"populations":[["Cells"]],"metrics":["count"]}"#));
    assert!(amb.is_error && amb.text.contains("matches 2 samples") && amb.text.contains("2 donor2_stim.fcs"), "{}", amb.text);
    let unk = app.run_tool("population_stats", &j(r#"{"samples":["donor9"],"populations":[["Cells"]],"metrics":["count"]}"#));
    assert!(unk.is_error && unk.text.contains("no sample named"), "{}", unk.text);
}

#[test]
fn an_agent_makes_a_ratio_channel_that_follows_compensation_and_the_workspace() {
    // true CD4 (PE) and CD8 (FITC); PE spills 20% into FITC
    let truth = [(1000.0, 100.0), (1000.0, 500.0), (100.0, 100.0), (200.0, 1000.0)];
    let ev: Vec<f32> = truth.iter().flat_map(|&(a, b)| [50_000.0f32, a as f32, (b + 0.2 * a) as f32]).collect();
    let mut s = LoadedSample::synthetic("t.fcs", &["FSC-A", "PE-A", "FITC-A"], vec![262_144.0; 3], ev);
    s.labels = vec![String::new(), "CD4".into(), "CD8".into()];
    let mut app = App::new();
    app.session.add_sample(s);
    let r = app.run_tool("create_formula_channel", &j(r#"{"name":"CD4/CD8","expression":"[CD4] / [CD8]"}"#));
    assert!(!r.is_error && r.text.contains("Made Fx-CD4/CD8"), "{}", r.text);
    let col = |app: &App| -> Vec<f32> { let s = app.session.sample(0); let c = s.channel_index("Fx-CD4/CD8").unwrap(); s.events.chunks_exact(s.channels.len()).map(|r| r[c]).collect() };
    assert!((col(&app)[0] - 1000.0 / 300.0).abs() < 1e-3, "uncompensated: PE-A / FITC-A");
    // compensation: the marker now means the Comp- channel, and the ratio is the true one
    let info = crate::sample::CompInfo { detectors: vec!["PE-A".into(), "FITC-A".into()], spill: vec![1.0, 0.2, 0.0, 1.0], source: "test".into() };
    app.session.set_compensation(0, &info, sf_core::compensation::Mode::Standard).unwrap();
    let v = col(&app);
    for (k, &(a, b)) in truth.iter().enumerate() {
        assert!((v[k] as f64 - a / b).abs() < 1e-3, "event {k}: {} vs {}", v[k], a / b);
    }
    // a gate on it, by marker-free channel name
    let g = app.run_tool("create_gate", &j(r#"{"parent":[],"name":"CD4 high","type":"interval","x_channel":"Fx-CD4/CD8","x_min":1.5,"x_max":100}"#));
    assert!(!g.is_error, "{}", g.text);
    assert_eq!(app.session.count(0, app.session.tree(0).find(&["CD4 high"]).unwrap()), 2);
    // saved and restored with the workspace
    let doc = app.session.to_workspace_json();
    app.session.set_formulas(vec![]);
    assert!(app.session.sample(0).channel_index("Fx-CD4/CD8").is_none());
    app.session.apply_workspace_json(&doc).unwrap();
    assert_eq!(app.session.formulas.len(), 1);
    assert_eq!(app.session.count(0, app.session.tree(0).find(&["CD4 high"]).unwrap()), 2);
    // a formula reading a channel no sample has is refused and nothing is kept; remove takes it away
    let bad = app.run_tool("create_formula_channel", &j(r#"{"name":"x","expression":"[CD99] * 2"}"#));
    assert!(bad.is_error && bad.text.contains("CD99") && app.session.formulas.len() == 1, "{}", bad.text);
    assert!(app.run_tool("create_formula_channel", &j(r#"{"name":"y","expression":"log([CD4])"}"#)).text.contains("log10 or ln"));
    let rm = app.run_tool("create_formula_channel", &j(r#"{"name":"Fx-CD4/CD8","remove":true}"#));
    assert!(!rm.is_error && app.session.formulas.is_empty() && app.session.sample(0).channel_index("Fx-CD4/CD8").is_none(), "{}", rm.text);
}

#[test]
fn an_agent_reads_a_calcium_flux_response_per_sample() {
    // 60 s baseline, a 30 s pause to add the stimulus, then 180 s; the stimulated tube rises 5-fold
    let mut app = App::new();
    for (name, amp) in [("stim.fcs", 400.0), ("unstim.fcs", 0.0)] {
        let mut ev = Vec::new();
        for i in 0..1000 {
            ev.extend([i as f32 * 0.06, 100.0 + ((i * 37) % 21) as f32 - 10.0]);
        }
        for i in 0..2000 {
            let t = i as f64 * 0.09;
            let rise = (1.0 - (-t / 10.0).exp()) * (-t / 200.0).exp();
            ev.extend([(90.0 + t) as f32, (100.0 + ((i * 37) % 21) as f64 - 10.0 + amp * rise) as f32]);
        }
        app.session.add_sample(LoadedSample::synthetic(name, &["Time", "Fluo4-A"], vec![262_144.0; 2], ev));
    }
    let r = app.run_tool("run_kinetics", &j(r#"{"channel":"Fluo4-A","bins":60}"#));
    assert!(!r.is_error, "{}", r.text);
    let row = |name: &str| r.text.lines().find(|l| l.contains(name) && l.contains("pause")).unwrap_or_else(|| panic!("{}", r.text)).split('\t').map(str::to_string).collect::<Vec<_>>();
    let (st, un) = (row("stim.fcs"), row("unstim.fcs"));
    assert!(st[1].starts_with("90.00 (pause 30.1)"), "{st:?}");
    let fold = |r: &[String]| r[4].parse::<f64>().unwrap();
    assert!(fold(&st) > 4.0 && fold(&un) < 1.3, "{st:?} {un:?}");
    assert!(st[8].parse::<f64>().unwrap() > 90.0 && un[8].parse::<f64>().unwrap() < 15.0, "{st:?} {un:?}");
    // a stimulus time given by hand
    let g = app.run_tool("run_kinetics", &j(r#"{"channel":"Fluo4-A","stimulus_time":95}"#));
    assert!(g.text.contains("95.00 (given)"), "{}", g.text);
}

#[test]
fn an_exported_workbook_says_what_each_number_is_and_which_file_it_came_from() {
    let dir = std::env::temp_dir().join(format!("sf-wb-{}", crate::assist::bridge::new_token()));
    std::fs::create_dir_all(&dir).unwrap();
    // the sample's "file": any bytes, so its SHA-256 is known
    let src = dir.join("data.fcs");
    std::fs::write(&src, b"not really an FCS file").unwrap();
    let ev: Vec<f32> = (0..1000).flat_map(|i| [(i % 100) as f32 * 1000.0, (i % 7) as f32]).collect();
    let mut s = LoadedSample::synthetic("data.fcs", &["FSC-A", "SSC-A"], vec![262_144.0; 2], ev);
    s.path = Some(src.clone());
    let mut app = App::new();
    app.session.add_sample(s);
    assert!(!app.run_tool("create_gate", &j(r#"{"parent":[],"name":"Big","type":"interval","x_channel":"FSC-A","x_min":50000,"x_max":1000000}"#)).is_error);
    let out = dir.join("stats.xlsx");
    let r = app.run_tool("export_statistics", &j(&format!(r#"{{"path":{},"populations":[["Big"]],"metrics":["count","geomean","p90"],"channels":["FSC-A"]}}"#, Json::Str(out.display().to_string()).write())));
    assert!(!r.is_error && r.text.contains("Definitions"), "{}", r.text);
    let bytes = std::fs::read(&out).unwrap();
    // stored (uncompressed) zip: the parts can be found as text
    let text = String::from_utf8_lossy(&bytes);
    for sheet in ["Statistics", "Definitions", "Samples", "Hierarchy", "About"] {
        assert!(text.contains(&format!("<sheet name=\"{sheet}\"")), "{sheet}");
    }
    for i in 1..=5 {
        assert!(text.contains(&format!("xl/worksheets/sheet{i}.xml")));
    }
    let hash = crate::assist::crypto::hex(&crate::assist::crypto::sha256(b"not really an FCS file"));
    assert!(text.contains(&hash), "the file's SHA-256 is in the Samples sheet");
    assert!(text.contains("values &lt;= 0 are left out") && text.contains("type-7"), "definitions of geomean and percentiles");
    assert!(text.contains(">Big<") && text.contains(">interval<") && text.contains("StreamFLOW "), "hierarchy and about");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_agent_checks_whether_a_difference_survives_small_changes_to_the_gates() {
    // 5 control and 5 treated samples, 2000 events. On A the treated have twice the positives, far from the gate edge:
    // robust. On B both groups have 30% bright positives; the treated also have 20% sitting just inside the gate's
    // lower edge (1070) where the controls have them just outside (935): significant as drawn, gone when the gate
    // moves 2% of the parent's spread on its logicle axis (about 9% in data units) either way, kept at 1% (4.6%).
    let mut app = App::new();
    for s in 0..10 {
        let treated = s >= 5;
        let mut rng = Rng::new(900 + s as u64);
        let wobble = 0.02 * (s % 5) as f64 - 0.04;
        let (pa, pb) = (if treated { 0.40 } else { 0.20 } + wobble, 0.30 + wobble);
        let ev: Vec<f32> = (0..2000)
            .flat_map(|i| {
                let u = (i as f64 + 0.5) / 2000.0;
                let jit = 1.0 + 0.01 * (rng.next_f64() - 0.5);
                let a = if u < pa { 10_000.0 } else { 100.0 };
                let b = if u < pb { 10_000.0 } else if u < pb + 0.20 { if treated { 1070.0 } else { 935.0 } } else { 100.0 };
                [(a * jit) as f32, (b * jit) as f32]
            })
            .collect();
        app.session.add_sample(LoadedSample::synthetic(&format!("s{s}.fcs"), &["A-A", "B-A"], vec![262_144.0; 2], ev));
        for (name, ch) in [("A+", "A-A"), ("B+", "B-A")] {
            let g = app.run_tool("create_gate", &j(&format!(r#"{{"sample":{s},"parent":[],"name":"{name}","type":"interval","x_channel":"{ch}","x_min":1000,"x_max":100000}}"#)));
            assert!(!g.is_error, "{}", g.text);
        }
    }
    let groups = r#""groups":{"Control":[0,1,2,3,4],"Treated":[5,6,7,8,9]}"#;
    let a = app.run_tool("check_robustness", &j(&format!(r#"{{"population":["A+"],"metric":"pct_parent",{groups}}}"#)));
    assert!(!a.is_error, "{}", a.text);
    assert!(a.text.contains("ROBUST: 10 of 10") && a.text.contains("significant at 0.05") && a.text.contains("higher in Treated"), "{}", a.text);
    let b = app.run_tool("check_robustness", &j(&format!(r#"{{"population":["B+"],"metric":"pct_parent",{groups}}}"#)));
    assert!(!b.is_error, "{}", b.text);
    assert!(b.text.contains("FRAGILE: 6 of 10") && b.text.contains("B+ wider 2%") && b.text.contains("B+ narrower 2%"), "{}", b.text);
    assert!(!b.text.contains("B+ wider 1%;"), "a 1% move keeps the result: {}", b.text);
    // an intensity adds the median / geometric-mean choice
    let m = app.run_tool("check_robustness", &j(&format!(r#"{{"population":["A+"],"metric":"median","channel":"A-A",{groups}}}"#)));
    assert!(!m.is_error && m.text.contains("median and geometric mean"), "{}", m.text);
    assert!(app.run_tool("check_robustness", &j(r#"{"population":["A+"],"metric":"pct_parent","groups":{"X":[0,1]}}"#)).is_error);
}

#[test]
fn an_agent_gates_a_population_from_the_shape_of_the_data() {
    // scatter: lymphocytes (2/3) and monocytes (1/3) as two clouds; CD3 on a logicle axis: 40% bright, 60% dim
    let mut app = App::new();
    let mut rng = Rng::new(31);
    let mut g = move || {
        let (u, v) = (rng.next_f64().max(1e-300), rng.next_f64());
        (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
    };
    let mut lymph = vec![];
    let ev: Vec<f32> = (0..6000)
        .flat_map(|i| {
            let l = i % 3 != 0;
            lymph.push(l);
            let (fx, sx) = if l { (60_000.0, 30_000.0) } else { (120_000.0, 90_000.0) };
            let cd3 = if i % 5 < 2 { 5_000.0 * (1.0 + 0.3 * g()) } else { 100.0 + 80.0 * g() };
            [(fx + 7_000.0 * g()) as f32, (sx + 7_000.0 * g()) as f32, cd3 as f32]
        })
        .collect();
    app.session.add_sample(LoadedSample::synthetic("s.fcs", &["FSC-A", "SSC-A", "CD3-A"], vec![262_144.0; 3], ev));
    let a = app.run_tool("auto_gate", &j(r#"{"sample":0,"name":"Lymphocytes","x_channel":"FSC-A","y_channel":"SSC-A","at":[55000,28000]}"#));
    assert!(!a.is_error, "{}", a.text);
    assert!(a.text.contains("Magic wand") && a.text.contains("polygon"), "{}", a.text);
    let t = app.session.tree(0);
    let n = t.find(&["Lymphocytes"]).unwrap();
    assert!(matches!(t.kind(n), Ok(NodeKind::Gate(g)) if matches!(g.kind, GateKind::Polygon)));
    let c = app.session.count(0, n) as f64;
    assert!(c > 0.9 * 4000.0 && c < 4000.0 * 1.03, "{c} of 4000 lymphocytes");
    // 1-D: the valley between CD3- and CD3+, on the lymphocytes
    let b = app.run_tool("auto_gate", &j(r#"{"sample":0,"parent":["Lymphocytes"],"name":"CD3+","x_channel":"CD3-A"}"#));
    assert!(!b.is_error, "{}", b.text);
    assert!(b.text.contains("lowest point between the two tallest peaks"), "{}", b.text);
    let pct = app.session.count(0, app.session.tree(0).find(&["Lymphocytes", "CD3+"]).unwrap()) as f64 / c;
    assert!((pct - 0.40).abs() < 0.03, "{pct}");
    let neg = app.run_tool("auto_gate", &j(r#"{"sample":0,"parent":["Lymphocytes"],"name":"CD3-","x_channel":"CD3-A","side":"below"}"#));
    assert!(!neg.is_error, "{}", neg.text);
    let both = app.session.count(0, app.session.tree(0).find(&["Lymphocytes", "CD3-"]).unwrap()) as f64 / c + pct;
    assert!((both - 1.0).abs() < 0.002, "above and below cover the population: {both}");
    // refused: a taken name, a start off the plot
    assert!(app.run_tool("auto_gate", &j(r#"{"sample":0,"name":"Lymphocytes","x_channel":"FSC-A","y_channel":"SSC-A"}"#)).is_error);
    assert!(app.run_tool("auto_gate", &j(r#"{"sample":0,"name":"X","x_channel":"FSC-A","y_channel":"SSC-A","at":[9000000,0]}"#)).text.contains("outside the plot"));
    // one undo takes the last gate back
    assert!(!app.run_tool("undo", &j(r#"{"sample":0}"#)).is_error);
    assert!(app.session.tree(0).find(&["Lymphocytes", "CD3-"]).is_none());
}

#[test]
fn the_wand_tool_outlines_the_same_population_as_the_agents_auto_gate() {
    // the data of an_agent_gates_a_population_from_the_shape_of_the_data: a click with W on the graph and auto_gate
    // with the same point must make the same gate (one function, sf_core::wand, behind both)
    let mut app = App::new();
    let mut rng = Rng::new(31);
    let mut g = move || {
        let (u, v) = (rng.next_f64().max(1e-300), rng.next_f64());
        (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
    };
    let ev: Vec<f32> = (0..6000)
        .flat_map(|i| {
            let (fx, sx) = if i % 3 != 0 { (60_000.0, 30_000.0) } else { (120_000.0, 90_000.0) };
            let cd3 = if i % 5 < 2 { 5_000.0 * (1.0 + 0.3 * g()) } else { 100.0 + 80.0 * g() };
            [(fx + 7_000.0 * g()) as f32, (sx + 7_000.0 * g()) as f32, cd3 as f32]
        })
        .collect();
    app.session.add_sample(LoadedSample::synthetic("s.fcs", &["FSC-A", "SSC-A", "CD3-A"], vec![262_144.0; 3], ev));
    assert!(!app.run_tool("auto_gate", &j(r#"{"sample":0,"name":"Lymphocytes","x_channel":"FSC-A","y_channel":"SSC-A","at":[55000,28000]}"#)).is_error);
    assert!(!app.run_tool("auto_gate", &j(r#"{"sample":0,"parent":["Lymphocytes"],"name":"CD3+","x_channel":"CD3-A"}"#)).is_error);
    let lymph = app.session.tree(0).find(&["Lymphocytes"]).unwrap();
    let (agent_l, agent_cd3) = (app.session.count(0, lymph), app.session.count(0, app.session.tree(0).find(&["Lymphocytes", "CD3+"]).unwrap()));
    // two channels: W at the same point on the All Events dot plot
    let (xs, ys) = (app.scale_of(0, "FSC-A"), app.scale_of(0, "SSC-A"));
    let id = app.session.open_population(0, GateTree::ROOT).unwrap();
    let w = {
        let w = app.session.window_mut(id).unwrap();
        (w.x_chan, w.y_chan, w.x_scale, w.y_scale, w.kind, w.tool) = ("FSC-A".into(), "SSC-A".into(), xs.clone(), ys.clone(), crate::density::PlotKind::Dot, Tool::Wand);
        w.clone()
    };
    let at = (xs.build().unwrap().forward(55_000.0), ys.build().unwrap().forward(28_000.0));
    let shape = app.wand_shape(&w, at, false).unwrap();
    assert!(matches!(&shape, Shape::Polygon(v) if v.len() >= 3));
    let mine = app.session.commit_shape(id, &shape, "Wand").unwrap();
    assert_eq!(app.session.count(0, mine), agent_l, "the W tool and auto_gate outline the same lymphocytes");
    // one channel: W on the bright side of the CD3 histogram of the lymphocytes is auto_gate's CD3+
    let cs = app.scale_of(0, "CD3-A");
    let id = app.session.open_population(0, lymph).unwrap();
    let w = {
        let w = app.session.window_mut(id).unwrap();
        (w.x_chan, w.x_scale, w.kind) = ("CD3-A".into(), cs.clone(), crate::density::PlotKind::Histogram);
        w.clone()
    };
    let bright = cs.build().unwrap().forward(5_000.0);
    let shape = app.wand_shape(&w, (bright, 0.0), true).unwrap();
    let mine = app.session.commit_shape(id, &shape, "Bright").unwrap();
    assert_eq!(app.session.count(0, mine), agent_cd3, "the W tool on a histogram keeps the clicked side of auto_gate's valley");
    let dim = app.wand_shape(&w, (cs.build().unwrap().forward(100.0), 0.0), true).unwrap();
    let mine = app.session.commit_shape(id, &dim, "Dim").unwrap();
    assert_eq!(app.session.count(0, mine) + agent_cd3, app.session.count(0, lymph), "the two sides cover the population");
    // the key: W and L choose the tools
    assert_eq!(Tool::ALL.iter().filter(|t| matches!(t, Tool::Wand | Tool::Lasso)).count(), 2);
}

/// The data of an_agent_carries_a_gate_to_shifted_samples_and_it_follows_the_population, with CD4+ drawn on sample 0.
fn shifted_cd4_app() -> App {
    let mut app = App::new();
    let mut rng = Rng::new(9);
    for (s, gain) in [1.0f64, 4.0, 4.0, 4.0].iter().enumerate() {
        let events: Vec<f32> = (0..8000)
            .flat_map(|_| {
                let (u, v) = (rng.next_f64().max(1e-12), rng.next_f64());
                let z = (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos();
                let r = rng.next_f64();
                let pos = r < if s == 0 || s == 3 { 0.3 } else { 0.5 };
                let base: f64 = if pos { 3000.0 } else if s == 3 && r < 0.5 { 800.0 } else { 150.0 };
                [(50_000.0 + 5000.0 * z) as f32, (gain * base * (0.25 * z).exp()) as f32]
            })
            .collect();
        app.session.add_sample(LoadedSample::synthetic(&format!("d{s}.fcs"), &["FSC-A", "CD4-A"], vec![262_144.0; 2], events));
    }
    let lg = ScaleSpec::Logicle { t: 262_144.0, w: 0.5, m: 4.5, a: 0.0 };
    let t = lg.build().unwrap();
    let gate = Gate::interval("CD4-A", t.forward(700.0), t.forward(200_000.0)).unwrap().with_scales(lg, ScaleSpec::Identity);
    app.session.paste_gate(0, GateTree::ROOT, gate, "CD4+").unwrap();
    app
}

#[test]
fn the_gate_review_tab_shows_the_numbers_of_review_gate_adapt_gate_and_check_robustness() {
    let path = vec!["CD4+".to_string()];
    let mut app = shifted_cd4_app();
    app.run_gate_review(0, path.clone());
    assert!(app.ws.review.error.is_none(), "{:?}", app.ws.review.error);
    // review_gate: the share, its interval and the edge verdict are the tool's
    let rv = app.ws.review.review.clone().unwrap();
    let mcp = app.run_tool("review_gate", &j(r#"{"sample":0,"population":["CD4+"]}"#));
    assert!(!mcp.is_error, "{}", mcp.text);
    assert!(mcp.text.contains(&format!("= {:.2}% of parent (95% CI {:.2}-{:.2}%", rv.pct, rv.ci.0, rv.ci.1)), "{rv:?}\n{}", mcp.text);
    assert!(mcp.text.contains(&format!("Edge: {}.", rv.verdict)), "{}", mcp.text);
    // adapt_gate: every row of the table is the tool's line for that sample
    let a = app.ws.review.adapt.clone().unwrap();
    let tool = app.run_tool("adapt_gate", &j(r#"{"sample":0,"population":["CD4+"]}"#));
    assert_eq!(a.rows.len(), 3);
    for r in &a.rows {
        assert!(tool.text.contains(&format!("{}\n", r.line)), "{}\nnot in\n{}", r.line, tool.text);
        assert!(tool.text.contains(&format!("plain copy {:.2}%, adapted {:.2}%", r.plain, r.adapted)), "{}", tool.text);
    }
    // the ticks are what adapt_gate with apply puts in place by default (confidence at least 0.5)
    let ticked: Vec<usize> = a.rows.iter().zip(&app.ws.review.accept).filter(|&(_, &t)| t).map(|(r, _)| r.sample).collect();
    assert!(ticked.contains(&1) && ticked.contains(&2), "the clean shifts are ticked: {ticked:?}");
    // Accept N samples = adapt_gate apply on a twin workspace: the same gate in every sample
    assert_eq!(app.accept_adapted().unwrap(), ticked.len());
    let mut twin = shifted_cd4_app();
    let applied = twin.run_tool("adapt_gate", &j(r#"{"sample":0,"population":["CD4+"],"apply":true}"#));
    assert!(applied.text.contains(&format!("Applied to {} sample(s)", ticked.len())), "{}", applied.text);
    for s in 0..4 {
        let count = |app: &mut App| app.session.tree(s).find(&["CD4+"]).map(|n| app.session.count(s, n));
        assert_eq!(count(&mut app), count(&mut twin), "sample {s}");
    }
    // each accepted sample is one undo step, and the review was run again on the new gates
    let after = app.ws.review.review.clone().unwrap();
    assert_eq!(after.freqs.len(), 1 + ticked.len());
    assert!(app.ws.review.note.as_deref().unwrap_or("").contains(&format!("on {} sample(s), one undo step each", ticked.len())));
    // robustness between two groups is check_robustness on the population's % of parent
    for s in 0..4 {
        if app.session.tree(s).find(&["CD4+"]).is_none() {
            let g = app.session.gate_of(0, app.session.tree(0).find(&["CD4+"]).unwrap()).unwrap();
            app.session.paste_gate(s, GateTree::ROOT, g, "CD4+").unwrap();
        }
    }
    for g in [r#"{"name":"Early","samples":[0,1]}"#, r#"{"name":"Late","samples":[2,3]}"#] {
        let r = app.run_tool("create_sample_group", &j(g));
        assert!(!r.is_error, "{}", r.text);
    }
    let (text, r) = app.review_robustness(&path, "Early", "Late").unwrap();
    let tool = app.run_tool("check_robustness", &j(r#"{"population":["CD4+"],"metric":"pct_parent","groups":{"Early":[0,1],"Late":[2,3]}}"#));
    assert_eq!(text, tool.text);
    assert!(tool.text.contains(&format!("{}: {} of {} specifications", r.verdict, r.agree, r.total)), "{}", tool.text);
}

#[test]
fn an_agent_adds_a_sample_to_a_finished_map_and_hears_when_it_holds_new_cells() {
    // a and b: CD3- CD4- and CD3+ CD4+; c also holds CD3+ CD4- cells (a third of it) that the map never saw
    let mut app = App::new();
    for (si, name) in ["a.fcs", "b.fcs", "c.fcs"].iter().enumerate() {
        let mut rng = Rng::new(40 + si as u64);
        let events: Vec<f32> = (0..1200)
            .flat_map(|i| {
                let (cd3, cd4) = match (si, i % 3) {
                    (2, 2) => (8000.0, 200.0),
                    (_, 0) => (8000.0, 6000.0),
                    _ => (300.0, 200.0),
                };
                [(cd3 * (0.8 + 0.4 * rng.next_f64())) as f32, (cd4 * (0.8 + 0.4 * rng.next_f64())) as f32]
            })
            .collect();
        app.session.add_sample(LoadedSample::synthetic(name, &["CD3-A", "CD4-A"], vec![262_144.0; 2], events));
    }
    app.set_headless();
    let run = |app: &mut App, name: &str, input: &str| {
        let out = app.run_tool(name, &j(input));
        assert!(!out.is_error, "{name}: {}", out.text);
        out
    };
    assert!(app.run_tool("add_to_map", &j(r#"{"samples":[2]}"#)).text.contains("no map yet"));
    run(&mut app, "run_dim_reduction", r#"{"samples":[0,1],"markers":["CD3-A","CD4-A"],"events_per_sample":300,"method":"umap","n_neighbors":10,"seed":1}"#);
    run(&mut app, "wait_for_job", "{}");
    run(&mut app, "run_clustering", r#"{"method":"kmeans","k":2,"seed":3}"#);
    run(&mut app, "wait_for_job", "{}");
    run(&mut app, "map_to_gating", "{}");
    let before: Vec<f64> = app.disc.emb.as_ref().unwrap().xy.to_vec();
    let add = run(&mut app, "add_to_map", r#"{"samples":[2]}"#);
    assert!(add.text.contains("Placed 300 events of 1 sample(s)") && add.text.contains("now holds 900 events"), "{}", add.text);
    assert!(add.text.contains("That is a lot"), "a third of c is new: {}", add.text);
    assert!(add.text.contains("gave 300 of them a cluster"), "{}", add.text);
    let emb = app.disc.emb.as_ref().unwrap();
    assert_eq!(&emb.xy[..before.len()], &before[..], "the map itself does not move");
    assert_eq!(app.disc.clus.as_ref().unwrap().labels.len(), 900);
    // c is part of the gating map now
    assert!(app.session.sample(2).has_map());
    assert_eq!(app.session.count(2, app.session.tree(2).find(&[crate::embed::MAP_POPULATION]).unwrap()), 300);
    assert!(app.run_tool("add_to_map", &j(r#"{"samples":[2]}"#)).text.contains("already on the map"));
    // a t-SNE map cannot take new samples
    run(&mut app, "run_dim_reduction", r#"{"samples":[0],"markers":["CD3-A","CD4-A"],"events_per_sample":200,"method":"tsne","perplexity":10}"#);
    run(&mut app, "wait_for_job", "{}");
    assert!(app.run_tool("add_to_map", &j(r#"{"samples":[1]}"#)).text.contains("only a UMAP or densMAP map"));
}

#[test]
fn an_agent_turns_a_cluster_into_gates_another_lab_can_draw() {
    // three populations on A, B, C (D is noise): T = A+ B+ C-, U = A+ B+ C+, V = all negative
    let mut app = App::new();
    for (si, name) in ["a.fcs", "b.fcs"].iter().enumerate() {
        let mut rng = Rng::new(70 + si as u64);
        let events: Vec<f32> = (0..1500)
            .flat_map(|i| {
                let (a, b, c) = match i % 3 {
                    0 => (6000.0, 5000.0, 150.0),
                    1 => (6000.0, 5000.0, 7000.0),
                    _ => (150.0, 120.0, 150.0),
                };
                let mut v = |m: f64| (m * (0.75 + 0.5 * rng.next_f64())) as f32;
                [v(a), v(b), v(c), v(2000.0)]
            })
            .collect();
        app.session.add_sample(LoadedSample::synthetic(name, &["A-A", "B-A", "C-A", "D-A"], vec![262_144.0; 4], events));
    }
    app.set_headless();
    let run = |app: &mut App, name: &str, input: &str| {
        let out = app.run_tool(name, &j(input));
        assert!(!out.is_error, "{name}: {}", out.text);
        out
    };
    assert!(app.run_tool("gate_from_cluster", &j(r#"{"cluster":1}"#)).text.contains("no clusters yet"));
    run(&mut app, "run_clustering", r#"{"method":"kmeans","k":3,"seed":2,"samples":[0,1],"markers":["A-A","B-A","C-A","D-A"],"events_per_sample":600}"#);
    run(&mut app, "wait_for_job", "{}");
    // the cluster of T: A and B high, C low
    let (inp, clus) = (app.disc.input.clone().unwrap(), app.disc.clus.clone().unwrap());
    let k = (0..3).find(|&k| {
        let m = &clus.medians[k * 4..k * 4 + 4];
        m[0] > m[3] && m[2] < m[0] / 2.0
    }).expect("a cluster for T");
    let _ = inp;
    let r = run(&mut app, "gate_from_cluster", &format!(r#"{{"cluster":{},"apply":true,"name":"T cells"}}"#, k + 1));
    eprintln!("{}", r.text);
    let f1: f64 = r.text.lines().filter_map(|l| l.split("F1 ").nth(1)).last().unwrap().trim().parse().unwrap();
    assert!(f1 >= 0.95, "{}", r.text);
    assert!(r.text.contains("C-A") && !r.text.lines().any(|l| l.contains("D-A vs") || l.contains("vs D-A")), "C separates T from U; D is noise: {}", r.text);
    assert!(r.text.contains("reproduce the cluster well") && r.text.contains("2 sample(s)"), "{}", r.text);
    // on the whole files, a third of each sample
    for si in 0..2 {
        let t = app.session.tree(si);
        let node = t.self_and_descendants(GateTree::ROOT).unwrap().into_iter().find(|&n| t.name(n).ok() == Some("T cells")).unwrap();
        let c = app.session.count(si, node) as f64;
        // each gate leaves out the cluster's outermost 2%, so recall is about 95%; nearly nothing else gets in
        assert!(c > 0.9 * 500.0 && c < 1.02 * 500.0, "sample {si}: {c}");
    }
    // one undo per sample takes the whole chain back
    assert!(app.session.undo(0));
    assert!(app.session.tree(0).children(GateTree::ROOT).unwrap().is_empty());
    assert!(app.run_tool("gate_from_cluster", &j(r#"{"cluster":9}"#)).is_error);
}

#[test]
fn an_agent_sets_detection_limits_for_a_rare_population() {
    // 20000 events per tube; 'Rare' = CD34 above 5000. Blanks hold 0-4 rare events, the low tubes about 20 and 60.
    let mut app = App::new();
    let rare_counts = [0usize, 2, 1, 4, 3, 2, 18, 22, 20, 21, 58, 62, 60, 61];
    for (s, &k) in rare_counts.iter().enumerate() {
        let ev: Vec<f32> = (0..20_000).flat_map(|i| [50_000.0f32, if i < k { 20_000.0 } else { 100.0 + (i % 400) as f32 }]).collect();
        app.session.add_sample(LoadedSample::synthetic(&format!("t{s}.fcs"), &["FSC-A", "CD34-A"], vec![262_144.0; 2], ev));
        let g = app.run_tool("create_gate", &j(&format!(r#"{{"sample":{s},"parent":[],"name":"Rare","type":"interval","x_channel":"CD34-A","x_min":5000,"x_max":200000}}"#)));
        assert!(!g.is_error, "{}", g.text);
    }
    let r = app.run_tool("detection_limits", &j(r#"{"population":["Rare"],"blanks":[0,1,2,3,4,5],"low":[[6,7,8,9],["t10","t11","t12","t13"]]}"#));
    assert!(!r.is_error, "{}", r.text);
    // blanks 0..4 of 20000: mean 0.01%, SD 0.00707%: LoB 0.01 + 1.645 x 0.00707 = 0.0216% (parametric, 6 blanks)
    assert!(r.text.contains("LoB 0.0216%") && r.text.contains("parametric"), "{}", r.text);
    assert!(r.text.contains("LoD ") && r.text.contains("LoQ "), "{}", r.text);
    // 25 events of 20000 = 0.125% for a 20% CV by counting; the 0.1% group has a CV of 8.9% and meets 20%
    assert!(r.text.contains("counting alone needs 25 events, 0.125%"), "{}", r.text);
    assert!(r.text.contains("LoQ 0.125%"), "LoQ is the larger of the replicate and counting limits: {}", r.text);
    assert!(app.run_tool("detection_limits", &j(r#"{"population":["Rare"],"blanks":[0]}"#)).is_error);
}

#[test]
fn an_agent_sets_a_virtual_fmo_from_the_spreading_of_the_other_dyes() {
    // half the cells are FITC-bright (~40000) and FITC spreads into PE with s = 1.5; 10% are truly PE+ (~3000)
    let mut rng = Rng::new(5);
    let mut normal = move || {
        let (u, v) = (rng.next_f64().max(1e-300), rng.next_f64());
        (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
    };
    let n = 6000;
    let mut ev = Vec::with_capacity(3 * n);
    let mut truth = Vec::with_capacity(n);
    for i in 0..n {
        let fitc = if i % 2 == 0 { 40_000.0 * (1.0 + 0.2 * normal()) } else { 20.0 * normal() };
        let pos = i % 10 == 3;
        let sd = (100.0f64.powi(2) + 1.5f64.powi(2) * f64::max(fitc, 0.0)).sqrt();
        let pe = if pos { 3000.0 + 300.0 * normal() } else { 50.0 + sd * normal() };
        ev.extend_from_slice(&[100_000.0f32, fitc as f32, pe as f32]);
        truth.push(pos);
    }
    let mut app = App::new();
    app.session.add_sample(LoadedSample::synthetic("stained.fcs", &["FSC-A", "Comp-FITC-A", "Comp-PE-A"], vec![262_144.0; 3], ev.clone()));
    app.set_headless();
    // nothing measured yet: the agent is told where the spreading comes from
    let none = app.run_tool("virtual_fmo", &j(r#"{"population":[],"channel":"Comp-PE-A"}"#));
    assert!(none.is_error && none.text.contains("compute_compensation"), "{}", none.text);
    let r = app.run_tool("virtual_fmo", &j(r#"{"population":[],"channel":"Comp-PE-A","spreading":{"FITC-A":{"PE-A":1.5}},"set_threshold":true}"#));
    assert!(!r.is_error, "{}", r.text);
    assert!(r.text.contains("Spreading comes from: FITC-A 100%"), "{}", r.text);
    let cut = app.session.fmo("Comp-PE-A").expect("recorded as the FMO level").level;
    assert!(app.session.fmo("Comp-PE-A").unwrap().source.starts_with("virtual FMO"));
    // the cut keeps false positives near 0.5% and keeps the true positives
    let fp = (0..n).filter(|&i| !truth[i] && ev[3 * i + 2] as f64 >= cut).count() as f64 / (0..n).filter(|&i| !truth[i]).count() as f64;
    let tp = (0..n).filter(|&i| truth[i] && ev[3 * i + 2] as f64 >= cut).count() as f64 / (0..n).filter(|&i| truth[i]).count() as f64;
    assert!(fp < 0.012 && tp > 0.95, "cut {cut}: false positives {fp:.4}, true positives {tp:.3}\n{}", r.text);
    // the spreading measured by compute_compensation is used when none is given
    app.session.spread = Some(crate::session::Spread { detectors: vec!["FITC-A".into(), "PE-A".into()], values: vec![0.0, 1.5, 0.2, 0.0], source: "test".into() });
    let s = app.run_tool("virtual_fmo", &j(r#"{"population":[],"channel":"Comp-PE-A"}"#));
    assert!(!s.is_error && s.text.contains("from test") && s.text.contains("FITC-A 100%"), "{}", s.text);
}

#[test]
fn an_agent_reads_detector_quality_from_beads_and_follows_a_qc_bead_over_runs() {
    let mut rng = Rng::new(9);
    let mut normal = move || {
        let (u, v) = (rng.next_f64().max(1e-300), rng.next_f64());
        (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
    };
    // an 8-peak bead on FITC-A: variance 400 + 2 S + (0.02 S)^2, so Q = 0.5 and the CV floor is 2%
    let means: [f64; 8] = [0.0, 150.0, 600.0, 2_000.0, 7_000.0, 25_000.0, 80_000.0, 200_000.0];
    let mut ev = Vec::new();
    for &m in &means {
        let sd = (400.0 + 2.0 * m + 0.0004 * m * m).sqrt();
        for _ in 0..2000 {
            ev.extend_from_slice(&[50_000.0f32, (m + sd * normal()) as f32]);
        }
    }
    let mut app = App::new();
    app.session.add_sample(LoadedSample::synthetic("8peak.fcs", &["FSC-A", "FITC-A"], vec![262_144.0; 2], ev));
    app.set_headless();
    let mef: Vec<String> = means.iter().enumerate().map(|(i, m)| if i == 0 { "0".into() } else { format!("{}", 3.0 * m) }).collect();
    let r = app.run_tool("bead_qc", &j(&format!(r#"{{"population":[],"peaks":8,"mef":{{"FITC-A":[{}]}}}}"#, mef.join(","))));
    assert!(!r.is_error, "{}", r.text);
    assert!(r.text.contains("FITC-A: 8 peak(s)") && !r.text.contains("FSC-A:"), "scatter is left out: {}", r.text);
    let q: f64 = r.text.split("  Q ").nth(1).and_then(|s| s.split(' ').next()).and_then(|s| s.parse().ok()).expect("a Q value");
    assert!((q / 0.5 - 1.0).abs() < 0.25, "Q {q}: {}", r.text);
    // MEF = 3 x MFI: intercept log10(3) = 0.477, slope 1 (the medians are measured, so not exactly)
    let after = |key: &str| -> f64 { r.text.split(key).nth(1).and_then(|s| s.split([' ', ')', ';']).next()).and_then(|s| s.parse().ok()).unwrap_or(f64::NAN) };
    assert!(!r.text.contains("Left out"), "the blank lies around 0, not at an end: {}", r.text);
    assert!((after("MEF = 10^") - 3f64.log10()).abs() < 0.02 && (after("x MFI^") - 1.0).abs() < 0.01, "{}", r.text);
    assert!(r.text.contains("0.134 (SD") || r.text.contains("(SD "), "a blank peak shows its SD, not a CV: {}", r.text);
    assert!(app.run_tool("bead_qc", &j(r#"{"population":[],"peaks":12}"#)).is_error, "12 peaks are not there");

    // 25 runs of a QC bead, target 10 000 with day-to-day SD 100; run 21 jumps by 4 SD, runs 23 and 24 sit 2.5 SD high
    let mut lj = App::new();
    for run in 0..25 {
        let shift = match run { 21 => 400.0, 23 | 24 => 250.0, _ => 100.0 * normal() };
        let level = 10_000.0 + shift;
        let ev: Vec<f32> = (0..400).flat_map(|i| [50_000.0f32, (level + 30.0 * ((i % 21) as f64 - 10.0) / 10.0) as f32]).collect();
        lj.session.add_sample(LoadedSample::synthetic(&format!("QC day {run:02}.fcs"), &["FSC-A", "PE-A"], vec![262_144.0; 2], ev));
    }
    lj.set_headless();
    let r = lj.run_tool("levey_jennings", &j(r#"{"population":[],"channels":["PE-A"],"baseline":20}"#));
    assert!(!r.is_error, "{}", r.text);
    assert!(r.text.contains("21 QC day 21.fcs") && r.text.contains("1-3s"), "{}", r.text);
    assert!(r.text.contains("2-2s"), "two runs in a row beyond 2 SD: {}", r.text);
    assert!(r.text.contains("Rejected run(s): 21,") && r.text.contains("24"), "{}", r.text);
    assert!(!r.text.contains("Rejected run(s): 0") , "baseline runs stay in control: {}", r.text);
    assert!(lj.run_tool("levey_jennings", &j(r#"{"samples":[0,1],"population":[]}"#)).is_error);
}

#[test]
fn an_agent_finds_the_marker_that_separates_conditions_given_the_others() {
    // 8 samples (4 control, 4 treated). On the arcsinh scale pSTAT5 rises by 0.6 in treated cells; CD25 follows
    // pSTAT5 with no effect of its own; Ki-67 is noise.
    let mut rng = Rng::new(17);
    let mut normal = move || {
        let (u, v) = (rng.next_f64().max(1e-300), rng.next_f64());
        (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
    };
    let mut app = App::new();
    for s in 0..8 {
        let treated = if s >= 4 { 1.0 } else { 0.0 };
        let donor = 0.15 * normal();
        let ev: Vec<f32> = (0..600)
            .flat_map(|_| {
                let p5 = 2.0 + donor + 0.6 * treated + 0.5 * normal();
                let cd25 = 1.0 + 0.8 * (p5 - 2.0) + 0.3 * normal();
                let ki67 = 1.5 + 0.5 * normal();
                [50_000.0f32, (150.0 * f64::sinh(p5)) as f32, (150.0 * f64::sinh(cd25)) as f32, (150.0 * f64::sinh(ki67)) as f32]
            })
            .collect();
        app.session.add_sample(LoadedSample::synthetic(&format!("s{s}.fcs"), &["FSC-A", "PE-A", "APC-A", "BV421-A"], vec![262_144.0; 4], ev));
    }
    app.set_headless();
    app.run_tool("set_panel", &j(r#"{"markers":{"PE-A":"pSTAT5","APC-A":"CD25","BV421-A":"Ki-67"}}"#));
    let r = app.run_tool("conditional_markers", &j(r#"{"population":[],"groups":{"Control":[0,1,2,3],"Treated":[4,5,6,7]},"cells_per_sample":300,"bootstrap":120}"#));
    assert!(!r.is_error, "{}", r.text);
    let lines: Vec<&str> = r.text.lines().filter(|l| l.starts_with("  ")).collect();
    assert!(lines[0].contains("pSTAT5") && lines[0].contains("higher in Treated"), "pSTAT5 first and called: {}", r.text);
    assert!(!r.text.contains("CD25: +") || !lines.iter().any(|l| l.contains("CD25") && l.contains("higher")), "CD25 only follows pSTAT5: {}", r.text);
    assert!(!lines.iter().any(|l| l.contains("Ki-67") && (l.contains("higher") || l.contains("lower"))), "{}", r.text);
    assert!(r.text.contains("of 8 subject(s)") && r.text.contains("Few subjects"), "{}", r.text);
    assert!(r.text.contains("times narrower"), "the agent hears why subjects matter: {}", r.text);
    // paired: four donors measured in both conditions
    let p = app.run_tool("conditional_markers", &j(r#"{"population":[],"groups":{"Control":[0,1,2,3],"Treated":[4,5,6,7]},"subjects":{"0":"d1","4":"d1","1":"d2","5":"d2","2":"d3","6":"d3","3":"d4","7":"d4"},"cells_per_sample":300,"bootstrap":120}"#));
    assert!(!p.is_error && p.text.contains("of 4 subject(s)") && p.text.contains("t(3)"), "{}", p.text);
    // the same seed gives the same answer
    let again = app.run_tool("conditional_markers", &j(r#"{"population":[],"groups":{"Control":[0,1,2,3],"Treated":[4,5,6,7]},"cells_per_sample":300,"bootstrap":120}"#));
    assert_eq!(again.text, r.text);
    assert!(app.run_tool("conditional_markers", &j(r#"{"population":[],"groups":{"Control":[0,1,2,3]}}"#)).is_error);
}

#[test]
fn an_agent_finds_the_marker_path_that_sets_patients_apart_and_gates_it() {
    // 8 samples of 3000 events: CD25+ FoxP3+ CD127- is 10% in patients, 2% in controls; the rest random positivity
    let mut rng = Rng::new(31);
    let mut app = App::new();
    for s in 0..8 {
        let share = if s >= 4 { 0.10 } else { 0.02 };
        let mut ev = Vec::new();
        for _ in 0..3000 {
            let planted = rng.next_f64() < share;
            let mut state = [rng.next_f64() < 0.5, rng.next_f64() < 0.5, rng.next_f64() < 0.5];
            if planted {
                state = [true, true, false];
            } else if state == [true, true, false] {
                state[2] = true;
            }
            let v = |on: bool, r: f64| if on { 5000.0 + 1000.0 * r } else { 100.0 + 50.0 * r };
            ev.extend_from_slice(&[50_000.0f32, v(state[0], rng.next_f64()) as f32, v(state[1], rng.next_f64()) as f32, v(state[2], rng.next_f64()) as f32]);
        }
        app.session.add_sample(LoadedSample::synthetic(&format!("s{s}.fcs"), &["FSC-A", "PE-A", "APC-A", "BV421-A"], vec![262_144.0; 4], ev));
    }
    app.set_headless();
    app.run_tool("set_panel", &j(r#"{"markers":{"PE-A":"CD25","APC-A":"FoxP3","BV421-A":"CD127"}}"#));
    let r = app.run_tool("gating_tree", &j(r#"{"population":[],"groups":{"Control":[0,1,2,3],"Patients":[4,5,6,7]},"thresholds":{"CD25":1000,"FoxP3":1000,"CD127":1000}}"#));
    assert!(!r.is_error, "{}", r.text);
    let first = r.text.lines().find(|l| l.starts_with("  1. ")).expect("a top path");
    assert!(first.contains("CD25+") && first.contains("FoxP3+") && first.contains("CD127-") && first.contains("H 0.000"), "{}", r.text);
    assert!(r.text.contains("CD25 > 1000 (given)"), "{}", r.text);
    // the valley is used when no threshold is given, and said
    let v = app.run_tool("gating_tree", &j(r#"{"population":[],"groups":{"Control":[0,1,2,3],"Patients":[4,5,6,7]}}"#));
    assert!(!v.is_error && v.text.contains("valley of the pooled events"), "{}", v.text);
    // path 1 as gates in every sample
    let a = app.run_tool("gating_tree", &j(r#"{"population":[],"groups":{"Control":[0,1,2,3],"Patients":[4,5,6,7]},"thresholds":{"CD25":1000,"FoxP3":1000,"CD127":1000},"apply":1,"name":"Treg-like"}"#));
    assert!(!a.is_error && a.text.contains("3 nested 1-D gate(s) ending in \"Treg-like\""), "{}", a.text);
    let tree = app.run_tool("get_gating_tree", &j(r#"{"sample":5}"#));
    assert!(tree.text.contains("Treg-like"), "{}", tree.text);
    let stats = app.run_tool("population_stats", &j(r#"{"sample":5,"populations":[["CD25+","CD25+ FoxP3+","Treg-like"]],"metrics":["count"]}"#));
    let count: f64 = stats.text.split(|c: char| !c.is_ascii_digit() && c != '.').filter_map(|w| w.parse().ok()).filter(|x: &f64| *x > 100.0).next().unwrap_or(0.0);
    assert!(count > 200.0 && count < 400.0, "about 10% of 3000: {}", stats.text);
    assert!(app.run_tool("gating_tree", &j(r#"{"population":[],"groups":{"Control":[0],"Patients":[4,5,6,7]}}"#)).is_error, "two or more samples per group");
}

#[test]
fn an_agent_scores_acquisitions_and_gates_the_events_that_pass() {
    // sample 0: clean; sample 1: a partial clog (time 400-450 holds a tenth of the usual events) and 2% saturated
    let mut app = App::new();
    let mut rng = Rng::new(31);
    for s in 0..2 {
        let mut ev: Vec<f32> = Vec::new();
        let mut i = 0;
        while ev.len() / 3 < 20_000 {
            let t = rng.next_f64() * 1000.0;
            i += 1;
            if s == 1 && (400.0..450.0).contains(&t) && i % 10 != 0 {
                continue;
            }
            let fsc = if s == 1 && rng.next_f64() < 0.02 { 262_143.9 } else { 50_000.0 + 5000.0 * rng.next_f64() };
            ev.extend([fsc as f32, (1000.0 * (0.8 + 0.4 * rng.next_f64())) as f32, t as f32]);
        }
        app.session.add_sample(LoadedSample::synthetic(&format!("q{s}.fcs"), &["FSC-A", "CD3-A", "Time"], vec![262_144.0, 262_144.0, 1000.0], ev));
    }
    let r = app.run_tool("run_qc", &j("{}"));
    assert!(!r.is_error, "{}", r.text);
    let score = |k: usize| -> f64 { r.text.lines().find(|l| l.trim_start().starts_with(&format!("sample {k} "))).unwrap().split("score ").nth(1).unwrap().split(';').next().unwrap().parse().unwrap() };
    assert!(score(0) >= 99.0 && score(1) < 98.0, "{}", r.text);
    let bad = r.text.lines().find(|l| l.contains("sample 1 ")).unwrap();
    assert!(bad.contains("slow") && bad.contains("margin 2."), "{bad}");
    assert!(r.text.contains("Nothing was changed") && app.session.tree(1).find(&["QC pass"]).is_none());
    let g = app.run_tool("run_qc", &j(r#"{"samples":[1],"create_gate":true}"#));
    let node = app.session.tree(1).find(&["QC pass"]).unwrap_or_else(|| panic!("{}", g.text));
    let kept = app.session.count(1, node);
    assert!(kept < 20_000 && kept > 18_500, "{kept}: {}", g.text);
    assert!(app.session.undo(1) && app.session.tree(1).find(&["QC pass"]).is_none(), "one undo step");
}

#[test]
fn an_agent_saves_the_before_and_after_picture_of_a_qc_cleaning() {
    // a run of two populations whose CD3 level drops by half for a tenth of the run: StreamFLOW QC removes it, and
    // the report shows it and names CD3 as the channel the cleaning moved
    let mut app = App::new();
    let mut rng = Rng::new(41);
    let mut ev: Vec<f32> = Vec::new();
    let n = 40_000;
    for i in 0..n {
        let t = 1000.0 * i as f64 / n as f64;
        let bright = rng.next_f64() < 0.5;
        let mut cd3 = if bright { 20_000.0 } else { 300.0 } * (0.85 + 0.3 * rng.next_f64());
        if (500.0..600.0).contains(&t) && bright {
            cd3 *= 0.5;
        }
        ev.extend([(50_000.0 + 8000.0 * rng.next_f64()) as f32, (20_000.0 + 5000.0 * rng.next_f64()) as f32, cd3 as f32, (1000.0 * (0.8 + 0.4 * rng.next_f64())) as f32, t as f32]);
    }
    app.session.add_sample(LoadedSample::synthetic("dip.fcs", &["FSC-A", "SSC-A", "CD3-A", "CD4-A", "Time"], vec![262_144.0, 262_144.0, 262_144.0, 262_144.0, 1000.0], ev));
    let dir = std::env::temp_dir().join(format!("sf-qcrep-{}", crate::assist::bridge::new_token()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = |f: &str| sf_core::json::Json::Str(dir.join(f).display().to_string()).write();
    let r = app.run_tool("qc_report", &j(&format!(r#"{{"sample":0,"path":{}}}"#, p("qc.png"))));
    assert!(!r.is_error, "{}", r.text);
    assert!(r.png.is_some() && std::fs::read(dir.join("qc.png")).unwrap().starts_with(&[0x89, b'P', b'N', b'G']), "{}", r.text);
    assert!(r.text.contains("StreamFLOW QC") && r.text.contains("FSC-A x SSC-A") && r.text.contains("Nothing in the workspace changed"), "{}", r.text);
    let removed: f64 = r.text.split("StreamFLOW QC: ").nth(1).unwrap().split(" %").next().unwrap().parse().unwrap();
    assert!(removed > 5.0 && removed < 20.0, "about a tenth of the run: {}", r.text);
    let first = r.text.lines().skip_while(|l| !l.starts_with("Median of each")).nth(1).unwrap_or("");
    assert!(first.contains("CD3-A"), "CD3 moved most: {}", r.text);
    assert!(app.session.tree(0).find(&["QC pass"]).is_none(), "a report changes nothing");
    let pdf = app.run_tool("qc_report", &j(&format!(r#"{{"sample":0,"method":"peacoqc","path":{},"x_channel":"CD3-A","y_channel":"CD4-A"}}"#, p("qc.pdf"))));
    assert!(!pdf.is_error && pdf.png.is_none(), "{}", pdf.text);
    assert!(std::fs::read(dir.join("qc.pdf")).unwrap().starts_with(b"%PDF"));
    assert!(app.run_tool("qc_report", &j(&format!(r#"{{"sample":0,"path":{}}}"#, p("qc.jpg")))).is_error);
    assert!(app.run_tool("qc_report", &j(&format!(r#"{{"sample":0,"path":{},"x_channel":"CD3-A"}}"#, p("qc.svg")))).is_error, "both channels or neither");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_agent_reads_percent_positive_against_an_fmo_without_a_gate() {
    // sample 0: FMO (CD25 negative only); sample 1: 40% CD25+; sample 2: like the FMO
    let mut app = App::new();
    let mut rng = Rng::new(21);
    for share in [0.0, 0.4, 0.0] {
        let events: Vec<f32> = (0..6000)
            .flat_map(|_| {
                let (u, v) = (rng.next_f64().max(1e-12), rng.next_f64());
                let z = (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos();
                let base: f64 = if rng.next_f64() < share { 4000.0 } else { 150.0 };
                [50_000.0f32, (base * (0.3 * z).exp()) as f32]
            })
            .collect();
        app.session.add_sample(LoadedSample::synthetic("t.fcs", &["FSC-A", "CD25-A"], vec![262_144.0; 2], events));
    }
    let r = app.run_tool("compare_to_control", &j(r#"{"control_sample":0,"samples":[1,2,0],"channel":"CD25-A"}"#));
    assert!(!r.is_error, "{}", r.text);
    let line = |k: usize| r.text.lines().find(|l| l.trim_start().starts_with(&format!("sample {k}"))).unwrap().to_string();
    let num = |l: &str, key: &str| -> f64 { l.split(key).nth(1).unwrap().trim().split(|c: char| c == '%' || c == ' ').next().unwrap().parse().unwrap() };
    let pos = line(1);
    assert!((num(&pos, "Overton") - 40.0).abs() < 2.5 && (num(&pos, "binning") - 40.0).abs() < 2.5, "{pos}");
    assert!(pos.contains("the distributions differ"), "{pos}");
    let neg = line(2);
    assert!(num(&neg, "Overton") < 3.0 && neg.contains("not clearly different"), "{neg}");
    assert!(line(0).contains("the control itself"));
    assert!(app.run_tool("compare_to_control", &j(r#"{"channel":"CD25-A"}"#)).is_error);
}

#[test]
fn an_agent_compares_unmixing_models_on_the_controls_without_changing_a_sample() {
    let dir = sf_fcs::test_assets().join("fcs/multi stain");
    if !dir.join("fitc alone.fcs").exists() {
        eprintln!("SKIPPED: fixtures missing");
        return;
    }
    let mut app = App::new();
    let files: Vec<std::path::PathBuf> = ["fitc alone", "pe alone", "apc alone", "AF700 alone", "bv421 alone", "bv711 alone", "unstained", "multistain-bv421-pe-fitc-apc-bv711-AF700"].iter().map(|n| dir.join(format!("{n}.fcs"))).collect();
    app.load_files(&files);
    let r = app.run_tool("compare_unmixing", &j(r#"{"max_events":1500}"#));
    assert!(r.text.contains("as many dyes as detectors (6)") && r.text.contains("cannot report a value below 0"), "{}", r.text);
    assert!(r.text.contains("signature(s), chosen from the unstained tube"), "{}", r.text);
    assert!(!r.is_error, "{}", r.text);
    assert!(r.text.contains("7 tube(s)") && r.text.contains("OLS: 1.00x the OLS spread"), "{}", r.text);
    assert!(r.text.contains("Verdict:") && r.text.contains("Nothing was changed"), "{}", r.text);
    assert!(app.session.samples().iter().all(|s| s.channel_index("Unmix-FITC").is_none()), "no sample was unmixed");
    let u = app.run_tool("spectral_unmix", &j(r#"{"af_signatures":"auto","samples":[7]}"#));
    assert!(u.text.contains("Autofluorescence: 3 signature(s), chosen from the unstained tube") && app.spec.af_k == 3, "{}", u.text);
    assert!(app.run_tool("spectral_unmix", &j(r#"{"af_signatures":0}"#)).is_error);
    // the controls read on gated cells only: fewer events, and a control without the gate is named
    let g = app.run_tool("create_gate", &j(r#"{"sample":0,"parent":[],"name":"Scatter","type":"rectangle","x_channel":"FSC-A","y_channel":"SSC-A","x_min":40000,"x_max":200000,"y_min":1000,"y_max":100000}"#));
    assert!(!g.is_error, "{}", g.text);
    let lone = app.run_tool("spectral_unmix", &j(r#"{"population":["Scatter"],"samples":[7]}"#));
    assert!(lone.is_error && lone.text.contains("has no population Scatter"), "{}", lone.text);
    app.run_tool("apply_to_samples", &j(r#"{"sample":0,"population":["Scatter"],"target":"all_samples"}"#));
    let on = |t: &str| t.split(" positive / ").nth(1).and_then(|r| r.split(' ').next()).and_then(|v| v.parse::<usize>().ok()).unwrap();
    let gated = app.run_tool("spectral_unmix", &j(r#"{"population":["Scatter"],"samples":[7]}"#));
    assert!(gated.text.contains("read on Scatter") && on(&gated.text) < on(&u.text), "{}", gated.text);
    assert!(app.run_tool("compare_unmixing", &j(r#"{"population":["Scatter"],"max_events":500}"#)).text.contains("Verdict:"));
    // autofluorescence-matched negatives: every control keeps a signature, named by its method
    let am = app.run_tool("spectral_unmix", &j(r#"{"signature":"af_matched","samples":[7]}"#));
    assert!(!am.is_error && am.text.contains("autofluorescence-matched unstained") && !am.text.contains("rejected"), "{}", am.text);
    let mut one = App::new();
    one.load_files(&files[..1]);
    assert!(one.run_tool("compare_unmixing", &j("{}")).is_error);
}

#[test]
fn an_agent_unmixes_by_truols_and_the_unstained_tube_comes_out_empty() {
    let dir = sf_fcs::test_assets().join("fcs/multi stain");
    if !dir.join("fitc alone.fcs").exists() {
        eprintln!("SKIPPED: fixtures missing");
        return;
    }
    let mut app = App::new();
    let files: Vec<std::path::PathBuf> = ["fitc alone", "pe alone", "apc alone", "AF700 alone", "bv421 alone", "bv711 alone", "unstained", "multistain-bv421-pe-fitc-apc-bv711-AF700"].iter().map(|n| dir.join(format!("{n}.fcs"))).collect();
    app.load_files(&files);
    let r = app.run_tool("spectral_unmix", &j(r#"{"method":"truols","samples":[6,7]}"#));
    assert!(!r.is_error, "{}", r.text);
    assert!(r.text.contains("TRU-OLS (Kmet & Novo 2025)") && r.text.contains("judged absent"), "{}", r.text);
    // BV421's dimmest third carries 8-23% of its peak in APC, AF700 and BV711, the brightest under 7% (numpy: cosine 0.960)
    assert!(r.text.contains("dim/bright cosine") && r.text.contains("Spectrum changes with brightness") && r.text.contains("BV421 0.9"), "{}", r.text);
    assert!(r.text.contains("Panel: effective rank") && r.text.contains("variance inflation") && r.text.contains("Hotspots (Mage et al. 2026") && r.text.contains("Predicted spreading from the signatures"), "{}", r.text);
    // the reference itself: by construction about 99.5 % of its events are below every cutoff
    let line = r.text.lines().find(|l| l.trim_start().starts_with("unstained")).expect("the unstained tube's line");
    let shares: Vec<f64> = line.split("judged absent: ").nth(1).unwrap().split(", ").map(|p| p.rsplit(' ').next().unwrap().trim_end_matches('%').parse().unwrap()).collect();
    assert_eq!(shares.len(), 6);
    assert!(shares.iter().all(|&s| s >= 98.0), "{line}");
    let s = app.session.sample(7);
    assert!(s.channel_index("Unmix-FITC").is_some() && s.channel_index("Unmix-Residual").is_some());
    let multi = r.text.lines().find(|l| l.contains("multistain")).unwrap();
    assert!(multi.contains("dyes kept per event"), "{multi}");
    assert!(!r.text.contains("Dye 0") && r.text.contains("the reference tube"), "notes name the dyes: {}", r.text);
    assert!(app.run_tool("spectral_unmix", &j(r#"{"method":"truols","autofluorescence":true,"samples":[7]}"#)).is_error);
    assert!(app.run_tool("spectral_unmix", &j(r#"{"method":"magic"}"#)).text.contains("truols"));
}

#[test]
fn an_agent_carries_a_gate_to_shifted_samples_and_it_follows_the_population() {
    // CD4: a negative and a positive peak; in samples 1 and 2 the whole channel reads brighter (staining drift)
    let mut app = App::new();
    let mut rng = Rng::new(9);
    // sample 3: brighter too, and a third (intermediate) population has appeared that the source has no peak for
    for (s, gain) in [1.0f64, 4.0, 4.0, 4.0].iter().enumerate() {
        let events: Vec<f32> = (0..8000)
            .flat_map(|_| {
                let (u, v) = (rng.next_f64().max(1e-12), rng.next_f64());
                let z = (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos();
                let r = rng.next_f64();
                let pos = r < if s == 0 || s == 3 { 0.3 } else { 0.5 };
                let base: f64 = if pos { 3000.0 } else if s == 3 && r < 0.5 { 800.0 } else { 150.0 };
                [(50_000.0 + 5000.0 * z) as f32, (gain * base * (0.25 * z).exp()) as f32]
            })
            .collect();
        app.session.add_sample(LoadedSample::synthetic(&format!("d{s}.fcs"), &["FSC-A", "CD4-A"], vec![262_144.0; 2], events));
    }
    let lg = ScaleSpec::Logicle { t: 262_144.0, w: 0.5, m: 4.5, a: 0.0 };
    let t = lg.build().unwrap();
    let gate = Gate::interval("CD4-A", t.forward(700.0), t.forward(200_000.0)).unwrap().with_scales(lg.clone(), ScaleSpec::Identity);
    app.session.paste_gate(0, GateTree::ROOT, gate, "CD4+").unwrap();
    let r = app.run_tool("adapt_gate", &j(r#"{"sample":0,"population":["CD4+"]}"#));
    assert!(!r.is_error, "{}", r.text);
    let line = r.text.lines().find(|l| l.contains("sample 1 (")).unwrap();
    let pct = |key: &str| -> f64 { line.split(key).nth(1).unwrap().trim().split('%').next().unwrap().parse().unwrap() };
    assert!((pct("adapted") - 50.0).abs() < 2.5, "the adapted gate finds the 50% positive: {line}");
    assert!(pct("plain copy") > 55.0, "the plain copy also takes in brightened negatives: {line}");
    assert!(line.contains("CD4-A peaks"), "{line}");
    let conf = |line: &str| -> f64 { line.split("confidence ").nth(1).unwrap().split(' ').next().unwrap().parse().unwrap() };
    assert!(conf(line) >= 0.8 && !line.contains("REVIEW"), "a clean two-peak shift is trusted: {line}");
    let new_pop = r.text.lines().find(|l| l.contains("sample 3 (")).unwrap();
    assert!(new_pop.contains("have no counterpart") && conf(new_pop) < conf(line), "{new_pop}");
    assert!(r.text.contains("Nothing was changed") && app.session.tree(1).find(&["CD4+"]).is_none(), "report only by default");
    let a = app.run_tool("adapt_gate", &j(r#"{"sample":0,"population":["CD4+"],"samples":[1,2],"apply":true}"#));
    assert!(a.text.contains("Applied to 2 sample(s)"), "{}", a.text);
    let n1 = app.session.tree(1).find(&["CD4+"]).unwrap();
    let share = app.session.count(1, n1) as f64 / 8000.0;
    assert!((share - 0.5).abs() < 0.025, "{share}");
    assert!(app.session.undo(1) && app.session.tree(1).find(&["CD4+"]).is_none(), "one undo step");
    let strict = app.run_tool("adapt_gate", &j(r#"{"sample":0,"population":["CD4+"],"samples":[3],"apply":true,"min_confidence":0.99}"#));
    assert!(strict.text.contains("[not applied: confidence below 0.99]") && app.session.tree(3).find(&["CD4+"]).is_none(), "{}", strict.text);
    assert!(app.run_tool("adapt_gate", &j(r#"{"sample":0,"population":[]}"#)).is_error);
}

#[test]
fn an_agent_assigns_markers_to_dyes_and_keeps_co_expressed_markers_off_similar_dyes() {
    let mut app = App::new();
    // four dyes over five detectors: A and B nearly the same, C and D distinct; A is the brightest
    let sig = r#"[{"dye":"A","signature":[1,0.8,0.1,0,0]},{"dye":"B","signature":[0.9,1,0.15,0,0]},{"dye":"C","signature":[0,0.1,1,0.2,0]},{"dye":"D","signature":[0,0,0.1,0.3,1]}]"#;
    let q = format!(
        r#"{{"signatures":{sig},"dye_brightness":{{"A":10,"B":8,"C":3,"D":2}},"markers":[{{"name":"CD25","expression":"dim","importance":2}},{{"name":"CD4","expression":"bright"}},{{"name":"CD8","expression":"medium","dyes":["C","D"]}}],"co_expressed":[["CD4","CD25"]]}}"#
    );
    let r = app.run_tool("assign_panel", &j(&q));
    assert!(!r.is_error, "{}", r.text);
    assert!(r.text.contains("CD25 -> A"), "the brightest dye on the dim, important marker: {}", r.text);
    assert!(!r.text.contains("CD4 -> B"), "CD4 sits on the same cells as CD25: not on A's near twin: {}", r.text);
    let cd8 = r.text.lines().find(|l| l.contains("CD8 ->")).unwrap();
    assert!(cd8.contains("-> C") || cd8.contains("-> D"), "only C or D are available for CD8: {cd8}");
    assert!(r.text.contains("brightness alone would score") && r.text.contains("Nothing was changed"), "{}", r.text);
    // nothing given: says what is missing
    let r = app.run_tool("assign_panel", &j(&format!(r#"{{"signatures":{sig},"markers":[{{"name":"CD3"}}]}}"#)));
    assert!(r.text.contains("equally bright") && r.text.contains("No co-expressed pairs"), "{}", r.text);
    assert!(app.run_tool("assign_panel", &j(&format!(r#"{{"signatures":{sig},"markers":[{{"name":"CD3","dyes":["Z"]}}]}}"#))).text.contains("no dye 'Z'"));
}

#[test]
fn check_compensation_says_when_flat_positives_sit_raised_by_their_own_autofluorescence() {
    // a FITC control: the stained cells spill 5 % into PE and carry +400 of their own autofluorescence in PE, APC and
    // BV421 at every brightness (a level offset, no tilt); the negatives are other, dimmer cells
    let mut app = App::new();
    let mut rng = Rng::new(5);
    let dets = ["FITC-A", "PE-A", "APC-A", "BV421-A"];
    let mut ev = Vec::new();
    for i in 0..6000 {
        let nz = |r: &mut Rng| (r.next_f64() - 0.5) * 150.0;
        if i % 3 == 0 {
            let b = 3000.0 + 30_000.0 * rng.next_f64();
            ev.extend([b + nz(&mut rng), 300.0 + 400.0 + 0.05 * b + nz(&mut rng), 300.0 + 400.0 + nz(&mut rng), 300.0 + 400.0 + nz(&mut rng)].map(|v| v as f32));
        } else {
            ev.extend([300.0 + nz(&mut rng), 300.0 + nz(&mut rng), 300.0 + nz(&mut rng), 300.0 + nz(&mut rng)].map(|v| v as f32));
        }
    }
    app.session.add_sample(LoadedSample::synthetic("FITC alone.fcs", &dets, vec![262_144.0; 4], ev));
    let mut spill = vec![0.0; 16];
    (0..4).for_each(|i| spill[i * 4 + i] = 1.0);
    spill[1] = 0.05;
    app.comp.matrix = Some(crate::sample::CompInfo { detectors: dets.iter().map(|d| d.to_string()).collect(), spill, source: "test".into() });
    let t = app.run_tool("check_compensation", &j(r#"{"sample":0,"matrix":"editor"}"#)).text;
    assert!(t.contains("Autofluorescent positives") && t.contains("in 3 detectors"), "{t}");
    assert!(t.contains("lie flat in every other detector"), "the right spillover leaves no tilt: {t}");
    assert!(t.contains("do not change the matrix"), "{t}");
}

#[test]
fn a_paired_comparison_pairs_samples_by_subject_not_by_list_order() {
    let mut app = App::new();
    // Pre: P1 100, P2 200, P3 300. Post (listed out of order): P3 330, P1 150, P4 50 (no Pre), P2 260 and 240 (averaged)
    let vals = [("p1 pre", 100.0), ("p2 pre", 200.0), ("p3 pre", 300.0), ("p3 post", 330.0), ("p1 post", 150.0), ("p4 post", 50.0), ("p2 post a", 260.0), ("p2 post b", 240.0)];
    for (name, v) in vals {
        app.session.add_sample(LoadedSample::synthetic(&format!("{name}.fcs"), &["FITC-A"], vec![262_144.0], (0..200).map(|i| v as f32 + (i % 3) as f32 - 1.0).collect()));
    }
    let q = r#"{"groups":{"Pre":[0,1,2],"Post":[3,4,5,6,7]},"metric":"median","channel":"FITC-A","paired":true,"subjects":{"0":"P1","1":"P2","2":"P3","3":"P3","4":"P1","5":"P4","6":"P2","7":"P2"}}"#;
    let r = app.run_tool("compare_groups", &j(q));
    assert!(!r.is_error, "{}", r.text);
    assert!(r.text.contains("Paired by subject (3 subjects): P1, P2, P3"), "{}", r.text);
    assert!(r.text.contains("Left out, not in every group: P4 (Post)") && r.text.contains("Averaged") && r.text.contains("P2 in Post (2 samples)"), "{}", r.text);
    assert!(!r.text.contains("Paired by order"), "{}", r.text);
    // every subject rose: the paired differences are 50, 50, 30
    assert!(r.text.contains("Wilcoxon"), "{}", r.text);
    let e = app.run_tool("compare_groups", &j(&q.replace(r#""paired":true,"#, "")));
    assert!(e.is_error && e.text.contains("paired true"), "{}", e.text);
}

#[test]
fn the_residuals_point_at_a_dye_without_a_control() {
    // the multistain tube carries BV711, but no BV711 control is given: its detector keeps light the model lacks
    let dir = sf_fcs::test_assets().join("fcs/multi stain");
    if !dir.join("fitc alone.fcs").exists() {
        eprintln!("SKIPPED: fixtures missing");
        return;
    }
    let mut app = App::new();
    let files: Vec<std::path::PathBuf> = ["fitc alone", "pe alone", "apc alone", "AF700 alone", "bv421 alone", "unstained", "multistain-bv421-pe-fitc-apc-bv711-AF700"].iter().map(|n| dir.join(format!("{n}.fcs"))).collect();
    app.load_files(&files);
    let r = app.run_tool("spectral_unmix", &j(r#"{"samples":[6],"method":"ols","autofluorescence":false}"#));
    let line = r.text.lines().find(|l| l.contains("median residual")).unwrap_or_else(|| panic!("{}", r.text));
    let bv711: f64 = line.split("BV711-A ").nth(1).unwrap().split('%').next().unwrap().parse().unwrap();
    assert!(bv711 > 30.0, "{line}");
    // the spectra as a library, and a later run checked against it
    let dir = std::env::temp_dir().join(format!("sf-lib-{}", crate::assist::bridge::new_token()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("multistain.sfl");
    let p = Json::Str(path.display().to_string()).write();
    let saved = app.run_tool("save_spectral_library", &j(&format!(r#"{{"path":{p}}}"#)));
    assert!(!saved.is_error && saved.text.contains("Saved 5 dye spectra"), "{}", saved.text);
    let same = app.run_tool("check_spectral_library", &j(&format!(r#"{{"path":{p}}}"#)));
    assert!(same.text.contains("5 dye(s) compared, 0 changed"), "{}", same.text);
    // a library whose FITC spectrum differs by 0.1 in one detector, and that holds a dye with no control today
    let mut lib = Json::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
    if let Json::Obj(top) = &mut lib {
        if let Some(Json::Obj(dyes)) = top.get_mut("dyes") {
            let fitc = dyes.get("FITC").cloned().unwrap();
            let mut sig: Vec<f64> = fitc.get("signature").and_then(Json::as_arr).unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
            let low = (0..sig.len()).find(|&k| sig[k] < 0.5).unwrap();
            sig[low] += 0.1;
            dyes.insert("FITC".into(), fitc.with("signature", Json::Arr(sig.into_iter().map(Json::num).collect())));
            dyes.insert("BV605".into(), dyes.get("PE").cloned().unwrap());
        }
    }
    std::fs::write(&path, lib.write()).unwrap();
    let moved = app.run_tool("check_spectral_library", &j(&format!(r#"{{"path":{p}}}"#)));
    let fitc = moved.text.lines().find(|l| l.trim_start().starts_with("FITC")).unwrap_or_else(|| panic!("{}", moved.text));
    assert!(fitc.contains("CHANGED") && moved.text.contains("1 changed") && moved.text.contains("without a control this time: BV605"), "{}", moved.text);
    let none = App::new().run_tool("save_spectral_library", &j(&format!(r#"{{"path":{}}}"#, Json::Str(dir.join("none.sfl").display().to_string()).write())));
    assert!(none.is_error && none.text.contains("no unmixing model"), "{}", none.text);
}

#[test]
fn flowsom_auto_k_says_when_no_number_of_clusters_stands_out() {
    let dir = sf_fcs::test_assets().join("fcs/multi stain");
    if !dir.join("fitc alone.fcs").exists() {
        eprintln!("SKIPPED: fixtures missing");
        return;
    }
    let mut app = App::new();
    app.load_files(&[dir.join("multistain-bv421-pe-fitc-apc-bv711-AF700.fcs")]);
    app.set_headless();
    let r = app.run_tool("run_clustering", &j(r#"{"method":"flowsom","k":"auto","samples":[0],"events_per_sample":5000,"markers":["FITC-A","PE-A","APC-A","Alexa Fluor 700-A","BV421-A","BV711-A"]}"#));
    assert!(!r.is_error, "{}", r.text);
    let d = app.run_tool("wait_for_job", &j("{}"));
    // a continuous cloud: PAC falls to the top of the range, and the report says that k is a choice
    assert!(d.text.contains("FlowSOM made 20 clusters") && d.text.contains("Treat 20 as a choice, not a finding"), "{}", d.text);
}

/// Night run 2026-12-07: four bugs met while an agent analysed Treg-exp01 for the demo-v2.1 numbers.
#[test]
fn agent_session_bugs_from_the_treg_run_stay_fixed() {
    let mut app = App::new();
    for (si, name) in ["c1.fcs", "c2.fcs", "t1.fcs", "t2.fcs"].iter().enumerate() {
        let mut rng = Rng::new(70 + si as u64);
        let treated = si >= 2;
        let events: Vec<f32> = (0..900)
            .flat_map(|i| {
                let hi = if treated { i % 3 != 0 } else { i % 3 == 0 };
                let (cd3, cd4) = if hi { (8000.0, 6000.0) } else { (300.0, 200.0) };
                [(60_000.0 + 100_000.0 * rng.next_f64()) as f32, (rng.next_f64() * 100_000.0) as f32, (cd3 * (0.8 + 0.4 * rng.next_f64())) as f32, (cd4 * (0.8 + 0.4 * rng.next_f64())) as f32]
            })
            .collect();
        app.session.add_sample(LoadedSample::synthetic(name, &["FSC-A", "SSC-A", "CD3-A", "CD4-A"], vec![262_144.0; 4], events));
    }
    app.set_headless();
    let run = |app: &mut App, name: &str, input: &str| {
        let out = app.run_tool(name, &j(input));
        assert!(!out.is_error, "{name}: {}", out.text);
        out
    };
    run(&mut app, "apply_compensation", r#"{"matrix":"custom","detectors":["CD3-A","CD4-A"],"spillover":[[1,0.01],[0,1]]}"#);
    run(&mut app, "set_marker", r#"{"channel":"CD3-A","marker":"CD3"}"#);
    run(&mut app, "set_marker", r#"{"channel":"CD4-A","marker":"CD4"}"#);

    // 1. a marker name after compensation names the raw and the Comp- detector: every tool takes the Comp- one
    assert_eq!(app.find_channel(0, "CD4").unwrap(), "Comp-CD4-A");
    let cm = run(&mut app, "conditional_markers", r#"{"population":[],"markers":["CD3","CD4"],"groups":{"Control":[0,1],"Treated":[2,3]},"cells_per_sample":200,"bootstrap":60}"#);
    assert!(cm.text.contains("CD4"), "{}", cm.text);

    // 2. one child population: the refusal says what is wrong and where to go instead
    run(&mut app, "create_gate", r#"{"parent":[],"name":"Cells","type":"interval","x_channel":"FSC-A","x_min":50000,"x_max":200000,"apply_to":"all_samples"}"#);
    run(&mut app, "create_gate", r#"{"parent":["Cells"],"name":"CD4+","type":"interval","x_channel":"Comp-CD4-A","x_min":2000,"x_max":200000,"apply_to":"all_samples"}"#);
    let k = app.run_tool("compare_composition", &j(r#"{"parent":["Cells"],"groups":{"Control":[0,1],"Treated":[2,3]}}"#));
    assert!(k.is_error && k.text.contains("Cells has one child population") && k.text.contains("compare_groups"), "{}", k.text);
    let k1 = app.run_tool("compare_composition", &j(r#"{"parent":["Cells"],"populations":[["Cells","CD4+"]],"groups":{"Control":[0,1],"Treated":[2,3]}}"#));
    assert!(k1.is_error && k1.text.contains("only Cells > CD4+ was listed"), "{}", k1.text);

    // 3. undo without a sample takes back the newest change of the session, not one on the sample in the tree
    run(&mut app, "create_gate", r#"{"sample":2,"parent":[],"name":"Big","type":"interval","x_channel":"FSC-A","x_min":100000,"x_max":200000}"#);
    let u = run(&mut app, "undo", "{}");
    assert!(u.text.contains("sample 2"), "{}", u.text);
    assert!(app.session.tree(2).find(&["Big"]).is_none() && app.session.tree(0).find(&["Cells", "CD4+"]).is_some());
    let u0 = run(&mut app, "undo", r#"{"sample":0}"#);
    assert!(u0.text.contains("sample 0") && app.session.tree(0).find(&["Cells", "CD4+"]).is_none(), "{}", u0.text);
}

/// The wand without a start point on FSC × SSC warns when its peak is the debris pile in the low corner.
#[test]
fn the_wand_warns_when_the_highest_scatter_peak_is_debris() {
    let mut app = App::new();
    let mut rng = Rng::new(5);
    let ev: Vec<f32> = (0..8000)
        .flat_map(|i| {
            // 60% debris, tight in the low corner; 40% cells spread wider
            let (fx, sx, sd) = if i % 5 < 3 { (8_000.0, 6_000.0, 2_000.0) } else { (110_000.0, 55_000.0, 15_000.0) };
            [(fx + sd * (rng.next_f64() - 0.5)) as f32, (sx + sd * (rng.next_f64() - 0.5)) as f32]
        })
        .collect();
    app.session.add_sample(LoadedSample::synthetic("s.fcs", &["FSC-A", "SSC-A"], vec![262_144.0; 2], ev));
    app.set_headless();
    let w = app.run_tool("auto_gate", &j(r#"{"sample":0,"name":"Cells","x_channel":"FSC-A","y_channel":"SSC-A"}"#));
    assert!(!w.is_error && w.text.contains("Caution: that peak sits in the low corner"), "{}", w.text);
    app.run_tool("undo", &j("{}"));
    let c = app.run_tool("auto_gate", &j(r#"{"sample":0,"name":"Cells","x_channel":"FSC-A","y_channel":"SSC-A","at":[110000,55000]}"#));
    assert!(!c.is_error && !c.text.contains("Caution"), "{}", c.text);
}

/// Validation 2026-12-06 #7 and #9: a gate copied to other samples names the copies whose share is far from the
/// source's; the overview says when the data are not compensated.
#[test]
fn applied_gates_name_far_copies_and_the_overview_says_uncompensated() {
    let mut app = App::new();
    for (si, name) in ["a.fcs", "b.fcs", "ctrl.fcs"].iter().enumerate() {
        let mut rng = Rng::new(90 + si as u64);
        // a and b: 60% of events above 50 000 FSC; the control tube: 10%
        let high = if si == 2 { 10 } else { 60 };
        let events: Vec<f32> = (0..2000).flat_map(|i| [if i % 100 < high { 80_000.0 + 20_000.0 * rng.next_f64() } else { 20_000.0 * rng.next_f64() } as f32, 500.0]).collect();
        app.session.add_sample(LoadedSample::synthetic(name, &["FSC-A", "FITC-A"], vec![262_144.0; 2], events));
    }
    app.set_headless();
    let out = app.run_tool("create_gate", &j(r#"{"sample":0,"parent":[],"name":"Big","type":"interval","x_channel":"FSC-A","x_min":50000,"x_max":200000,"apply_to":"all_samples"}"#));
    assert!(!out.is_error, "{}", out.text);
    assert!(out.text.contains("Check these copies") && out.text.contains("sample 2 (ctrl.fcs) Big 10.0% against 60.0%") && !out.text.contains("sample 1 (b.fcs)"), "{}", out.text);
    let ov = app.run_tool("get_overview", &j("{}"));
    assert!(ov.text.contains("NOT COMPENSATED: 3 of 3 sample(s)"), "{}", ov.text);
    app.run_tool("apply_compensation", &j(r#"{"matrix":"custom","detectors":["FITC-A"],"spillover":[[1]]}"#));
    let ov2 = app.run_tool("get_overview", &j("{}"));
    assert!(!ov2.text.contains("NOT COMPENSATED"), "{}", ov2.text);
}

/// Validation #8: the FCS files of a FlowJo workspace are found in a folder directly inside the workspace's folder
/// (FlowKit's `fcs_files/`), and two candidates are refused rather than guessed.
#[test]
fn a_workspace_finds_its_files_one_folder_down() {
    let root = std::env::temp_dir().join(format!("sf-wsp-{}", crate::assist::bridge::new_token()));
    let sub = root.join("fcs_files");
    std::fs::create_dir_all(&sub).unwrap();
    let params: Vec<sf_fcs::Param> = ["FSC-A", "SSC-A"].iter().map(|n| sf_fcs::Param { name: n.to_string(), stain: String::new(), range: 262_144.0, bits: 32, exponent: "0,0".into() }).collect();
    let ev: Vec<f32> = (0..200).flat_map(|i| [i as f32 * 100.0, 50.0]).collect();
    std::fs::write(sub.join("x1.fcs"), sf_fcs::write_fcs(&params, &ev, &[]).unwrap()).unwrap();
    let ws = r#"<Workspace><SampleList><Sample><DataSet uri="file:x1.fcs"/><SampleNode name="x1.fcs" count="200"/></Sample></SampleList></Workspace>"#;
    let mut s = crate::session::Session::new();
    let rep = s.import_wsp(ws, &root).unwrap();
    assert!(rep.opened.len() == 1 && rep.opened[0].starts_with("x1.fcs (in ") && rep.opened[0].ends_with("fcs_files)"), "{:?} {:?}", rep.opened, rep.skipped);
    // VAL-M1: a file elsewhere is found at the full path FlowJo recorded, and the report says so
    let elsewhere = std::env::temp_dir().join(format!("sf-wsp-other-{}", crate::assist::bridge::new_token()));
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::fs::copy(sub.join("x1.fcs"), elsewhere.join("x2.fcs")).unwrap();
    // "file:/C:/..." on Windows, "file:/Users/..." elsewhere: one slash, or the first folder would read as a server
    let uri = format!("file:/{}", elsewhere.join("x2.fcs").display().to_string().replace('\\', "/").replace(' ', "%20").trim_start_matches('/'));
    let ws2 = format!(r#"<Workspace><SampleList><Sample><DataSet uri="{uri}"/><SampleNode name="x2.fcs" count="200"/></Sample></SampleList></Workspace>"#);
    let mut s3 = crate::session::Session::new();
    let rep3 = s3.import_wsp(&ws2, &root).unwrap();
    assert_eq!(rep3.opened, vec!["x2.fcs (at the path the workspace recorded)".to_string()], "{:?}", rep3.skipped);
    let _ = std::fs::remove_dir_all(&elsewhere);
    // a second copy in another folder: ambiguous, not guessed
    std::fs::create_dir_all(root.join("run2")).unwrap();
    std::fs::copy(sub.join("x1.fcs"), root.join("run2").join("x1.fcs")).unwrap();
    let mut s2 = crate::session::Session::new();
    let err = s2.import_wsp(ws, &root).unwrap_err();
    assert!(err.contains("2 folders inside the workspace's folder hold a file of this name"), "{err}");
    let _ = std::fs::remove_dir_all(&root);
}

/// Plan E5: a certificate verifies on the same files, and fails on an edited certificate or a changed file.
#[test]
fn a_certificate_verifies_on_the_same_files_and_fails_on_any_change() {
    let dir = std::env::temp_dir().join(format!("sf-cert-{}", crate::assist::bridge::new_token()));
    std::fs::create_dir_all(dir.join("data")).unwrap();
    let params: Vec<sf_fcs::Param> = ["FSC-A", "SSC-A"].iter().map(|n| sf_fcs::Param { name: n.to_string(), stain: String::new(), range: 262_144.0, bits: 32, exponent: "0,0".into() }).collect();
    let mut files = Vec::new();
    for (k, name) in ["a.fcs", "b.fcs"].iter().enumerate() {
        let mut rng = Rng::new(300 + k as u64);
        let ev: Vec<f32> = (0..1500).flat_map(|_| [(rng.next_f64() * 200_000.0) as f32, (rng.next_f64() * 100_000.0) as f32]).collect();
        let p = dir.join("data").join(name);
        std::fs::write(&p, sf_fcs::write_fcs(&params, &ev, &[]).unwrap()).unwrap();
        files.push(p);
    }
    let mut app = App::new();
    app.set_headless();
    app.load_files(&files);
    app.run_tool("create_gate", &j(r#"{"sample":0,"parent":[],"name":"Cells","type":"rectangle","x_channel":"FSC-A","y_channel":"SSC-A","x_min":40000,"x_max":160000,"y_min":10000,"y_max":80000,"apply_to":"all_samples"}"#));
    app.run_tool("create_gate", &j(r#"{"sample":0,"parent":["Cells"],"name":"Big","type":"interval","x_channel":"FSC-A","x_min":100000,"x_max":160000,"apply_to":"all_samples"}"#));
    let cert = dir.join("cert.json");
    let saved = app.run_tool("save_certificate", &j(&format!(r#"{{"path":{}}}"#, Json::Str(cert.display().to_string()).write())));
    assert!(!saved.is_error && saved.text.contains("2 sample(s) and 4 population count(s)"), "{}", saved.text);
    // the same files: verified, through the agent's command (in a session of its own) and directly
    let v = app.run_tool("verify_certificate", &j(&format!(r#"{{"path":{}}}"#, Json::Str(cert.display().to_string()).write())));
    assert!(v.text.contains("all 4 population counts reproduce exactly") && v.text.trim_end().ends_with("VERIFIED") && !v.text.contains("NOT VERIFIED"), "{}", v.text);
    assert_eq!(app.session.samples().len(), 2, "the open analysis is untouched");
    // a result left out of the list is a difference too
    let mut less = Json::parse(&std::fs::read_to_string(&cert).unwrap()).unwrap();
    let mut results = less.get("results").and_then(Json::as_arr).unwrap().to_vec();
    let pops = results[1].get("populations").and_then(Json::as_arr).unwrap()[1..].to_vec();
    results[1] = results[1].clone().with("populations", Json::Arr(pops));
    less = less.with("results", Json::Arr(results));
    let short = dir.join("short.json");
    std::fs::write(&short, less.write()).unwrap();
    let mut fresh = App::new();
    fresh.set_headless();
    let bad = fresh.verify_certificate(&short, None).unwrap();
    assert!(!bad.ok && bad.report.contains("not among the certified results"), "{}", bad.report);
    // a file that changed while it was open: its hash would be of other events than were counted
    let kept = std::fs::read(&files[0]).unwrap();
    let mut other = kept.clone();
    let last = other.len() - 10;
    other[last] ^= 0x55;
    std::fs::write(&files[0], other).unwrap();
    let e = app.certificate().unwrap_err();
    assert!(e.contains("a.fcs") && e.contains("no longer holds the events"), "{e}");
    std::fs::write(&files[0], kept).unwrap();
    // moved data: found with data_folder
    let moved = dir.join("moved");
    std::fs::create_dir_all(&moved).unwrap();
    for f in &files {
        std::fs::rename(f, moved.join(f.file_name().unwrap())).unwrap();
    }
    let mut fresh = App::new();
    fresh.set_headless();
    assert!(!fresh.verify_certificate(&cert, None).unwrap().ok, "the files are gone from where the certificate says");
    let mut fresh = App::new();
    fresh.set_headless();
    let ok = fresh.verify_certificate(&cert, Some(&moved)).unwrap();
    assert!(ok.ok, "{}", ok.report);
    // an edited count: the digest catches it
    let text = std::fs::read_to_string(&cert).unwrap();
    let edited = dir.join("edited.json");
    let i = text.find("\"count\":").unwrap() + 8;
    let end = i + text[i..].find(|c: char| !c.is_ascii_digit() && c != '.').unwrap();
    std::fs::write(&edited, format!("{}{}{}", &text[..i], text[i..end].parse::<f64>().unwrap() as i64 + 1, &text[end..])).unwrap();
    let mut fresh = App::new();
    fresh.set_headless();
    let bad = fresh.verify_certificate(&edited, Some(&moved)).unwrap();
    assert!(!bad.ok && bad.report.contains("changed after it was written") && bad.report.contains("1 of 4 population counts differ"), "{}", bad.report);
    // a changed file: its hash fails and no counts are recomputed
    let b = moved.join("b.fcs");
    let mut bytes = std::fs::read(&b).unwrap();
    let last = bytes.len() - 10;
    bytes[last] ^= 0x55;
    std::fs::write(&b, bytes).unwrap();
    let mut fresh = App::new();
    fresh.set_headless();
    let bad = fresh.verify_certificate(&cert, Some(&moved)).unwrap();
    assert!(!bad.ok && bad.report.contains("FAIL  b.fcs") && bad.report.contains("is a different file") && bad.report.contains("PASS  a.fcs"), "{}", bad.report);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Plan E3: a file cut short in its DATA segment opens with its complete events, and the repair is said on opening,
/// in fcs_diagnostics and in the session's notes.
#[test]
fn a_cut_short_fcs_file_opens_and_says_what_was_repaired() {
    let dir = std::env::temp_dir().join(format!("sf-cut-{}", crate::assist::bridge::new_token()));
    std::fs::create_dir_all(&dir).unwrap();
    let params: Vec<sf_fcs::Param> = ["FSC-A", "SSC-A"].iter().map(|n| sf_fcs::Param { name: n.to_string(), stain: String::new(), range: 262_144.0, bits: 32, exponent: "0,0".into() }).collect();
    let ev: Vec<f32> = (0..2000).map(|i| (i * 37 % 1000) as f32 * 100.0).collect();
    let mut bytes = sf_fcs::write_fcs(&params, &ev, &[]).unwrap();
    bytes.truncate(bytes.len() - 8 * 250 - 3); // 250 events and 3 bytes of the next one gone
    let p = dir.join("cut.fcs");
    std::fs::write(&p, bytes).unwrap();
    let mut app = App::new();
    app.set_headless();
    let out = app.run_tool("open_files", &j(&format!(r#"{{"paths":[{}]}}"#, Json::Str(p.display().to_string()).write())));
    assert!(!out.is_error && out.text.contains("Repaired on reading: cut.fcs (FCS-R3)"), "{}", out.text);
    assert_eq!(app.session.sample(0).n_events, 1000 - 250 - 1);
    let d = app.run_tool("fcs_diagnostics", &j(r#"{"sample":0}"#));
    assert!(d.text.contains("File repaired on reading, FCS-R3") && d.text.contains("749 of the 1000 events"), "{}", d.text);
    assert!(app.session.log.iter().any(|l| l.contains("cut.fcs: FCS-R3")));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Plan E10: a GatingML strategy written by FlowKit, applied through apply_gating_template, gives FlowKit's counts
/// in the app.
#[test]
fn a_gatingml_strategy_from_flowkit_applies_with_flowkits_counts() {
    let fcs = sf_fcs::test_assets().join("fcs/multi stain/AF700 alone.fcs");
    if !fcs.is_file() {
        eprintln!("SKIPPED: fixture missing");
        return;
    }
    let xml = std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../sf-gating/tests/data/gatingml_import_flowkit.xml"));
    let counts = std::fs::read_to_string(xml.with_file_name("gatingml_import_flowkit_counts.txt")).unwrap();
    let mut app = App::new();
    app.set_headless();
    app.load_files(&[fcs]);
    let out = app.run_tool("apply_gating_template", &j(&format!(r#"{{"path":{}}}"#, Json::Str(xml.display().to_string()).write())));
    assert!(!out.is_error && out.text.contains("14 population(s) added") && !out.text.contains("skipped"), "{}", out.text);
    let t = app.session.tree(0).clone();
    for l in counts.lines().skip(1).filter(|l| !l.trim().is_empty()) {
        let (name, want) = l.rsplit_once(' ').unwrap();
        let k = t.self_and_descendants(GateTree::ROOT).unwrap().into_iter().find(|&k| t.name(k).ok() == Some(name)).unwrap();
        assert_eq!(app.session.count(0, k), want.parse::<usize>().unwrap(), "{name}");
    }
    // one undo step takes the whole strategy back
    app.run_tool("undo", &j(r#"{"sample":0}"#));
    assert!(app.session.tree(0).children(GateTree::ROOT).unwrap().is_empty());
}

/// Plan D5: a walk of one detector over six voltages, the same dim bead each time (signal ~ V^7 over fixed noise),
/// read through the tool from each file's $PnV; one file with no voltage is named, not used.
#[test]
fn voltage_walk_reads_pnv_and_finds_the_plateau() {
    let mut rng = sf_core::rng::Rng::new(9);
    let mut gauss = move || {
        let (u, v) = (rng.next_f64().max(1e-300), rng.next_f64());
        ((-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()) as f32
    };
    let mut app = App::new();
    for volts in ["400", "450", "500", "550", "600", "650", "700", ""] {
        let v: f64 = volts.parse().unwrap_or(500.0);
        let signal = (200.0 * (v / 400.0).powi(7)) as f32;
        let ev: Vec<f32> = (0..5_000).flat_map(|_| [50_000.0, signal * (1.0 + 0.04 * gauss()) + 40.0 * gauss()]).collect();
        let mut s = LoadedSample::synthetic(&format!("walk_{}.fcs", if volts.is_empty() { "none" } else { volts }), &["FSC-A", "PE-A"], vec![262_144.0; 2], ev);
        for (k, val) in [("$PAR", "2"), ("$P1N", "FSC-A"), ("$P2N", "PE-A"), ("$P1V", "300"), ("$P2V", volts)] {
            if !val.is_empty() {
                s.keywords.insert(k.into(), val.into());
            }
        }
        app.session.add_sample(s);
    }
    app.set_headless();
    let r = app.run_tool("voltage_walk", &j(r#"{"channel":"PE-A"}"#));
    assert!(!r.is_error, "{}", r.text);
    assert!(r.text.contains("Minimum voltage on the plateau: 600 V."), "{}", r.text);
    assert!(r.text.contains("Not used: 7 (walk_none.fcs: no $PnV for PE-A)"), "{}", r.text);
    // the electronic noise put in was 40; the median (200 at 400 V, 7th power) reaches 400 at 442 V
    let num = |key: &str| -> f64 { r.text.split(key).nth(1).and_then(|s| s.trim_start().split(' ').next()).and_then(|s| s.parse().ok()).unwrap_or(f64::NAN) };
    assert!((num("Electronic noise SDen") - 40.0).abs() < 2.0 && (num("Median reaches 10 x SDen at:") - 442.0).abs() < 6.0, "{}", r.text);
    // a walk over two voltages says why it cannot recommend one
    let two = app.run_tool("voltage_walk", &j(r#"{"channel":"PE-A","samples":[0,1]}"#));
    assert!(!two.is_error && two.text.contains("No voltage can be recommended") && two.text.contains("at least 3"), "{}", two.text);
}

/// Five dyes on one antigen: the stain index that was put in comes back, the unstained tube sets the cut, and grades
/// appear only when the caller says the antigen is the same.
#[test]
fn an_agent_ranks_dyes_by_stain_index_and_plans_an_acquisition() {
    let mut rng = Rng::new(17);
    let mut normal = move || {
        let (u, v) = (rng.next_f64().max(1e-300), rng.next_f64());
        (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
    };
    let dets = ["FITC-A", "PE-A", "APC-A", "BV421-A", "BV711-A"];
    let chans: Vec<&str> = std::iter::once("FSC-A").chain(dets).collect();
    let mut app = App::new();
    // negatives 100 +- 50, positives at 100 + 100 x SI
    let si = [20.0, 200.0, 60.0, 400.0, 30.0];
    for tube in 0..6usize {
        let ev: Vec<f32> = (0..6_000).flat_map(|i| {
            let mut row = vec![50_000.0f32];
            row.extend((0..5).map(|k| (100.0 + 50.0 * normal() + if k == tube && i % 2 == 0 { 100.0 * si[k] * (1.0 + 0.1 * normal()) } else { 0.0 }) as f32));
            row
        }).collect();
        let name = if tube == 5 { "Unstained.fcs".to_string() } else { format!("CD4 {}.fcs", dets[tube].trim_end_matches("-A")) };
        app.session.add_sample(LoadedSample::synthetic(&name, &chans, vec![262_144.0; 6], ev));
    }
    app.set_headless();
    let (rows, left) = app.stain_rows(&j(r#"{"same_antigen":true}"#)).unwrap();
    assert!(left.is_empty() && rows.len() == 5, "{left:?}");
    for r in &rows {
        let k = dets.iter().position(|d| *d == r.channel).unwrap();
        assert!((r.sep.stain_index / si[k] - 1.0).abs() < 0.08 && r.from_unstained, "{r:?}");
        assert!((r.sep.separation_index.unwrap() / r.sep.stain_index - 2.0).abs() < 0.12, "{r:?}");
    }
    assert_eq!(rows.iter().map(|r| (r.channel.as_str(), r.grade)).collect::<Vec<_>>(), [("BV421-A", Some(5)), ("PE-A", Some(4)), ("APC-A", Some(2)), ("BV711-A", Some(1)), ("FITC-A", Some(1))]);
    // a tube whose negatives are half-stained: its low index is flagged and not graded
    let ev: Vec<f32> = (0..6_000).flat_map(|i| {
        let mut row = vec![50_000.0f32; 6];
        for v in &mut row[1..] {
            *v = (100.0 + 50.0 * normal()) as f32;
        }
        row[2] = if i % 2 == 0 { 40_000.0 + 3_000.0 * normal() } else { 3_000.0 + 1_500.0 * normal() } as f32;
        row
    }).collect();
    app.session.add_sample(LoadedSample::synthetic("CD4 PE smear.fcs", &chans, vec![262_144.0; 6], ev));
    let ask = j(r#"{"unstained":5,"same_antigen":true,"controls":[{"sample":0,"detector":"FITC-A"},{"sample":2,"detector":"APC-A"},{"sample":3,"detector":"BV421-A"},{"sample":4,"detector":"BV711-A"},{"sample":1,"detector":"PE-A"},{"sample":6,"detector":"PE-A"}]}"#);
    let (rows, _) = app.stain_rows(&ask).unwrap();
    assert!(rows.iter().all(|r| r.unclean() == (r.sample == 6) && r.grade.is_none() == (r.sample == 6)), "{rows:?}");
    assert!(app.run_tool("stain_index", &ask).text.contains("Too low, do not use: PE-A ("));
    let t = app.run_tool("stain_index", &j("{}"));
    assert!(!t.is_error && !t.text.contains("brightness 5 of 5") && t.text.contains("same antigen on the same cells"), "{}", t.text);
    assert!(app.run_tool("stain_index", &j(r#"{"sample":0,"channel":"FITC-A","positive":["A"],"negative":["A"]}"#)).is_error);

    let p = app.run_tool("plan_acquisition", &j(r#"{"frequency_pct":0.01,"parent_pct":50,"events_per_second":10000}"#));
    assert!(!p.is_error && p.text.contains("400 events of the population, so 4,000,000 of its parent and 8,000,000 events in all") && p.text.contains("13 min"), "{}", p.text);
    assert!(app.run_tool("plan_acquisition", &j(r#"{"frequency_pct":0}"#)).is_error);
}

/// The real single stains: every control is found by its name and split at the unstained tube (numbers checked with numpy).
#[test]
fn stain_index_of_the_real_single_stains() {
    let dir = sf_fcs::test_assets().join("fcs/multi stain");
    if !dir.join("fitc alone.fcs").exists() {
        eprintln!("SKIPPED: fixtures missing");
        return;
    }
    let mut app = App::new();
    let files: Vec<std::path::PathBuf> = ["fitc alone", "pe alone", "apc alone", "AF700 alone", "bv421 alone", "bv711 alone", "unstained"].iter().map(|n| dir.join(format!("{n}.fcs"))).collect();
    app.load_files(&files);
    let r = app.run_tool("stain_index", &j("{}"));
    // PE and BV421: their negatives are far wider than the unstained tube's
    assert!(!r.is_error && r.text.contains("Too low, do not use: PE-A (13x), BV421-A (23x)"), "{}", r.text);
    let (rows, _) = app.stain_rows(&j("{}")).unwrap();
    for (det, si, sep) in [("FITC-A", 4.27, 7.91), ("APC-A", 3.99, 6.53), ("Alexa Fluor 700-A", 5.84, 11.62), ("BV421-A", 2.84, 9.66), ("BV711-A", 10.59, 17.43)] {
        let r = rows.iter().find(|r| r.channel == det).unwrap();
        assert!((r.sep.stain_index / si - 1.0).abs() < 0.01 && (r.sep.separation_index.unwrap() / sep - 1.0).abs() < 0.01, "{r:?}");
    }
    // under a quarter of the PE tube lies below the unstained cut, so it is split automatically
    assert!(rows.iter().any(|r| r.channel == "PE-A" && !r.from_unstained && r.unclean()));
}

/// Plan D6 through the tool: the options reach the fit and the answer says which model ran and how much was debris.
#[test]
fn run_cell_cycle_takes_the_model_options_and_reports_debris() {
    let mut rng = sf_core::rng::Rng::new(21);
    let mut ev: Vec<f32> = Vec::new();
    for _ in 0..40_000 {
        let u = rng.next_f64();
        let n = {
            let (a, b) = (rng.next_f64().max(1e-300), rng.next_f64());
            (-2.0 * a.ln()).sqrt() * (2.0 * std::f64::consts::PI * b).cos()
        };
        let dna = if u < 0.1 { -60.0 * (1.0 - rng.next_f64()).ln() } else if u < 0.6 { 200.0 + 9.0 * n } else if u < 0.8 { 400.0 + 16.0 * n } else { 200.0 + 200.0 * rng.next_f64() + 9.0 * n };
        ev.extend([50_000.0, dna as f32]);
    }
    let mut app = App::new();
    app.session.add_sample(LoadedSample::synthetic("dna.fcs", &["FSC-A", "DAPI-A"], vec![1024.0, 1024.0], ev));
    app.set_headless();
    let r = app.run_tool("run_cell_cycle", &j(r#"{"channel":"DAPI-A","free_ratio":true,"poisson_weights":true,"s_phase":"quadratic","debris":true}"#));
    assert!(!r.is_error, "{}", r.text);
    assert!(r.text.contains("Dean-Jett-Fox model with free G2/G1 ratio, Poisson weights, quadratic S, debris"), "{}", r.text);
    assert!(r.text.contains("of the cells; debris "), "{}", r.text);
    let plain = app.run_tool("run_cell_cycle", &j(r#"{"channel":"DAPI-A"}"#));
    assert!(!plain.is_error && plain.text.contains("(Dean-Jett-Fox model, ") && !plain.text.contains("debris "), "{}", plain.text);
}

/// Plan D8 through run_qc: a stretch of the run where one detector's signal moves is removed by method peacoqc,
/// and the kept events become the QC pass population in one undo step.
#[test]
fn run_qc_peacoqc_removes_an_unstable_stretch_and_gates_the_rest() {
    let mut rng = sf_core::rng::Rng::new(31);
    let mut normal = move || {
        let (u, v) = (rng.next_f64().max(1e-300), rng.next_f64());
        (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
    };
    let n = 60_000;
    let mut ev: Vec<f32> = Vec::with_capacity(n * 4);
    for i in 0..n {
        let drift = if (20_000..24_000).contains(&i) { 4.0 } else { 1.0 };
        ev.extend([i as f32 / 100.0, (60_000.0 + 8_000.0 * normal()) as f32, (2_000.0 * drift * (1.0 + 0.15 * normal())) as f32, (500.0 * (1.0 + 0.2 * normal())) as f32]);
    }
    let mut app = App::new();
    app.session.add_sample(LoadedSample::synthetic("run.fcs", &["Time", "FSC-A", "PE-A", "FITC-A"], vec![262_144.0; 4], ev));
    app.set_headless();
    let r = app.run_tool("run_qc", &j(r#"{"method":"peacoqc","create_gate":true}"#));
    assert!(!r.is_error, "{}", r.text);
    // the isolation tree (enough bins here) or the MAD step takes the moved stretch
    assert!(r.text.contains("by the isolation tree") || r.text.contains("unstable: PE-A"), "{}", r.text);
    let pass = app.node_at(0, &["QC pass".to_string()]).unwrap();
    let kept = app.session.count(0, pass);
    assert!((55_000..=56_500).contains(&kept), "kept {kept}: {}", r.text);
    let u = app.run_tool("undo", &j(r#"{"sample":0}"#));
    assert!(!u.is_error && app.node_at(0, &["QC pass".to_string()]).is_err(), "{}", u.text);
    let bad = app.run_tool("run_qc", &j(r#"{"method":"cleanall"}"#));
    assert!(bad.is_error && bad.text.contains("'score' (default), 'streamflow', 'peacoqc', 'flowai', 'flowcut' or 'flowclean'"), "{}", bad.text);
}

/// run_qc methods flowcut and flowclean: flowCut cleans the sharp burst in one detector and reports its tests;
/// flowClean says plainly why it cannot run on two fluorescence channels (too few phenotypes).
#[test]
fn run_qc_flowcut_and_flowclean_report_what_they_did() {
    let mut rng = sf_core::rng::Rng::new(33);
    let mut normal = move || {
        let (u, v) = (rng.next_f64().max(1e-300), rng.next_f64());
        (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
    };
    let n = 60_000;
    let mut ev: Vec<f32> = Vec::with_capacity(n * 4);
    for i in 0..n {
        let burst = if (30_000..31_000).contains(&i) { 6.0 } else { 1.0 };
        ev.extend([i as f32 / 1000.0, (60_000.0 + 8_000.0 * normal()) as f32, (2_000.0 * burst * (1.0 + 0.15 * normal())) as f32, (500.0 * (1.0 + 0.2 * normal())) as f32]);
    }
    let mut app = App::new();
    app.session.add_sample(LoadedSample::synthetic("run.fcs", &["Time", "FSC-A", "PE-A", "FITC-A"], vec![262_144.0; 4], ev));
    app.set_headless();
    let r = app.run_tool("run_qc", &j(r#"{"method":"flowcut","create_gate":true}"#));
    assert!(!r.is_error && r.text.contains("failed a test"), "{}", r.text);
    let pass = app.node_at(0, &["QC pass".to_string()]).unwrap();
    let kept = app.session.count(0, pass);
    assert!((58_000..=59_200).contains(&kept), "kept {kept}: {}", r.text);
    let c = app.run_tool("run_qc", &j(r#"{"method":"flowclean"}"#));
    assert!(!c.is_error && c.text.contains("not run: only") && c.text.contains("phenotypes"), "{}", c.text);
}

/// The QC screen's Cleaning view: the same mask as run_qc with the same method, the removed burst shaded in the
/// trace (events per second once $TIMESTEP says Time is in seconds), and every method draws in both themes.
#[test]
fn the_cleaning_view_shows_what_run_qc_removes_over_the_run() {
    let mut rng = sf_core::rng::Rng::new(33);
    let mut normal = move || {
        let (u, v) = (rng.next_f64().max(1e-300), rng.next_f64());
        (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
    };
    let n = 60_000;
    let mut ev: Vec<f32> = Vec::with_capacity(n * 4);
    for i in 0..n {
        let burst = if (30_000..31_000).contains(&i) { 6.0 } else { 1.0 };
        ev.extend([i as f32 / 1000.0, (60_000.0 + 8_000.0 * normal()) as f32, (2_000.0 * burst * (1.0 + 0.15 * normal())) as f32, (500.0 * (1.0 + 0.2 * normal())) as f32]);
    }
    let mut s = LoadedSample::synthetic("run.fcs", &["Time", "FSC-A", "PE-A", "FITC-A"], vec![262_144.0; 4], ev);
    s.keywords.insert("$TIMESTEP".into(), "1".into());
    let mut app = App::new();
    app.session.add_sample(s);
    app.set_headless();
    let r = app.run_tool("run_qc", &j(r#"{"method":"flowcut","create_gate":true}"#));
    assert!(!r.is_error, "{}", r.text);
    let kept_by_tool = app.session.count(0, app.node_at(0, &["QC pass".to_string()]).unwrap());
    app.qc.picked = Some(0);
    app.qc.clean_method = 2;
    app.qc_clean_picked();
    let done = app.qc_cleaned(0, 2).unwrap().clone().unwrap();
    let (keep, detail, trace) = (&done.keep, &done.detail, &done.trace);
    assert_eq!(keep.iter().filter(|k| **k).count(), kept_by_tool, "screen and run_qc agree: {detail}");
    assert!(trace.seconds && trace.x.len() == 300, "Time in seconds, 300 stretches");
    assert!((trace.rate[150] - 1000.0).abs() < 60.0, "1,000 events per second: {}", trace.rate[150]);
    // the burst (30-31 s) is the shaded part; stretches far from it keep everything
    let burst: Vec<usize> = (0..300).filter(|&b| (30.0..31.0).contains(&trace.x[b])).collect();
    assert!(burst.iter().all(|&b| trace.removed[b] > 0.5), "{:?}", burst.iter().map(|&b| trace.removed[b]).collect::<Vec<_>>());
    assert!(trace.removed[..120].iter().chain(&trace.removed[180..]).all(|&r| r == 0.0));
    let pe = &trace.channels.iter().find(|c| c.0 == "PE-A").unwrap().1;
    assert!(pe[burst[0]] > pe[100] + 1.0, "the burst shows in the PE-A medians");
    let ctx = egui::Context::default();
    app.set_module(Module::Qc);
    app.qc.view = qc_view::QcView::Cleaning;
    for method in 0..4 {
        app.qc.clean_method = method;
        app.qc_clean_picked();
        for dark in [false, true] {
            theme::apply(&ctx, dark);
            assert!(!frame(&mut app, &ctx).shapes.is_empty(), "method {method} drew nothing");
        }
    }
}

/// run_qc method flowai: a shift in one detector for events 20,000-24,000. StreamFLOW rules (default) remove only
/// that stretch; the paper's rules keep the longest stretch with no changepoint (24,000 onwards) and so also drop the
/// good events before the shift. Without $TIMESTEP the flow-rate check says why it did not run.
#[test]
fn run_qc_flowai_keeps_the_longest_stable_stretch() {
    let mut rng = sf_core::rng::Rng::new(32);
    let mut normal = move || {
        let (u, v) = (rng.next_f64().max(1e-300), rng.next_f64());
        (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
    };
    let n = 60_000;
    let mut ev: Vec<f32> = Vec::with_capacity(n * 4);
    for i in 0..n {
        let drift = if (20_000..24_000).contains(&i) { 4.0 } else { 1.0 };
        ev.extend([i as f32 / 1000.0, (60_000.0 + 8_000.0 * normal()) as f32, (2_000.0 * drift * (1.0 + 0.15 * normal())) as f32, (500.0 * (1.0 + 0.2 * normal())) as f32]);
    }
    let mut app = App::new();
    app.session.add_sample(LoadedSample::synthetic("run.fcs", &["Time", "FSC-A", "PE-A", "FITC-A"], vec![262_144.0; 4], ev));
    app.set_headless();
    let r = app.run_tool("run_qc", &j(r#"{"method":"flowai","create_gate":true}"#));
    assert!(!r.is_error && r.text.contains("StreamFLOW rules"), "{}", r.text);
    assert!(r.text.contains("flow rate not checked: no $TIMESTEP") && r.text.contains("changepoints in PE-A"), "{}", r.text);
    let pass = app.node_at(0, &["QC pass".to_string()]).unwrap();
    let kept = app.session.count(0, pass);
    // 4,000 shifted events (to the nearest 500-event bin) and about 1 % by the dynamic-range check
    assert!((54_500..=56_000).contains(&kept), "kept {kept}: {}", r.text);
    let r = app.run_tool("run_qc", &j(r#"{"method":"flowai","rules":"paper","create_gate":true}"#));
    assert!(!r.is_error && r.text.contains("the paper's rules") && r.text.contains("changepoints in PE-A"), "{}", r.text);
    let kept = app.session.count(0, pass);
    assert!((35_000..=36_000).contains(&kept), "kept {kept}: {}", r.text);
    assert!(app.run_tool("run_qc", &j(r#"{"method":"flowai","rules":"best"}"#)).is_error);
    let only_range = app.run_tool("run_qc", &j(r#"{"method":"flowai","checks":["range"]}"#));
    assert!(!only_range.is_error && !only_range.text.contains("signal"), "{}", only_range.text);
    let bad = app.run_tool("run_qc", &j(r#"{"method":"flowai","checks":["speed"]}"#));
    assert!(bad.is_error, "{}", bad.text);
}

/// Plan G4: a differentiation path where one marker falls and another rises; pseudotime from the high end of the
/// first orders them, the stages become populations in one undo step, and a missing root is refused.
#[test]
fn run_pseudotime_orders_a_trajectory_and_makes_stage_populations() {
    let mut rng = sf_core::rng::Rng::new(41);
    let normal = |r: &mut sf_core::rng::Rng| {
        let (u, v) = (r.next_f64().max(1e-300), r.next_f64());
        (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
    };
    let mut r2 = sf_core::rng::Rng::new(42);
    let mut ev: Vec<f32> = Vec::new();
    for _ in 0..6_000 {
        let t = rng.next_f64();
        // in arcsinh(x/150) units the path runs 5 -> 1 on PE and 1 -> 5 on APC, with a bend on FITC
        let pe = 150.0 * (5.0 - 4.0 * t + 0.15 * normal(&mut r2)).sinh();
        let apc = 150.0 * (1.0 + 4.0 * t + 0.15 * normal(&mut r2)).sinh();
        let fitc = 150.0 * (1.0 + 3.0 * (std::f64::consts::PI * t).sin() + 0.15 * normal(&mut r2)).sinh();
        ev.extend([50_000.0, pe as f32, apc as f32, fitc as f32]);
    }
    let mut app = App::new();
    app.session.add_sample(LoadedSample::synthetic("path.fcs", &["FSC-A", "PE-A", "APC-A", "FITC-A"], vec![262_144.0; 4], ev));
    app.set_headless();
    let r = app.run_tool("run_pseudotime", &j(r#"{"markers":["PE-A","APC-A","FITC-A"],"root_marker":"PE-A","root_end":"high","create_populations":true}"#));
    assert!(!r.is_error, "{}", r.text);
    let rho = |m: &str| -> f64 { r.text.lines().find(|l| l.trim_start().starts_with(m)).and_then(|l| l.split_whitespace().last()).and_then(|v| v.parse().ok()).unwrap() };
    assert!(rho("PE-A") < -0.95 && rho("APC-A") > 0.95, "{}", r.text);
    let pops: Vec<usize> = (1..=5).map(|k| app.session.count(0, app.node_at(0, &[format!("Pseudotime {k}")]).unwrap())).collect();
    assert_eq!(pops.iter().sum::<usize>(), 6_000, "{pops:?}");
    assert!(pops.iter().all(|&c| c == 1_200), "{pops:?}");
    let u = app.run_tool("undo", &j(r#"{"sample":0}"#));
    assert!(!u.is_error && app.node_at(0, &["Pseudotime 1".to_string()]).is_err(), "{}", u.text);
    let no_root = app.run_tool("run_pseudotime", &j(r#"{"markers":["PE-A","APC-A"]}"#));
    assert!(no_root.is_error && no_root.text.contains("give the root"), "{}", no_root.text);
}
// ---- Activity and Jobs (the bottom dock's tabs) ----------------------------------------------------

/// One agent call the way the window's inbox runs it: numbered, run under its step, logged with what it changed.
fn agent_call(app: &mut App, tool: &str, input: &str) -> crate::assist::ToolOutput {
    let seq = app.session.undo_seq();
    let step = Some(app.agent.next_step());
    let out = crate::jobs::with_origin(step, || app.run_tool(tool, &j(input)));
    app.log_agent(tool, input, &out, seq);
    out
}

fn two_samples() -> App {
    let mut app = app_with_sample();
    let mut rng = Rng::new(5);
    let events = (0..1000).flat_map(|_| [(rng.next_f64() * 200_000.0) as f32, (rng.next_f64() * 100_000.0) as f32, 1.0, 2.0]).collect();
    app.session.add_sample(LoadedSample::synthetic("u.fcs", &["FSC-A", "SSC-A", "CD3-A", "CD4-A"], vec![262_144.0; 4], events));
    app
}

/// Every piece of text drawn in a frame.
fn drawn_text(out: &egui::FullOutput) -> Vec<String> {
    fn walk(s: &egui::Shape, acc: &mut Vec<String>) {
        match s {
            egui::Shape::Text(t) => acc.push(t.galley.text().to_string()),
            egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, acc)),
            _ => {}
        }
    }
    let mut acc = Vec::new();
    for c in &out.shapes {
        walk(&c.shape, &mut acc);
    }
    acc
}

const CELLS: &str = r#"{"sample":0,"parent":[],"name":"Cells","type":"rectangle","x_channel":"FSC-A","y_channel":"SSC-A","x_min":0,"x_max":100000,"y_min":0,"y_max":50000}"#;
const SMALL: &str = r#"{"sample":0,"parent":["Cells"],"name":"Small","type":"interval","x_channel":"FSC-A","x_min":0,"x_max":30000}"#;
const OTHER: &str = r#"{"sample":1,"parent":[],"name":"Big","type":"interval","x_channel":"FSC-A","x_min":100000,"x_max":200000}"#;

#[test]
fn agent_steps_are_numbered_with_their_kind_and_the_samples_they_changed() {
    let mut app = two_samples();
    assert!(!agent_call(&mut app, "create_gate", CELLS).is_error);
    assert!(!agent_call(&mut app, "get_gating_tree", "{}").is_error);
    assert!(!agent_call(&mut app, "create_gate", OTHER).is_error);
    let rows: Vec<(usize, &str, crate::assist::modes::Kind, Vec<(usize, usize)>)> = app.ai.activity.iter().map(|a| (a.n, a.command.as_str(), a.kind, a.touched.clone())).collect();
    use crate::assist::modes::Kind;
    assert_eq!(rows, vec![(1, "create_gate", Kind::Edit, vec![(0, 1)]), (2, "get_gating_tree", Kind::Read, vec![]), (3, "create_gate", Kind::Edit, vec![(1, 1)])]);
    assert_eq!(app.agent_line().as_deref(), Some("Agent · step 3 create_gate"));
    // wait_for_job polls job_status every second: one row, not one per poll
    agent_call(&mut app, "job_status", r#"{"job":"x"}"#);
    agent_call(&mut app, "job_status", r#"{"job":"x"}"#);
    assert_eq!(app.ai.activity.len(), 4);
    assert_eq!(app.agent.next_step(), 5);
}

#[test]
fn undoing_a_step_takes_later_steps_on_the_same_samples_with_it_and_restore_puts_the_tree_back() {
    let mut app = two_samples();
    agent_call(&mut app, "create_gate", CELLS); // 1, sample 0
    agent_call(&mut app, "get_gating_tree", "{}"); // 2, reads only
    agent_call(&mut app, "create_gate", OTHER); // 3, sample 1
    agent_call(&mut app, "create_gate", SMALL); // 4, sample 0, under step 1's gate
    assert!(app.undo_plan(2).is_none(), "a read changed nothing");
    let plan = app.undo_plan(1).unwrap();
    assert_eq!((plan.steps.clone(), plan.pops.clone(), plan.by_hand), (vec![1, 4], vec![(0, 2)], 0), "step 4 depends on it, step 3 does not");
    let before = format!("{:?}", app.session.tree(0));
    assert!(app.undo_step(1));
    assert!(app.session.tree(0).find(&["Cells"]).is_none());
    assert!(app.session.tree(1).find(&["Big"]).is_some(), "the other sample keeps step 3");
    assert!(app.ai.activity.iter().filter(|a| a.undone).map(|a| a.n).eq([1, 4]));
    assert!(app.status.contains("Undid step 1 and 1 later step"), "{}", app.status);
    assert!(app.undo_plan(1).is_none(), "already undone");
    assert_eq!(app.restore_blocked(1), None);
    assert!(app.restore_step(1));
    assert_eq!(format!("{:?}", app.session.tree(0)), before, "the gating tree is back exactly");
    assert!(app.ai.activity.iter().all(|a| !a.undone));
    // undone again after the restore, it still takes both
    assert_eq!(app.undo_plan(1).unwrap().pops, vec![(0, 2)]);
}

#[test]
fn a_change_by_hand_is_counted_and_a_new_edit_blocks_restore() {
    let mut app = two_samples();
    agent_call(&mut app, "create_gate", CELLS);
    app.run_tool("create_gate", &j(SMALL)); // the user's own change, not an agent step
    let plan = app.undo_plan(1).unwrap();
    assert_eq!((plan.pops.clone(), plan.by_hand), (vec![(0, 2)], 1));
    assert!(app.undo_step(1));
    assert!(app.status.contains("1 change made by hand"), "{}", app.status);
    app.run_tool("create_gate", &j(r#"{"sample":0,"parent":[],"name":"New","type":"interval","x_channel":"FSC-A","x_min":0,"x_max":5000}"#));
    assert!(app.restore_blocked(1).unwrap().contains("redo history is gone"));
    assert!(!app.restore_step(1));
    assert!(app.session.tree(0).find(&["Cells"]).is_none(), "nothing was redone");
    // undone with Ctrl+Z instead of the tab: Restore points at Ctrl+Y
    agent_call(&mut app, "create_gate", OTHER);
    assert!(app.session.undo(1));
    assert!(app.restore_blocked(2).unwrap().contains("Ctrl+Y"));
}

#[test]
fn every_screen_has_activity_and_jobs_in_its_bottom_dock() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    app.open_tab(0, GateTree::ROOT).unwrap();
    agent_call(&mut app, "create_gate", CELLS);
    let all: Vec<Module> = Module::GROUPS.iter().flat_map(|(_, i)| i.iter().copied()).collect();
    for m in all {
        app.set_module(m);
        settle(&mut app, &ctx);
        let own = app.own_bottom();
        assert_eq!(app.bottom_tab(), if own.is_some() { agent_dock::Tab::Own } else { agent_dock::Tab::Activity }, "{m:?}");
        app.open_activity(None);
        frame(&mut app, &ctx);
        let text = drawn_text(&frame(&mut app, &ctx));
        assert!(text.iter().any(|t| t == "Activity (1)"), "{m:?} has no Activity tab: {text:?}");
        assert!(text.iter().any(|t| t == "Jobs" || t.starts_with("Jobs (")), "{m:?} has no Jobs tab");
        assert!(text.iter().any(|t| t.contains("create_gate")), "{m:?} does not list the step");
        if let Some(title) = own {
            assert!(text.iter().any(|t| t == title), "{m:?} lost its own bottom tab {title}");
        }
    }
    // the workstation's own bottom panel is still what it opens on
    let mut fresh = app_with_sample();
    fresh.set_module(Module::Workstation);
    assert_eq!(fresh.own_bottom(), Some("Statistics table"));
    assert_eq!(fresh.bottom_tab(), agent_dock::Tab::Own);
}

#[test]
fn the_agent_badge_opens_activity_and_says_the_session_mode() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    let text = drawn_text(&frame(&mut app, &ctx));
    let idle = if app.ai.enabled { "Agent" } else { "Agent off" };
    assert!(text.iter().any(|t| t == idle), "{text:?}");
    agent_call(&mut app, "create_gate", CELLS);
    app.agent.mode = Some(crate::assist::modes::Mode::Audit);
    app.open_activity(Some(1));
    frame(&mut app, &ctx);
    let text = drawn_text(&frame(&mut app, &ctx));
    assert!(text.iter().any(|t| t.contains("1 step")), "the badge counts steps: {text:?}");
    assert!(text.iter().any(|t| t == "Session mode: audit"), "{text:?}");
    assert!(text.iter().any(|t| t.contains("Undo this step")), "the selected step offers undo");
}

#[test]
fn an_agents_analysis_replays_on_other_data_from_its_saved_log() {
    use sf_core::json::Json;
    let mut app = app_with_sample();
    app.ai.client = Some("test-agent 1.0".into());
    agent_call(&mut app, "create_gate", CELLS);
    agent_call(&mut app, "set_marker", r#"{"channel":"CD3-A","marker":"CD3"}"#);
    agent_call(&mut app, "create_gate", r#"{"sample":0,"parent":["Cells"],"name":"CD3+","type":"interval","x_channel":"CD3","x_min":10000,"x_max":20000}"#);
    agent_call(&mut app, "population_stats", r#"{"populations":[["Cells"]],"metrics":["count"]}"#);
    assert!(agent_call(&mut app, "create_gate", r#"{"parent":["Nope"],"name":"X","type":"interval","x_channel":"CD3","x_min":0,"x_max":1}"#).is_error);
    let dir = std::env::temp_dir().join(format!("sf-replay-{}", crate::assist::bridge::new_token()));
    std::fs::create_dir_all(&dir).unwrap();
    let log = dir.join("run1.md");
    let path = Json::Str(log.display().to_string()).write();
    let saved = agent_call(&mut app, "save_analysis_log", &format!(r#"{{"path":{path}}}"#));
    assert!(!saved.is_error, "{}", saved.text);
    let text = std::fs::read_to_string(&log).unwrap();
    assert!(text.contains(crate::assist::replay::FENCE) && text.contains("AI agents in this session (as their MCP clients named themselves): test-agent 1.0"), "{text}");
    let listed = app.run_tool("read_analysis_steps", &j(&format!(r#"{{"path":{path}}}"#)));
    let steps = listed.data.as_ref().and_then(|d| d.get("steps")).and_then(Json::as_arr).map(|a| a.len());
    assert_eq!(steps, Some(5), "every agent call but the log itself: {}", listed.text);
    assert_eq!(app.workspace_document().get("agent_steps").and_then(Json::as_arr).map(|a| a.len()), Some(5), "the workspace keeps them too");
    // other data (another seed), replayed headless as `streamflow run --steps run1.md` does
    let mut other = App::new();
    let mut rng = Rng::new(9);
    let events = (0..2500).flat_map(|_| [(rng.next_f64() * 200_000.0) as f32, (rng.next_f64() * 100_000.0) as f32, (rng.next_f64() * 20_000.0 - 500.0) as f32, (rng.next_f64() * 20_000.0 - 500.0) as f32]).collect();
    other.session.add_sample(LoadedSample::synthetic("u.fcs", &["FSC-A", "SSC-A", "CD3-A", "CD4-A"], vec![262_144.0; 4], events));
    let cmds = crate::cli::parse_run(&[format!("--steps"), log.display().to_string()]).unwrap().1;
    let (out, code) = crate::cli::run_commands(&mut other, &cmds, None, None);
    assert_eq!(code, 0, "{out}");
    assert!(other.session.tree(0).find(&["Cells", "CD3+"]).is_some(), "the gates are made again on the new sample, the marker named first: {out}");
    assert_eq!(other.session.marker("CD3-A").map(|m| m.to_string()), Some("CD3".to_string()));
    assert!(out.contains("3 ran, 0 failed, 2 skipped") && out.contains("skipped: it failed when it was first run") && out.contains("then: ") && out.contains("now: "), "{out}");
    // a replay with 'files' needs an empty workspace (sample numbers count from the first file)
    let again = other.run_tool("replay_analysis", &j(&format!(r#"{{"path":{path},"files":["C:/x.fcs"]}}"#)));
    assert!(again.is_error && again.text.contains("empty workspace"), "{}", again.text);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ask_before_each_change_holds_an_agents_changes_until_the_user_decides() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    let dir = std::env::temp_dir().join(format!("sf-propose-{}", crate::assist::bridge::new_token()));
    let server = crate::assist::bridge::Server::start_in(app.ai.hub(), Some(dir.clone())).unwrap();
    // the session asks before each change: the gate is held, a look is not
    let d2 = dir.clone();
    let agent = std::thread::spawn(move || {
        let mut c = crate::assist::bridge::Client::connect(Some(d2)).unwrap();
        c.mode = Some(crate::assist::modes::Mode::Propose);
        c.client_info = Some("test-agent 1.0".into());
        let held = c.call("create_gate", &j(CELLS)).unwrap();
        let look = c.call("get_overview", &j("{}")).unwrap();
        (held, look)
    });
    while !agent.is_finished() {
        frame(&mut app, &ctx);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let (held, look) = agent.join().unwrap();
    assert_eq!(crate::assist::mcp::pending_proposal(&held), Some(1.0), "{}", held.text);
    assert!(!look.is_error && look.data.is_some(), "a look goes ahead, with its numbers: {}", look.text);
    assert!(app.session.tree(0).find(&["Cells"]).is_none(), "nothing changed before the user decided");
    assert_eq!(app.pending_proposals(), 1);
    // the window waits behind the badge until it is opened
    assert!(!app.proposals.shown && drawn_text(&frame(&mut app, &ctx)).iter().any(|t| t == "1 waiting"));
    app.proposals.shown = true;
    frame(&mut app, &ctx); // a new window is measured in its first frame and drawn in the next
    let text = drawn_text(&frame(&mut app, &ctx));
    assert!(text.iter().any(|t| t == "An AI agent asks to make a change") && text.iter().any(|t| t == "Accept") && text.iter().any(|t| t.contains("test-agent 1.0")), "{text:?}");
    // the agent's server asks; the user accepts; the next ask returns the command's own answer
    let status = app.proposal_request(&j(r#"{"proposal":1}"#));
    assert_eq!(status.data.as_ref().and_then(|d| d.get("state")).and_then(sf_core::json::Json::as_str), Some("pending"));
    assert!(app.decide_proposal(1, true));
    assert!(app.session.tree(0).find(&["Cells"]).is_some() && app.session.can_undo(0), "accepted: run, one undo step");
    let done = app.proposal_request(&j(r#"{"proposal":1}"#));
    assert!(!done.is_error && done.text.contains("accepted") && done.text.contains("Cells"), "{}", done.text);
    assert!(!app.decide_proposal(1, false), "decided once");
    // the user's own switch holds changes from any session; a rejection carries the reason and changes nothing
    app.set_ask_first(true);
    let held = app.maybe_hold("delete_population", &j(r#"{"population":["Cells"]}"#), None, Some("test-agent 1.0".into())).expect("held by the user's switch");
    assert!(held.text.contains("proposal 2"));
    app.proposals.list.iter_mut().find(|p| p.id == 2).unwrap().reason = "keep the cells gate".into();
    assert!(app.decide_proposal(2, false));
    assert!(app.session.tree(0).find(&["Cells"]).is_some(), "rejected: nothing removed");
    let no = app.proposal_request(&j(r#"{"proposal":2}"#));
    assert!(no.is_error && no.text.contains("rejected") && no.text.contains("keep the cells gate"), "{}", no.text);
    // a pending proposal the agent withdraws can no longer be accepted
    app.maybe_hold("rename_population", &j(r#"{"population":["Cells"],"new_name":"X"}"#), None, None).unwrap();
    assert!(app.proposal_request(&j(r#"{"proposal":3,"withdraw":true}"#)).text.contains("withdrawn"));
    assert!(!app.decide_proposal(3, true) && app.session.tree(0).find(&["X"]).is_none());
    // both decisions and the agent's name are in the Analysis Log
    let log: Vec<&str> = app.journal.iter().map(|(_, m)| m.as_str()).collect();
    assert!(log.iter().any(|m| m.starts_with("User accepted proposal 1 from the AI agent (test-agent 1.0)")), "{log:?}");
    assert!(log.iter().any(|m| m.starts_with("Agent (test-agent 1.0) · create_gate")), "{log:?}");
    assert!(log.iter().any(|m| m.starts_with("User rejected proposal 2") && m.contains("keep the cells gate")), "{log:?}");
    app.set_ask_first(false);
    assert!(app.maybe_hold("create_gate", &j(CELLS), None, None).is_none(), "switched off: applied at once");
    server.stop();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_range_gate_dialog_shows_the_count_before_the_gate_is_made_refuses_bad_settings_and_warns_on_a_negative_median() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    let two = |app: &mut App| {
        frame(app, &ctx);
        drawn_text(&frame(app, &ctx))
    };
    // top 10 % of CD3-A: the preview counts 300 of 3,000 and the gate made keeps the same events
    app.range_dlg = Some(super::range_gate::Dlg::new(0, GateTree::ROOT, "CD3-A"));
    let text = two(&mut app);
    assert!(text.iter().any(|t| t == "Range gate from percentiles") && text.iter().any(|t| t.starts_with("300 events · 10.00 % of the parent")), "{text:?}");
    app.range_dlg.as_mut().unwrap().lo = 95.0;
    app.range_dlg.as_mut().unwrap().hi = 90.0;
    let text = two(&mut app);
    assert!(text.iter().any(|t| t == "The From percentile must be below the To percentile."), "{text:?}");
    app.range_dlg.as_mut().unwrap().hi = 100.0;
    two(&mut app);
    let name = app.range_dlg.as_ref().unwrap().name.clone();
    assert_eq!(name, "CD3 P95-P100");
    // Make gate, as the button does
    let d = app.range_dlg.take().unwrap();
    let scale = app.scale_of(0, "CD3-A");
    let n = app.session.add_percentile_gate(0, GateTree::ROOT, &d.chan, &scale, d.lo, d.hi, &name).unwrap();
    assert_eq!(app.session.count(0, n), 150);
    // a tethered gate on a channel whose median is below zero: the dialog says the edge moved down
    let mut rng = Rng::new(5);
    let events = (0..2000).flat_map(|_| [(rng.next_f64() * 200_000.0) as f32, (rng.next_f64() * 40.0 - 52.0) as f32]).collect();
    app.session.add_sample(LoadedSample::synthetic("neg.fcs", &["FSC-A", "BV421-A"], vec![262_144.0; 2], events));
    let mut d = super::range_gate::Dlg::new(1, GateTree::ROOT, "BV421-A");
    d.tethered = true;
    app.range_dlg = Some(d);
    let text = two(&mut app);
    assert!(text.iter().any(|t| t.contains("at or below zero moves the edge down")), "{text:?}");
    assert!(text.iter().any(|t| t == "Make gate"), "{text:?}");
}

#[test]
fn a_waiting_change_stays_behind_its_badge_and_can_go_to_the_activity_panel() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    app.set_ask_first(true);
    app.maybe_hold("create_gate", &j(CELLS), None, Some("test-agent 1.0".into())).expect("held");
    let two = |app: &mut App| { frame(app, &ctx); drawn_text(&frame(app, &ctx)) };
    let title = |t: &Vec<String>| t.iter().any(|t| t == "An AI agent asks to make a change");
    // it never opens over the graphs by itself: the badge says a change waits
    let text = two(&mut app);
    assert!(!title(&text) && text.iter().any(|t| t == "1 waiting"), "{text:?}");
    app.proposals.shown = true;
    let text = two(&mut app);
    assert!(title(&text) && text.iter().any(|t| t == "Review in the Activity panel") && text.iter().any(|t| t == "1 waiting"), "{text:?}");
    app.maybe_hold("rename_population", &j(r#"{"population":["Cells"],"new_name":"X"}"#), None, None).unwrap();
    assert!(title(&two(&mut app)), "an open window stays open for the next change");
    // "Review in the Activity panel": no window; the cards, with Accept, are in the Activity panel
    app.proposals.docked = true;
    app.open_activity(None);
    let text = two(&mut app);
    assert!(!title(&text), "docked: no floating window");
    assert!(text.iter().any(|t| t == "Waiting for you") && text.iter().any(|t| t == "Accept") && text.iter().any(|t| t == "Show as a window"), "{text:?}");
    assert!(app.decide_proposal(1, true) && app.session.tree(0).find(&["Cells"]).is_some());
    app.set_ask_first(false);
}

#[test]
fn the_session_mode_and_steps_arrive_over_the_local_link() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    let dir = std::env::temp_dir().join(format!("sf-mode-{}", crate::assist::bridge::new_token()));
    let server = crate::assist::bridge::Server::start_in(app.ai.hub(), Some(dir.clone())).unwrap();
    let d2 = dir.clone();
    let client = std::thread::spawn(move || {
        let mut c = crate::assist::bridge::Client::connect(Some(d2)).unwrap();
        c.mode = Some(crate::assist::modes::Mode::Targeted);
        c.call("create_gate", &j(CELLS)).unwrap()
    });
    while !client.is_finished() {
        frame(&mut app, &ctx);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(!client.join().unwrap().is_error);
    assert_eq!(app.agent.mode, Some(crate::assist::modes::Mode::Targeted));
    let a = app.ai.activity.last().unwrap();
    assert_eq!((a.n, a.touched.clone()), (1, vec![(0, 1)]));
    assert!(app.undo_step(1) && app.session.tree(0).find(&["Cells"]).is_none(), "an agent step over the link undoes from the tab");
    server.stop();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn block_states_and_provenance_tags_draw_and_link_to_their_step() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    agent_call(&mut app, "create_gate", CELLS);
    let mut retry = false;
    let out = ctx.run(egui::RawInput { screen_rect: Some(screen()), ..Default::default() }, |c| {
        egui::CentralPanel::default().show(c, |ui| {
            for b in [agent_dock::Block::Loading("Running run_qc"), agent_dock::Block::Empty("Load a file first"), agent_dock::Block::Zero("No events"), agent_dock::Block::Error("bad channel")] {
                retry |= agent_dock::block_state(ui, b);
            }
            app.prov_tag(ui, "create_gate", None, None, None);
            app.prov_tag(ui, "run_clustering", Some("10:02"), Some("FlowSOM"), Some("k-means"));
            agent_dock::no_engine_tag(ui);
            agent_dock::predicted_word(ui, true);
        });
    });
    assert!(!retry);
    let text = drawn_text(&out);
    for want in ["Running run_qc", "Load a file first", "No events", "bad channel", "Retry", "create_gate · step 1", "run_clustering · 10:02 · FlowSOM → k-means", "no engine", "PREDICTED"] {
        assert!(text.iter().any(|t| t == want), "missing {want}: {text:?}");
    }
    let row = agent_dock::JobRow { time: String::new(), label: "x".into(), by: None, secs: 1.0, result: String::new(), ok: true, requested: Some("FlowSOM".into()), actual: Some("k-means".into()) };
    assert!(row.fell_back());
}

/// Plan fuse step 3: the QC screen shows run_qc's numbers (score, margin, flow rate, slices, cause), lowest score
/// first; its QC pass gate holds the events run_qc's create_gate keeps; the Instrument dock is fcs_diagnostics'
/// text; the Levey-Jennings view is levey_jennings' target, SD and rejected runs; a view that cannot run says why.
#[test]
fn the_qc_screen_shows_the_qc_tools_numbers() {
    let make = || {
        let mut app = App::new();
        let mut rng = Rng::new(31);
        for s in 0..3 {
            let mut ev: Vec<f32> = Vec::new();
            let mut i = 0;
            while ev.len() / 3 < 20_000 {
                let t = rng.next_f64() * 1000.0;
                i += 1;
                if s == 1 && (400.0..450.0).contains(&t) && i % 10 != 0 {
                    continue;
                }
                let fsc = if s == 1 && rng.next_f64() < 0.02 { 262_143.9 } else { 50_000.0 + 5000.0 * rng.next_f64() };
                ev.extend([fsc as f32, (1000.0 * (0.8 + 0.4 * rng.next_f64()) + 30.0 * s as f64) as f32, t as f32]);
            }
            app.session.add_sample(LoadedSample::synthetic(&format!("q{s}.fcs"), &["FSC-A", "CD3-A", "Time"], vec![262_144.0, 262_144.0, 1000.0], ev));
        }
        app.set_headless();
        app
    };
    let mut tool = make();
    let r = tool.run_tool("run_qc", &j(r#"{"create_gate":true}"#));
    assert!(!r.is_error, "{}", r.text);
    let mut app = make();
    let ctx = egui::Context::default();
    app.set_module(Module::Qc);
    frame(&mut app, &ctx);
    assert_eq!(app.qc_view_reason(qc_view::QcView::Library), Some("Needs an unmixing model (Spectral Unmixing) to compare with a saved library"));
    assert!(app.qc_view_reason(qc_view::QcView::LeveyJennings).is_none() && app.qc_view_reason(qc_view::QcView::Limits).is_none());
    app.qc.rule = super::qc_run::SCORE;
    app.run_qc_screen();
    app.qc.runs_kept.make_all = true;
    until_idle(&mut app, &ctx);
    let order: Vec<usize> = app.qc.scores.iter().map(|s| s.0).collect();
    assert_eq!(order[0], 1, "lowest score first: {order:?}");
    assert!(app.qc.scores.windows(2).all(|w| w[0].1.score <= w[1].1.score));
    assert_eq!(app.qc.picked, Some(0), "the file looked at stays");
    app.qc.picked = Some(1);
    for (si, q) in &app.qc.scores {
        let line = r.text.lines().find(|l| l.trim_start().starts_with(&format!("sample {si} "))).unwrap();
        let slices = if q.slow + q.fast > 0 { format!(" ({} slow / {} fast slices)", q.slow, q.fast) } else { String::new() };
        let want = format!("score {:.0}; margin {:.2}%, flow rate {:.2}%{slices}", q.score, 100.0 * q.margin, 100.0 * q.flow);
        assert!(line.contains(&want) && line.contains(&format!("main cause: {}", q.cause)), "screen {want} / {} vs tool {line}", q.cause);
        let (a, b) = (app.session.tree(*si).find(&["QC pass"]).unwrap(), tool.session.tree(*si).find(&["QC pass"]).unwrap());
        assert_eq!(app.session.count(*si, a), tool.session.count(*si, b), "QC pass of sample {si}");
        assert!(q.keep.is_empty(), "the masks are dropped once used");
    }
    // every view draws, in both themes
    for v in qc_view::QcView::ALL {
        if app.qc_view_reason(v).is_none() {
            app.qc.view = v;
            for _ in 0..2 {
                assert!(!frame(&mut app, &ctx).shapes.is_empty(), "{v:?} drew nothing");
            }
        }
    }
    app.qc.view = qc_view::QcView::Score;
    // the Instrument dock starts folded (as in the demo); its text is made when it is drawn
    app.set_dock(super::docks::Side::Right, true);
    frame(&mut app, &ctx);
    frame(&mut app, &ctx);
    let d = tool.run_tool("fcs_diagnostics", &j(r#"{"sample":1}"#));
    assert_eq!(app.qc.diag_text(), Some((1, d.text.as_str())), "the Instrument dock is fcs_diagnostics");
    // Levey-Jennings over the three runs, median of CD3-A on All Events
    let lj = app.lj_report(&[0, 1, 2], &[], &["CD3-A".to_string()], false, 3).unwrap();
    let t = tool.run_tool("levey_jennings", &j(r#"{"samples":[0,1,2],"population":[],"channels":["CD3-A"]}"#));
    assert!(!t.is_error, "{}", t.text);
    let c = &lj.channels[0];
    assert!(t.text.contains(&format!("target {} +/- {} (CV {:.1}%)", assistant_tools::fmt_val(c.mean), assistant_tools::fmt_val(c.sd), 100.0 * c.sd / c.mean.abs())), "{}", t.text);
    assert_eq!(lj.rejected.is_empty(), t.text.contains("No run is rejected."));
}

/// Plan fuse step 4: the Compensation panels show compute_compensation's controls, condition number and spreading
/// (the screen's Compute runs the tool itself); the Spectral Models tab is compare_unmixing's table and its Panel
/// diagnostics tab is check_panel's dyes and measured spillover.
#[test]
fn the_compensation_and_spectral_panels_show_the_tools_numbers() {
    let gated = || {
        let mut app = comp_app();
        app.set_headless();
        app.run_tool("create_gate", &j(r#"{"sample":0,"parent":[],"name":"Cells","type":"interval","x_channel":"FSC-A","x_min":40000,"x_max":60000,"apply_to":"all_samples"}"#));
        app
    };
    let mut app = gated();
    app.comp.quick_pop = vec!["Cells".into()];
    app.comp.method = 0;
    let input = app.comp_compute_input();
    app.comp_compute();
    let mut tool = gated();
    let t = tool.run_tool("compute_compensation", &input);
    assert!(!t.is_error, "{}", t.text);
    let r = app.comp.report.clone().expect("the screen keeps the tool's report");
    assert_eq!(r.method, "refined");
    assert_eq!(app.comp.matrix.as_ref().unwrap().spill, tool.comp.matrix.as_ref().unwrap().spill, "the screen's matrix is the tool's");
    assert_eq!(r.controls.len(), 2);
    for c in &r.controls {
        let want = format!("sample {} ({}) on {}: {} of {} events used, {} positive above {}", c.sample, c.name, c.detector, c.n_clean, c.n_events, c.n_pos, assistant_tools::fmt_val(c.pos_min));
        assert!(t.text.contains(&want) && t.text.contains(&format!("stain index {:.1}", c.stain_index)), "{want}\n{}", t.text);
    }
    let m = app.comp.matrix.clone().unwrap();
    let q = assistant_comp::quality(&m.spill, m.detectors.len(), &m.detectors);
    assert!(t.text.contains(&format!("Condition number {:.1} ({})", q.condition, assistant_comp::condition_word(q.condition))), "{}", t.text);
    for (a, b, v) in r.spreading.as_ref().unwrap().iter().take(6) {
        assert!(t.text.contains(&format!("{a} into {b} {v:.2}")), "{a} into {b} {v:.2}: {}", t.text);
    }
    let ctx = egui::Context::default();
    app.set_module(Module::Compensation);
    // a tall window, so the panels under the matrix are all on screen
    let tall = |app: &mut App, ctx: &egui::Context| ctx.run(egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1500.0, 2600.0))), ..Default::default() }, |c| app.show(c));
    tall(&mut app, &ctx);
    let text = drawn_text(&tall(&mut app, &ctx));
    for want in ["Spillover estimate and quality", "made the matrix shown", "Controls", "FMO thresholds", "Applied matrix"] {
        assert!(text.iter().any(|s| s == want), "missing {want}: {text:?}");
    }
    for c in &r.controls {
        assert!(text.contains(&format!("{:.1}", c.stain_index)), "stain index {:.1} not drawn", c.stain_index);
    }
    assert!(text.contains(&format!("{:.1}", q.condition)));

    // Spectral: needs the multi-stain fixtures
    let dir = sf_fcs::test_assets().join("fcs/multi stain");
    if !dir.join("fitc alone.fcs").exists() {
        eprintln!("SKIPPED (spectral part): fixtures missing");
        return;
    }
    let files: Vec<std::path::PathBuf> = ["fitc alone", "pe alone", "apc alone", "AF700 alone", "bv421 alone", "bv711 alone", "unstained", "multistain-bv421-pe-fitc-apc-bv711-AF700"].iter().map(|n| dir.join(format!("{n}.fcs"))).collect();
    let mut app = App::new();
    app.set_headless();
    app.load_files(&files);
    app.set_module(Module::Spectral);
    frame(&mut app, &ctx);
    let input = app.spectral_compare_input().with("max_events", sf_core::json::Json::Num(1500.0));
    let u = app.run_tool("compare_unmixing", &input);
    assert!(!u.is_error, "{}", u.text);
    let c = app.spec.compare.clone().unwrap();
    assert!(u.text.contains(&format!("{} tube(s)", c.tubes)) && u.text.contains(&c.verdict));
    assert_eq!(c.rows.iter().filter(|r| r.recommended).count(), 1);
    for row in &c.rows {
        assert!(u.text.contains(&format!("  {}: {:.2}x the OLS spread; median offset from 0 up to {}", row.label, row.ratio, assistant_tools::fmt_val(row.offset))), "{}: {}", row.label, u.text);
    }
    app.set_dock(super::docks::Side::Right, true);
    frame(&mut app, &ctx);
    let text = drawn_text(&frame(&mut app, &ctx));
    for want in ["Spread of absent dyes, relative to OLS", "Recommended"] {
        assert!(text.iter().any(|s| s == want), "missing {want}: {text:?}");
    }
    for row in &c.rows {
        assert!(text.contains(&format!("{:.2}", row.ratio)), "ratio {:.2} of {} not drawn", row.ratio, row.label);
    }
    // Panel diagnostics: check_panel on the same sample
    app.spec.panel_tab = true;
    let si = app.spectral_panel_sample();
    assert_eq!(si, 7, "the stained sample, not a control");
    let p = app.run_tool("check_panel", &j(&format!(r#"{{"sample":{si}}}"#)));
    frame(&mut app, &ctx);
    let text = drawn_text(&frame(&mut app, &ctx));
    assert!(text.iter().any(|s| s == "Dyes on this panel"), "{text:?}");
    let s = app.session.sample(si);
    let chans: Vec<(String, Option<String>)> = s.base_channels().iter().map(|c| (c.clone(), app.session.marker(c))).collect();
    let (matched, _) = crate::panel_check::conflicts(&chans, 30, None);
    assert!(p.text.contains(&format!("{} channel(s) matched", matched.len())), "{}", p.text);
    for x in &matched {
        let (ch, f, e) = (&x.channel, &x.dye, x.em);
        assert!(p.text.contains(&format!("{ch} = {f} ({e} nm)")), "{ch}: {}", p.text);
        assert!(text.iter().any(|s| s == f) && text.contains(&format!("{e} nm")), "{f} not drawn");
    }
    for line in p.text.lines().filter(|l| l.contains(" into ") && l.trim_end().ends_with('%')) {
        let pct = line.rsplit(": ").next().unwrap().trim_end_matches(" %").trim();
        assert!(text.iter().any(|s| s == pct), "{pct} from '{line}' not drawn");
    }
}

#[test]
fn the_differential_panels_show_the_tools_numbers() {
    use super::diff_view::{fmt_p, QUESTIONS};
    use sf_core::json::Json;
    // four donors, each a control and a treated sample; treatment raises the CD3+ share and pSTAT5 inside CD3+ cells;
    // three index populations under All Events for the composition question
    let base = [0.20, 0.35, 0.25, 0.40];
    let mut app = App::new();
    for s in 0..8 {
        let (donor, treated) = (s / 2, s % 2 == 1);
        let share = base[donor] * if treated { 1.25 } else { 1.0 };
        let mut rng = Rng::new(900 + s as u64);
        let n = 1200usize;
        let events: Vec<f32> = (0..n)
            .flat_map(|i| {
                let hi = (i as f64 + 0.5) / (n as f64) < share;
                let jit = |r: &mut Rng| 0.8 + 0.4 * r.next_f64();
                let p5 = if hi && treated { 3000.0 } else { 800.0 };
                [(if hi { 6000.0 } else { 150.0 } * jit(&mut rng)) as f32, (300.0 * jit(&mut rng)) as f32, (p5 * jit(&mut rng)) as f32]
            })
            .collect();
        let mut smp = LoadedSample::synthetic(&format!("d{donor}{}.fcs", if treated { "t" } else { "c" }), &["CD3-A", "CD4-A", "pSTAT5-A"], vec![262_144.0; 3], events);
        smp.keywords.insert("DONOR".into(), format!("d{donor}"));
        smp.keywords.insert("AGE".into(), [31, 44, 52, 38, 35, 47, 58, 40][s].to_string());
        app.session.add_sample(smp);
        let a = (n as f64 * if treated { 0.35 } else { 0.2 } + 7.0 * rng.next_f64()) as u32;
        let b = a + (n as f64 * 0.3) as u32;
        let parts = vec![("P1".to_string(), (0..a).collect()), ("P2".to_string(), (a..b).collect()), ("P3".to_string(), (b..n as u32).collect())];
        app.session.add_index_populations(s, GateTree::ROOT, parts).unwrap();
    }
    app.set_headless();
    app.run_tool("set_panel", &j(r#"{"markers":{"CD3-A":"CD3","CD4-A":"CD4","pSTAT5-A":"pSTAT5"}}"#));
    app.cmp.groups = (0..8).map(|s| if s % 2 == 0 { "C".to_string() } else { "T".to_string() }).collect();
    app.cmp.subject_kw = "DONOR".into();
    app.cmp.paired = true;
    app.cmp.covariates = vec!["AGE".into()];

    // what can run before clustering, and the inputs the screen builds
    assert!(app.diff_blocked(1).is_some_and(|w| w.contains("needs clusters")) && app.diff_blocked(2).is_some() && app.diff_blocked(3).is_some());
    assert!(app.diff_blocked(5).is_none(), "All Events has three parts");
    let i1 = app.diff_input(1).unwrap();
    assert_eq!(i1.get("subjects").and_then(|m| m.get("5")).and_then(Json::as_str), Some("d2"), "MASC takes the donor as its unit");
    assert_eq!(i1.get("covariates").and_then(|c| c.get("AGE")).and_then(|m| m.get("3")).and_then(Json::as_f64), Some(38.0), "a numeric keyword is a numeric covariate");
    let i3 = app.diff_input(3).unwrap();
    assert!(i3.get("subjects").is_none() && i3.get("covariates").and_then(|c| c.get("subject")).and_then(|m| m.get("0")).and_then(Json::as_str) == Some("d0"), "the linear model blocks on the subject");
    let i5 = app.diff_input(5).unwrap();
    assert_eq!(i5.get("strata").and_then(Json::as_str), Some("subject"));
    assert!(app.diff_input(4).unwrap().get("covariates").is_none(), "conditional_markers takes no covariates");
    assert!(app.diff_keywords().contains(&"DONOR".to_string()) && app.diff_keywords().contains(&"AGE".to_string()));

    let r = app.run_tool("run_clustering", &j(r#"{"method":"kmeans","k":2,"seed":4,"markers":["CD3-A","CD4-A"],"events_per_sample":1200}"#));
    assert!(!r.is_error, "{}", r.text);
    app.run_tool("wait_for_job", &j("{}"));
    assert!((1..=5).all(|q| app.diff_blocked(q).is_none()), "{:?}", (1..=5).map(|q| app.diff_blocked(q)).collect::<Vec<_>>());

    // each question through its tool, from the screen's input: the report the panel reads is what the tool printed
    let mut texts = vec![String::new(); 6];
    for q in 1..=5 {
        let mut input = app.diff_input(q).unwrap();
        if q == 2 {
            input = input.with("hyperspheres", Json::Num(300.0));
        }
        if q == 4 {
            input = input.with("cells_per_sample", Json::Num(300.0)).with("bootstrap", Json::Num(60.0));
        }
        let out = app.run_tool(QUESTIONS[q].2, &input);
        assert!(!out.is_error, "{}: {}", QUESTIONS[q].2, out.text);
        texts[q] = out.text;
    }
    let d = &app.cmp.diff;
    let m = d.masc.clone().expect("MASC report");
    assert!(m.by_subject && m.units == 4 && m.samples == 8 && m.rows.len() == 2, "{} units", m.units);
    for x in &m.rows {
        assert!(texts[1].contains(&format!("{:>9.3} {:>8.3} to {:<8.3}", x.or, x.lo, x.hi)) && texts[1].contains(&fmt_p(x.q)), "{}: {}", x.cluster, texts[1]);
    }
    let h = d.hyper.clone().expect("hypersphere report");
    assert!(texts[2].contains(&format!("{} hypersphere(s) with spatial FDR < {}: {} more abundant in T", h.up + h.down, h.alpha, h.up)), "{}", texts[2]);
    for t in &h.top {
        assert!(texts[2].contains(&format!("logFC {:+.2}  p {}  q {}", t.logfc, fmt_p(t.p), fmt_p(t.q))), "{}", texts[2]);
    }
    let ds = d.ds.clone().expect("DS report");
    assert!(!ds.rows.is_empty());
    for x in ds.rows.iter().take(ds.top) {
        assert!(texts[3].contains(&format!("{:>9.3} {:>9.3} {:>+9.3} {:>8.2}", x.mean_ref, x.mean_other, x.estimate, x.t)), "{} {}: {}", x.cluster, x.marker, texts[3]);
    }
    let cg = d.cg.clone().expect("CytoGLMM report");
    assert_eq!(cg.subjects, 4, "paired by donor");
    for x in &cg.rows {
        assert!(texts[4].contains(&format!("{}: {:+.3} (95% {:+.3} to {:+.3}), p {}, q {}", x.marker, x.beta, x.lo, x.hi, fmt_p(x.p), fmt_p(x.q))), "{}: {}", x.marker, texts[4]);
    }
    let c = d.composition.clone().expect("composition report");
    assert_eq!(c.rows.len(), 3);
    for x in &c.rows {
        let mut want = format!("  {:<22}", x.name);
        for v in &x.means {
            want.push_str(&format!(" {:>9.2}", v));
        }
        want.push_str(&format!(" {:>9} {:>9}", fmt_p(x.clr_p), fmt_p(x.clr_q)));
        assert!(texts[5].contains(&want), "{want}\n{}", texts[5]);
    }
    assert!(texts[5].contains(&format!("pseudo-F {:.3}, R² {:.3}, p {}", c.permanova.0, c.permanova.1, fmt_p(c.permanova.2))) && texts[5].contains("within strata"), "{}", texts[5]);

    // the screen draws them
    let ctx = egui::Context::default();
    app.set_module(Module::StatsComparison);
    let tall = |app: &mut App, ctx: &egui::Context| ctx.run(egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1500.0, 2600.0))), ..Default::default() }, |c| app.show(c));
    let mx = m.rows[0].clone();
    let checks: [(usize, String, String); 5] = [
        (1, "Abundance per cluster: MASC mixed model".into(), format!("{:.3} ({:.3} to {:.3})", mx.or, mx.lo, mx.hi)),
        (2, "Abundance without clusters: hyperspheres".into(), h.top.first().map_or("Top hyperspheres".into(), |t| format!("{:+.2}", t.logfc))),
        (3, "Marker state in clusters: diffcyt-DS".into(), format!("{:+.3}", ds.rows[0].estimate)),
        (4, format!("Which markers separate the groups in {}", cg.population), format!("{:+.3} ({:+.3} to {:+.3})", cg.rows[0].beta, cg.rows[0].lo, cg.rows[0].hi)),
        (5, format!("Composition of {}", c.parent), format!("{:.2}", c.rows[0].means[0])),
    ];
    for (q, title, num) in &checks {
        app.cmp.question = *q;
        tall(&mut app, &ctx);
        let text = drawn_text(&tall(&mut app, &ctx));
        assert!(text.iter().any(|s| s == title), "q{q}: missing {title}: {text:?}");
        assert!(text.iter().any(|s| s == num), "q{q}: {num} not drawn: {text:?}");
        for want in ["QUESTION", "DESIGN", "Comparison C (4) vs T (4)", "The subject, never the cell, is the unit of every test.", "Subject from DONOR", QUESTIONS[*q].2] {
            assert!(text.iter().any(|s| s == want), "q{q}: missing {want}");
        }
    }

    // Compare on the screen runs the chosen question's tool
    app.cmp.question = 3;
    app.cmp.diff.ds = None;
    app.run_comparison();
    for _ in 0..6 {
        tall(&mut app, &ctx);
    }
    assert!(app.cmp.diff.ds.is_some() && app.cmp.diff_error.is_none(), "{}", app.status);
    // too few groups: the reason, not a run
    app.cmp.groups[0].clear();
    app.cmp.groups[1].clear();
    app.cmp.groups[2] = "U".into();
    app.run_comparison();
    assert!(app.cmp.diff_error.as_deref().is_some_and(|e| e.contains("exactly two groups")), "{:?}", app.cmp.diff_error);
}

#[test]
fn the_map_quality_stability_and_cluster_table_show_the_tools_numbers() {
    use super::assistant_discover::fmt_n;
    use super::discover_panels::clus_key;
    use super::docks::Side;
    // a and b: CD3- CD4-, CD3+ CD4+ and CD3+ CD4- cells; c is like them (it is added to the map later)
    let mut app = App::new();
    for (si, name) in ["a.fcs", "b.fcs", "c.fcs"].iter().enumerate() {
        let mut rng = Rng::new(60 + si as u64);
        let events: Vec<f32> = (0..1200)
            .flat_map(|i| {
                let (cd3, cd4) = match i % 3 {
                    0 => (8000.0, 6000.0),
                    1 => (8000.0, 200.0),
                    _ => (300.0, 200.0),
                };
                [(cd3 * (0.8 + 0.4 * rng.next_f64())) as f32, (cd4 * (0.8 + 0.4 * rng.next_f64())) as f32]
            })
            .collect();
        app.session.add_sample(LoadedSample::synthetic(name, &["CD3-A", "CD4-A"], vec![262_144.0; 2], events));
    }
    app.set_headless();
    let run = |app: &mut App, name: &str, input: &str| {
        let out = app.run_tool(name, &j(input));
        assert!(!out.is_error, "{name}: {}", out.text);
        out
    };
    let ctx = egui::Context::default();
    let tall = |app: &mut App, ctx: &egui::Context| ctx.run(egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1500.0, 1600.0))), ..Default::default() }, |c| app.show(c));

    // the Quality tab: run_dim_reduction's quality figures
    run(&mut app, "run_dim_reduction", r#"{"samples":[0,1],"markers":["CD3-A","CD4-A"],"events_per_sample":300,"method":"umap","n_neighbors":10,"seed":1}"#);
    let w = run(&mut app, "wait_for_job", "{}");
    let q = app.disc.emb.as_ref().unwrap().quality.clone().expect("a map has quality figures");
    assert!(w.text.contains(&embed::quality_text(&q)), "the tool prints the figures the tab shows: {}", w.text);
    app.set_module(Module::DimReduction);
    app.set_dock(Side::Right, true);
    app.disc.quality_tab = true;
    tall(&mut app, &ctx);
    let text = drawn_text(&tall(&mut app, &ctx));
    let mut want = vec![
        "Map quality".to_string(),
        "run_dim_reduction".into(),
        format!("{:.3}", q.trustworthiness),
        format!("{:.3}", q.continuity),
        format!("{:.0}% (chance {:.1}%)", 100.0 * q.preservation, 100.0 * q.chance),
        format!("{:.0}% of events", 100.0 * q.unreliable_share),
        "Shade unreliable regions".into(),
        "Add samples to this map…".into(),
        "Quality".into(),
    ];
    if let Some((m, d)) = q.mixing {
        want.push(format!("{m:.2} on the map · {d:.2} in the data"));
    }
    for s in &want {
        assert!(text.iter().any(|t| t == s), "Quality tab: {s} not drawn: {text:?}");
    }
    // the Clusters tab is the dock's old content, untouched
    app.disc.quality_tab = false;
    let text = drawn_text(&tall(&mut app, &ctx));
    assert!(text.iter().any(|t| t == "COLOUR BY"), "{text:?}");

    // the Stability tab: the PAC curve run_clustering chose k from, then check_cluster_stability
    run(&mut app, "run_clustering", r#"{"method":"flowsom","k":"auto","seed":3}"#);
    run(&mut app, "wait_for_job", "{}");
    let c = app.disc.clus.clone().unwrap();
    assert!(!c.pac.is_empty(), "k auto keeps PAC by k");
    let desc = run(&mut app, "describe_clusters", "{}");
    let pacs: Vec<String> = c.pac.iter().map(|(k, p)| format!("{k}: {p:.3}")).collect();
    assert!(desc.text.contains(&format!("PAC by k: {}", pacs.join(", "))), "{}", desc.text);
    let st = run(&mut app, "check_cluster_stability", "{}");
    let r = app.disc.stability.clone().expect("the tool stores its report");
    assert_eq!(r.key, clus_key(&c));
    assert!(st.text.contains(&format!("Mean adjusted Rand index to the original: {:.2}.", r.stab.ari)), "{}", st.text);
    for k in 0..c.n_clusters {
        let line = format!("({} events): Jaccard {:.2}, dissolved in {} of {} runs: {}", fmt_n(c.counts[k]), r.stab.jaccard[k], r.stab.dissolved[k], r.stab.runs, super::discover_panels::stability_verdict(r.stab.jaccard[k]));
        assert!(st.text.contains(&line), "{line}\n{}", st.text);
    }
    app.set_module(Module::Clustering);
    app.set_dock(Side::Right, true);
    app.disc.stability_tab = true;
    tall(&mut app, &ctx);
    let text = drawn_text(&tall(&mut app, &ctx));
    // the list of clusters computed the MEM labels with describe_clusters' function
    let mem = app.disc.mem.clone().expect("the table computes MEM labels");
    assert_eq!(mem.0, clus_key(&c));
    let labels = mem.1.expect("labels cover the pooled events");
    let mut want = vec![
        "k by consensus (PAC)".to_string(),
        "check_cluster_stability".into(),
        format!("{:.2} to the original", r.stab.ari),
        "Clusters".into(),
        "Stability".into(),
        "Per cluster".into(),
        format!("{} runs on seeded 90% subsets", r.stab.runs),
    ];
    for k in 0..c.n_clusters {
        want.push(format!("{:.2}", r.stab.jaccard[k]));
        want.push(fmt_n(c.counts[k]));
        want.push(format!("{:.1}", 100.0 * c.counts[k] as f64 / c.counts.iter().sum::<usize>() as f64));
        if labels[k].is_empty() {
            assert!(desc.text.contains(&format!("MEM: no marker enriched or depleted")), "{}", desc.text);
        } else {
            assert!(desc.text.contains(&format!("\n  MEM: {}", labels[k])), "{}: {}", labels[k], desc.text);
            want.push(labels[k].clone());
        }
    }
    for s in &want {
        assert!(text.iter().any(|t| t == s), "Clustering: {s} not drawn: {text:?}");
    }

    // a new clustering: the old report is not shown beside it, and Check stability judges the new one
    run(&mut app, "run_clustering", r#"{"method":"kmeans","k":2,"seed":3}"#);
    run(&mut app, "wait_for_job", "{}");
    let text = drawn_text(&tall(&mut app, &ctx));
    assert!(text.iter().any(|t| t.starts_with("Checking this clustering now")), "{text:?}");
    app.check_stability_now();
    for _ in 0..8 {
        tall(&mut app, &ctx);
    }
    assert_eq!(app.disc.stability.as_ref().unwrap().key, clus_key(app.disc.clus.as_ref().unwrap()), "{}", app.status);
    assert!(app.disc.mem.as_ref().is_some_and(|m| m.0 == clus_key(app.disc.clus.as_ref().unwrap())), "the MEM labels follow the new clustering");

    // Add samples to this map: add_to_map, its answer under the button
    app.set_module(Module::DimReduction);
    app.disc.quality_tab = true;
    app.map_add_sample(2, "c.fcs".into());
    for _ in 0..8 {
        tall(&mut app, &ctx);
    }
    let added = app.disc.added.clone().unwrap_or_else(|| panic!("not added: {}", app.status));
    assert!(added.contains("Placed 300 events of 1 sample(s)") && added.contains("now holds 900 events"), "{added}");
    let text = drawn_text(&tall(&mut app, &ctx));
    let second = added.lines().nth(1).unwrap();
    assert!(text.iter().any(|t| t == second), "{second}: {text:?}");
    // a t-SNE map says why it cannot take samples
    run(&mut app, "run_dim_reduction", r#"{"samples":[0],"markers":["CD3-A","CD4-A"],"events_per_sample":200,"method":"tsne","perplexity":10}"#);
    run(&mut app, "wait_for_job", "{}");
    let text = drawn_text(&tall(&mut app, &ctx));
    assert!(text.iter().any(|t| t.starts_with("Only a UMAP or densMAP map takes new samples")), "{text:?}");
}

/// Cross-Sample's Batches tab: the run batches from $CYT and $DATE, check_batches' medians, flags and Cramér's V,
/// and compare_samples' distances, PERMANOVA and the sample that stands apart, all as the tools printed them.
#[test]
fn the_batches_tab_shows_check_batches_and_compare_samples_numbers() {
    use super::cross_view;
    // a and b ran on day 1, c and d on day 2; d's CD4 is three times brighter
    let mut app = App::new();
    for (si, (name, date)) in [("a.fcs", "01-JAN-2026"), ("b.fcs", "01-JAN-2026"), ("c.fcs", "02-JAN-2026"), ("d.fcs", "02-JAN-2026")].iter().enumerate() {
        let mut rng = Rng::new(80 + si as u64);
        let bright = if si == 3 { 3.0 } else { 1.0 };
        let events: Vec<f32> = (0..900)
            .flat_map(|i| {
                let (cd3, cd4) = if i % 2 == 0 { (8000.0, 6000.0 * bright) } else { (300.0, 200.0) };
                [(cd3 * (0.8 + 0.4 * rng.next_f64())) as f32, (cd4 * (0.8 + 0.4 * rng.next_f64())) as f32]
            })
            .collect();
        let mut s = LoadedSample::synthetic(name, &["CD3-A", "CD4-A"], vec![262_144.0; 2], events);
        s.keywords.insert("$CYT".into(), "FACSAria".into());
        s.keywords.insert("$DATE".into(), date.to_string());
        app.session.add_sample(s);
    }
    app.set_headless();
    let ctx = egui::Context::default();
    let tall = |app: &mut App, ctx: &egui::Context| ctx.run(egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1500.0, 1600.0))), ..Default::default() }, |c| app.show(c));
    let settle = |app: &mut App, ctx: &egui::Context| {
        for _ in 0..12 {
            tall(app, ctx);
            if !app.is_busy() {
                break;
            }
        }
        assert!(!app.is_busy());
    };
    let batches = crate::fcs_diag::run_batches(app.session.samples(), &[0, 1, 2, 3]);
    assert_eq!(batches, vec![("FACSAria, 01-JAN-2026".to_string(), vec![0, 1]), ("FACSAria, 02-JAN-2026".to_string(), vec![2, 3])]);
    app.set_module(Module::CrossSample);
    app.xs.tab = cross_view::Tab::Batches;
    tall(&mut app, &ctx);
    app.cmp.groups = vec!["G1".into(), "G1".into(), "G2".into(), "G2".into()];

    // Check batches from the tab: the report the tool fills, and the tool's own text
    app.run_check_batches();
    settle(&mut app, &ctx);
    let r = app.xs.batch.clone().expect("check_batches stores its report");
    assert_eq!(r.batches, batches);
    let (v, m) = r.cramer.expect("groups give Cramér's V");
    assert!((v - 1.0).abs() < 1e-9 && m == 4, "each group in its own batch: {v} over {m}");
    let out = app.run_tool("check_batches", &j(r#"{"batches":{"FACSAria, 01-JAN-2026":[0,1],"FACSAria, 02-JAN-2026":[2,3]},"groups":{"G1":[0,1],"G2":[2,3]}}"#));
    assert!(!out.is_error, "{}", out.text);
    assert!(out.text.contains("Cramér's V 1.00 over 4 samples"), "{}", out.text);
    for f in &r.flags {
        assert!(out.text.contains(f.as_str()), "the tab's flag is the tool's line: {f}\n{}", out.text);
    }
    let text = drawn_text(&tall(&mut app, &ctx));
    let mut want = vec!["Batch check".to_string(), "check_batches".into(), "2 batches".into(), "FACSAria, 01-JAN-2026: 2 file(s)".into(), "Check again".into(), "Normalise batches".into()];
    want.push("Batch and group: Cramér's V 1.00 over 4 samples: tangled, a batch effect would look like a group difference".into());
    for row in &r.medians {
        for v in row.iter().flatten() {
            let shown = super::assistant_tools::fmt_val(*v);
            assert!(out.text.contains(&shown), "the tool prints the median {shown}");
            want.push(shown);
        }
    }
    if r.flags.is_empty() {
        want.push("No batch stands out".into());
    } else {
        want.extend(r.flags.iter().cloned());
    }
    for w in &want {
        assert!(text.iter().any(|t| t == w), "missing {w:?} in {text:?}");
    }

    // Compare samples from the tab: distances, PERMANOVA, the sample that stands apart
    app.run_sample_distances();
    settle(&mut app, &ctx);
    let d = app.xs.dist.clone().expect("compare_samples stores its report");
    assert_eq!(d.samples, vec![0, 1, 2, 3]);
    let g = d.groups.clone().expect("the groups give a PERMANOVA");
    let out = app.run_tool("compare_samples", &j(r#"{"samples":[0,1,2,3],"groups":{"G1":[0,1],"G2":[2,3]}}"#));
    assert!(!out.is_error, "{}", out.text);
    assert!(out.text.contains(&format!("within groups {:.3}, between groups {:.3}; PERMANOVA on these distances pseudo-F {:.3}, R² {:.3}", g.within, g.between, g.pseudo_f, g.r2)), "{}", out.text);
    assert_eq!(d.top, 3, "d stands apart");
    assert!(out.text.contains(&format!("Sample 3 differs from the others most on: {} {:.3}", d.top_markers[0].0, d.top_markers[0].1)), "{}", out.text);
    let text = drawn_text(&tall(&mut app, &ctx));
    let names = theme::distinct_names(&app.session.samples().iter().map(|s| s.name.trim_end_matches(".fcs").to_string()).collect::<Vec<_>>());
    let mut want = vec![
        "Sample distances (sliced Wasserstein-2, arcsinh units)".to_string(),
        "compare_samples".into(),
        format!("{:.3}", d.dist[1]),
        format!("{:.3}", g.within),
        format!("{:.3}", g.between),
        format!("pseudo-F {:.3}, R² {:.3}, {} permutations", g.pseudo_f, g.r2, g.perms),
        format!("{} in Workstation ▸ Gate review", names[3]),
    ];
    if d.z[3] > 3.0 {
        want.push(format!("⚠ {} differs most (robust z {:.1}), most on {} {:.3}", names[3], d.z[3], d.top_markers[0].0, d.top_markers[0].1));
    } else {
        want.push("No sample stands apart".into());
    }
    for w in &want {
        assert!(text.iter().any(|t| t == w || (w.starts_with('⚠') && t.starts_with(w.as_str()))), "missing {w:?} in {text:?}");
    }

    // other samples ticked: both answers are stale, and one batch greys Normalise
    app.xs.sel = vec![true, true, false, false];
    let text = drawn_text(&tall(&mut app, &ctx));
    for w in ["One batch", "every tube: FACSAria, 01-JAN-2026", "Normalise batches", "The samples or the population changed since the comparison: compare again."] {
        assert!(text.iter().any(|t| t == w), "missing {w:?} in {text:?}");
    }
    app.xs.sel = vec![true, true, true, false];
    let text = drawn_text(&tall(&mut app, &ctx));
    assert!(text.iter().any(|t| t == "The samples or the population changed since the check: check again."), "{text:?}");
}

/// Drives the Assays screen headless on a tall window until no work is pending.
fn assays_settle(app: &mut App, ctx: &egui::Context) -> egui::FullOutput {
    let tall = |app: &mut App| ctx.run(egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1500.0, 1600.0))), ..Default::default() }, |c| app.show(c));
    for _ in 0..12 {
        tall(app);
        if !app.is_busy() {
            break;
        }
    }
    assert!(!app.is_busy());
    tall(app)
}

/// Assays ▸ Dose-response: doses from an FCS keyword, controls ticked for Z′; the plot and fit table show
/// fit_dose_response's own numbers.
#[test]
fn the_dose_response_tab_shows_fit_dose_response_numbers() {
    use super::assays_view::Tab as ATab;
    use super::assistant_dose::g;
    let curve = |x: f64| 100.0 + 900.0 / (1.0 + (x / 1.0).powf(-1.2));
    let doses = [0.0, 0.01, 0.03, 0.1, 0.3, 1.0, 3.0, 10.0, 30.0, 100.0];
    let mut app = App::new();
    let add = |app: &mut App, name: &str, dose: f64, level: f64, seed: u64| {
        let mut rng = Rng::new(seed);
        let ev: Vec<f32> = (0..1500).flat_map(|_| [50_000.0f32, (level * (0.9 + 0.2 * rng.next_f64())) as f32]).collect();
        let mut s = LoadedSample::synthetic(name, &["FSC-A", "CD69-A"], vec![262_144.0; 2], ev);
        s.keywords.insert("DOSE".into(), format!("{dose}"));
        app.session.add_sample(s);
    };
    for (k, &x) in doses.iter().enumerate() {
        add(&mut app, &format!("d{k}.fcs"), x, curve(x), 700 + k as u64);
    }
    for (k, level) in [1000.0, 1000.0, 100.0, 100.0].iter().enumerate() {
        add(&mut app, &format!("ctl{k}.fcs"), 0.0, *level, 800 + k as u64);
    }
    app.set_headless();
    let ctx = egui::Context::default();
    app.set_module(Module::Assays);
    assays_settle(&mut app, &ctx);
    // nothing to fit yet: the button says why
    assert_eq!(app.assays_reason(), Some("Give the doses first"));
    let text = drawn_text(&assays_settle(&mut app, &ctx));
    assert!(text.iter().any(|t| t == "Give the doses first"), "{text:?}");
    assert_eq!(app.numeric_keywords(), vec!["DOSE".to_string()]);
    app.assays.tab = ATab::Dose;
    app.assays.dose_kw = Some("DOSE".into());
    app.assays.median = true;
    app.assays.channel = "CD69-A".into();
    for i in [10, 11] {
        app.assays.pos[i] = true;
    }
    for i in [12, 13] {
        app.assays.neg[i] = true;
    }
    assert_eq!(app.assays_reason(), None);
    app.run_assay();
    let text = drawn_text(&assays_settle(&mut app, &ctx));
    let r = app.assays.dose.clone().expect("fit_dose_response stores its report");
    assert_eq!(r.points.len(), 10, "the four controls are off the curve");
    let f = &r.fit;
    assert!((f.ec50 - 1.0).abs() < 0.1, "EC50 {}", f.ec50);
    // the tool's text for the same input carries the same numbers
    let (tool, input) = app.assays_input();
    let out = app.run_tool(tool, &input);
    assert!(!out.is_error, "{}", out.text);
    assert!(out.text.contains(&format!("{} (SE {}); 95% CI {} to {}", g(f.ec50), g(f.ec50_se), g(f.ec50_ci.0), g(f.ec50_ci.1))), "{}", out.text);
    assert!(out.text.contains(&format!("R² {:.4}", f.r_squared)), "{}", out.text);
    let Some(Ok((z, 2, 2))) = r.z else { panic!("Z' from 2 + 2 controls: {:?}", r.z) };
    assert!(out.text.contains(&format!("{z:.3}")), "{}", out.text);
    let (c, d) = (f.params[1], f.params[2]);
    for w in ["fit_dose_response".to_string(), g(c.min(d)), g(c.max(d)), format!("{} ({} to {})", g(f.ec50), g(f.ec50_ci.0), g(f.ec50_ci.1)), g(f.params[0]), format!("{:.4}", f.r_squared), format!("{z:.3}"), "Excellent window".into(), format!("EC50 {}", g(f.ec50))] {
        assert!(text.iter().any(|t| *t == w), "missing {w:?} in {text:?}");
    }
}

/// Assays ▸ Titration: one concentration per sample; the recommendation, the saturation fit and each row's stain
/// index are analyze_titration's.
#[test]
fn the_titration_tab_shows_analyze_titration_numbers() {
    use super::assays_view::Tab as ATab;
    use super::assistant_dose::g;
    let conc = [0.0625, 0.125, 0.25, 0.5, 1.0, 2.0, 4.0];
    let mut app = App::new();
    for (s, &c) in conc.iter().enumerate() {
        let mut rng = Rng::new(60 + s as u64);
        let neg_level = if s == 6 { 500.0 } else { 200.0 };
        let pos_level = neg_level + 4000.0 * c / (0.1 + c);
        let ev: Vec<f32> = (0..3000)
            .flat_map(|i| {
                let z = sf_core::distrib::norm_ppf((rng.next_f64() * 0.998) + 0.001);
                let v = if i % 10 < 3 { pos_level * (1.0 + 0.15 * z) } else { neg_level + 40.0 * z };
                [50_000.0f32, v as f32]
            })
            .collect();
        app.session.add_sample(LoadedSample::synthetic(&format!("t{s}.fcs"), &["FSC-A", "CD4-A"], vec![262_144.0; 2], ev));
    }
    app.set_headless();
    let ctx = egui::Context::default();
    app.set_module(Module::Assays);
    app.assays.tab = ATab::Titration;
    assays_settle(&mut app, &ctx);
    assert!(app.assays_reason().is_some());
    app.assays.t_channel = "CD4-A".into();
    for (i, c) in conc.iter().enumerate() {
        app.assays.concs[i] = format!("{c}");
    }
    app.run_assay();
    let text = drawn_text(&assays_settle(&mut app, &ctx));
    let r = app.assays.titr.clone().expect("analyze_titration stores its report");
    assert_eq!(r.rows.len(), 7);
    assert_eq!(r.rows.iter().filter(|x| x.nonspecific).count(), 1);
    let (tool, input) = app.assays_input();
    let out = app.run_tool(tool, &input);
    assert!(!out.is_error, "{}", out.text);
    let rec = r.rows[r.rec].conc;
    assert!(out.text.contains(&format!("Recommendation: {} (", g(rec))), "{}", out.text);
    let Ok((smax, k, c90)) = r.fit.clone() else { panic!("{:?}", r.fit) };
    assert!(out.text.contains(&format!("SImax {smax:.2}, K {}, 90% of SImax at c90 = {}", g(k), g(c90))), "{}", out.text);
    let mut want = vec!["analyze_titration".to_string(), format!("Use {}", g(rec)), "Negatives brighter".into()];
    for row in &r.rows {
        assert!(out.text.contains(&format!("{:>6.2}", row.si)), "{}", out.text);
        want.push(format!("{:.2}", row.si));
        want.push(format!("{:.1}", row.pct_pos));
    }
    for w in &want {
        assert!(text.iter().any(|t| t == w), "missing {w:?} in {text:?}");
    }
}

/// Assays ▸ Absolute counts: by counting beads, then by $VOL; cells per µL and the Poisson CV are absolute_counts'.
#[test]
fn the_absolute_counts_tab_shows_absolute_counts_numbers() {
    use super::assays_view::Tab as ATab;
    let mut app = App::new();
    let ev = |cells: usize, beads: usize| -> Vec<f32> { (0..cells).flat_map(|i| [50_000.0f32 + (i % 7) as f32, 300.0]).chain((0..beads).flat_map(|i| [5_000.0f32 + (i % 5) as f32, 200_000.0])).collect() };
    app.session.add_sample(LoadedSample::synthetic("bead.fcs", &["FSC-A", "Bead-A"], vec![262_144.0; 2], ev(3000, 1000)));
    let mut vol = LoadedSample::synthetic("vol.fcs", &["FSC-A", "Bead-A"], vec![262_144.0; 2], ev(3000, 0));
    vol.keywords.insert("$VOL".into(), "2000".into());
    app.session.add_sample(vol);
    for si in 0..2 {
        let gate = |name: &str, lo: f64, hi: f64| format!(r#"{{"sample":{si},"parent":[],"name":"{name}","type":"interval","x_channel":"FSC-A","x_min":{lo},"x_max":{hi}}}"#);
        assert!(!app.run_tool("create_gate", &j(&gate("Cells", 30_000.0, 80_000.0))).is_error);
        assert!(!app.run_tool("create_gate", &j(&gate("Beads", 1_000.0, 10_000.0))).is_error);
    }
    app.set_headless();
    let ctx = egui::Context::default();
    app.set_module(Module::Assays);
    app.assays.tab = ATab::Counts;
    assays_settle(&mut app, &ctx);
    assert_eq!(app.assays_reason(), Some("Tick the populations to count first"));
    app.assays.count_pops = vec![vec!["Cells".into()]];
    app.assays.beads = Some(vec!["Beads".into()]);
    assert_eq!(app.assays_reason(), Some("Give the beads per test and the sample volume"));
    app.assays.beads_per_test = "50000".into();
    app.assays.volume = "50".into();
    app.run_assay();
    let text = drawn_text(&assays_settle(&mut app, &ctx));
    let r = app.assays.counts.clone().expect("absolute_counts stores its report");
    let row = &r.samples[0].rows[0];
    assert_eq!((row.events, format!("{:.1}", row.per_ul), format!("{:.1}%", row.cv)), (3000, "3000.0".to_string(), "3.7%".to_string()));
    let (tool, input) = app.assays_input();
    let out = app.run_tool(tool, &input);
    assert!(out.text.contains(&format!("{:>12.1} cells/uL  CV {:.1}%", row.per_ul, row.cv)), "{}", out.text);
    assert_eq!(r.samples[1].none.as_deref(), Some("no events in the bead gate; no count"));
    for w in ["absolute_counts", "Cells per µL by counting beads (Beads)", "3000.0", "3.7%", "no events in the bead gate; no count"] {
        assert!(text.iter().any(|t| t == w), "missing {w:?} in {text:?}");
    }
    // without beads: the acquired volume, where a file has $VOL
    app.assays.beads = None;
    app.run_assay();
    let text = drawn_text(&assays_settle(&mut app, &ctx));
    let r = app.assays.counts.clone().unwrap();
    assert_eq!(format!("{:.1}", r.samples[1].rows[0].per_ul), "1500.0");
    for w in ["Cells per µL by acquired volume", "1500.0", "no $VOL keyword and no volume; no count"] {
        assert!(text.iter().any(|t| t == w), "missing {w:?} in {text:?}");
    }
}

/// Panel Designer: the dyes are the workspace's single-stain controls and the markers the names on their detectors.
/// Each row is assign_panel's, first with every dye equally bright, then with each dye's stain index from
/// compute_compensation.
#[test]
fn the_panel_designer_shows_assign_panel_rows() {
    use super::panel_view::Level;
    let mut app = comp_app();
    app.set_headless();
    let ctx = egui::Context::default();
    app.set_module(Module::PanelDesigner);
    app.pb.tab = super::panel_builder::Tab::Controls;
    assays_settle(&mut app, &ctx);
    assert_eq!(app.pd_dyes().iter().map(|d| d.name.as_str()).collect::<Vec<_>>(), ["FITC", "PE"]);
    assert!(app.pd_reason().unwrap().starts_with("Name the markers"), "{:?}", app.pd_reason());
    assert!(!app.run_tool("set_panel", &j(r#"{"markers":{"FITC-A":"CD25","PE-A":"CD4"}}"#)).is_error);
    app.pd.expr.insert("CD25".into(), Level::Dim);
    app.pd.expr.insert("CD4".into(), Level::Bright);
    assert_eq!(app.pd_reason(), None);
    let text = drawn_text(&assays_settle(&mut app, &ctx));
    assert!(text.iter().any(|t| t == "Press Assign dyes: each named marker gets a dye from this workspace's single-stain controls."), "{text:?}");
    // every dye equally bright
    app.pd_assign();
    let text = drawn_text(&assays_settle(&mut app, &ctx));
    let r = app.pd.report.clone().expect("assign_panel stores its report");
    assert!(!r.given_brightness);
    assert_eq!(r.rows.iter().map(|(m, ..)| m.as_str()).collect::<Vec<_>>(), ["CD25", "CD4"]);
    let input = app.pd_input();
    let out = app.run_tool("assign_panel", &input);
    assert!(!out.is_error, "{}", out.text);
    for (m, e, d) in &r.rows {
        assert!(out.text.contains(&format!("  {m} -> {d} (expression {e}, importance 1, dye brightness 1)")), "{m} -> {d}: {}", out.text);
    }
    assert!(out.text.contains(&format!("Score {:.3} =", r.score)) && out.text.contains(&format!("would score {:.3}", r.brightness_only)), "{}", out.text);
    let score = format!("Score {:.3}; by brightness alone {:.3}.", r.score, r.brightness_only);
    for w in ["Panel: 2 markers", "every dye equally bright", "assign_panel", "CD25", "CD4", "dim", "bright", "equal", "Predicted, not measured", score.as_str()] {
        assert!(text.iter().any(|t| t == w), "missing {w:?} in {text:?}");
    }
    // each dye's stain index on this instrument
    assert!(app.pd_stain_indexes().is_none());
    app.run_tool("create_gate", &j(r#"{"sample":0,"parent":[],"name":"Cells","type":"interval","x_channel":"FSC-A","x_min":40000,"x_max":60000,"apply_to":"all_samples"}"#));
    let c = app.run_tool("compute_compensation", &j(r#"{"method":"refined","population":["Cells"],"unstained":-1}"#));
    assert!(!c.is_error, "{}", c.text);
    let si = app.pd_stain_indexes().expect("stain indexes from compute_compensation");
    assert_eq!(si.len(), 2);
    app.pd.measured = true;
    app.pd_assign();
    let text = drawn_text(&assays_settle(&mut app, &ctx));
    let r = app.pd.report.clone().unwrap();
    assert!(r.given_brightness);
    for (d, s, ..) in &si {
        assert_eq!(r.brightness_of(d), Some(*s), "{d}");
    }
    let input = app.pd_input();
    let out = app.run_tool("assign_panel", &input);
    for (m, e, d) in &r.rows {
        let b = r.brightness_of(d).unwrap();
        assert!(out.text.contains(&format!("  {m} -> {d} (expression {e}, importance 1, dye brightness {b})")), "{m} -> {d}: {}", out.text);
        let shown = format!("{b:.1}");
        assert!(text.iter().any(|t| *t == shown), "missing {shown:?} in {text:?}");
    }
    assert!(text.iter().any(|t| t == "dye brightness = stain index measured on this instrument"), "{text:?}");
}

/// Panel Designer with a dye library: each dye's library rating as its brightness, the library facts on the dye
/// list, and the library's spectra of the panel's dyes drawn under the results.
#[test]
fn the_panel_designer_uses_the_dye_library_ratings_and_draws_its_spectra() {
    use super::panel_view::Level;
    use sf_core::dyelib::{Dye, DyeLibrary};
    let g = |c: f64| (300..=850).map(|x| (x as f64, (-((x as f64) - c).powi(2) / 800.0).exp())).collect::<Vec<_>>();
    let d = |name: &str, ex: f64, em: f64, laser: f64, b: u8| Dye { name: name.into(), aliases: vec![], ex_max_nm: Some(ex), em_max_nm: Some(em), laser_nm: Some(laser), filter: None, brightness: Some(b), stain_index: None, tandem: Some(false), excitation: g(ex), emission: g(em), excitation_is_absorption: false, source: "test.json".into(), note: None };
    crate::dye_library::set_override(Some(DyeLibrary::from_dyes(vec![d("FITC", 495.0, 519.0, 488.0, 3), d("PE", 565.0, 578.0, 561.0, 5)])));
    let mut app = comp_app();
    app.set_headless();
    let ctx = egui::Context::default();
    app.set_module(Module::PanelDesigner);
    app.pb.tab = super::panel_builder::Tab::Controls;
    assert!(!app.run_tool("set_panel", &j(r#"{"markers":{"FITC-A":"CD25","PE-A":"CD4"}}"#)).is_error);
    app.pd.expr.insert("CD25".into(), Level::Dim);
    app.pd.expr.insert("CD4".into(), Level::Bright);
    assert_eq!(app.pd_library_brightness(), Some(vec![("FITC".to_string(), Some(3)), ("PE".to_string(), Some(5))]));
    app.pd.library = true;
    let input = app.pd_input();
    let out = app.run_tool("assign_panel", &input);
    assert!(!out.is_error && out.text.contains("CD25 -> PE (expression 0.1, importance 1, dye brightness 5)"), "the brightest dye goes to the dim marker: {}", out.text);
    app.pd_assign();
    let text = drawn_text(&assays_settle(&mut app, &ctx));
    for w in ["dye brightness = the dye library's 1-5 rating", "Spectra of this panel's dyes", "FITC", "PE", "561"] {
        assert!(text.iter().any(|t| t == w), "missing {w:?} in {text:?}");
    }
    let f = app.run_tool("find_dyes", &j(r#"{"compare":["FITC","PE"]}"#));
    assert!(!f.is_error && f.text.contains("FITC ~ PE: 0."), "{}", f.text);
    crate::dye_library::set_override(None);
}

/// ALTRA-21/22/23: a quadrant goes to a group as all four parts (they still add up to the parent), an edit of a
/// group-owned quadrant reaches the whole group, and another group's quadrant (a different position on purpose) is
/// neither touched nor called a copy left behind.
#[test]
fn a_quadrant_copies_and_edits_as_one_gate_within_its_group_only() {
    let mut app = App::new();
    for i in 0..4 {
        let mut rng = Rng::new(70 + i as u64);
        let events: Vec<f32> = (0..2000).flat_map(|_| [(rng.next_f64() * 200_000.0) as f32, (rng.next_f64() * 200_000.0) as f32]).collect();
        app.session.add_sample(LoadedSample::synthetic(&format!("q{i}.fcs"), &["FSC-A", "SSC-A"], vec![262_144.0, 262_144.0], events));
    }
    app.session.create_group("Batch1", &[0, 1]).unwrap();
    app.session.create_group("Batch3", &[2, 3]).unwrap();
    for (s, at) in [(0, 50_000), (2, 100_000)] {
        let q = app.run_tool("create_gate", &j(&format!(r#"{{"sample":{s},"parent":[],"type":"quadrant","x_channel":"FSC-A","y_channel":"SSC-A","x":{at},"y":{at}}}"#)));
        assert!(!q.is_error, "{}", q.text);
    }
    let names: Vec<String> = { let t = app.session.tree(2); t.children(GateTree::ROOT).unwrap().iter().map(|&k| t.name(k).unwrap().to_string()).collect() };
    assert_eq!(names.len(), 4);
    let one = &names[0];
    // ALTRA-21: applying one part copies all four
    for (s, g) in [(0, "Batch1"), (2, "Batch3")] {
        let a = app.run_tool("apply_to_samples", &j(&format!(r#"{{"sample":{s},"population":["{}"],"target":"{g}"}}"#, one)));
        assert!(!a.is_error, "{}", a.text);
    }
    let sum = |app: &mut App, s: usize| -> usize { names.iter().map(|n| { let k = app.session.tree(s).find(&[n.as_str()]).unwrap_or_else(|| panic!("sample {s} lacks {n}")); app.session.count(s, k) }).sum() };
    for s in 0..4 {
        assert_eq!(sum(&mut app, s), 2000, "sample {s}: the four parts partition the parent");
    }
    let cross = |app: &App, s: usize| app.session.gate_of(s, app.session.tree(s).find(&[names[1].as_str()]).unwrap()).unwrap().xs[0];
    let (b1, b3) = (cross(&app, 1), cross(&app, 3));
    assert!(b1 != b3, "the batches sit at different crosshairs on purpose");
    // ALTRA-22: an edit of a group-owned part moves the whole quadrant in the whole group
    let e = app.run_tool("edit_gate", &j(&format!(r#"{{"sample":2,"population":["{}"],"x":150000,"y":150000}}"#, one)));
    assert!(!e.is_error && e.text.contains("group 'Batch3'") && !e.text.contains("Only sample 2 changed"), "{}", e.text);
    assert_eq!(cross(&app, 3), cross(&app, 2), "sample 3 follows its group");
    assert_ne!(cross(&app, 3), b3);
    // ALTRA-23: Batch1 keeps its own position and is not listed as a copy
    assert_eq!(cross(&app, 1), b1);
    assert!(!e.text.contains("sample(s) 0") && !e.text.contains("sample(s) 1"), "{}", e.text);
    for s in 0..4 {
        assert_eq!(sum(&mut app, s), 2000, "sample {s} after the edit");
    }
    // this sample only, when asked
    let o = app.run_tool("edit_gate", &j(&format!(r#"{{"sample":2,"population":["{}"],"x":120000,"y":120000,"only_this_sample":true}}"#, one)));
    assert!(!o.is_error && o.text.contains("only_this_sample"), "{}", o.text);
    assert_ne!(cross(&app, 3), cross(&app, 2));
    // Batch1's edit stays in Batch1
    let c2 = cross(&app, 2);
    let a = app.run_tool("edit_gate", &j(&format!(r#"{{"sample":0,"population":["{}"],"x":60000,"y":60000}}"#, one)));
    assert!(!a.is_error && a.text.contains("group 'Batch1'"), "{}", a.text);
    assert_eq!(cross(&app, 1), cross(&app, 0));
    assert_eq!(cross(&app, 2), c2, "Batch3 untouched by Batch1's edit");
}

/// ALTRA-2, -5, -14: FlowJo's FJComp- export of unmixed data is recognised as already compensated (never offered for
/// compensation again), and check_compensation judges it as it is, without a matrix: where each negative population
/// sits and whether one marker's negatives drift as another rises.
#[test]
fn already_compensated_channels_are_recognised_and_checked_without_a_matrix() {
    let mut app = App::new();
    let mut rng = Rng::new(21);
    let mut gauss = move |m: f64, sd: f64| {
        let (u1, u2) = (rng.next_f64().max(1e-300), rng.next_f64());
        m + sd * (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos()
    };
    let mut ev = Vec::new();
    for i in 0..20_000 {
        let fsc = gauss(80_000.0, 10_000.0);
        let a = if i % 10 < 3 { gauss(20_000.0, 4_000.0) } else { gauss(0.0, 150.0) };
        let c = if i % 11 < 2 { gauss(25_000.0, 4_000.0) } else { gauss(0.0, 150.0) } + 0.08 * a;
        let d = if i % 13 < 2 { gauss(30_000.0, 4_000.0) } else { gauss(3_000.0, 200.0) };
        ev.extend([fsc as f32, a as f32, c as f32, d as f32]);
    }
    app.session.add_sample(LoadedSample::synthetic("b1.fcs", &["FSC-A", "FJComp-BV421-A", "FJComp-PE-A", "FJComp-APC-A"], vec![262_144.0; 4], ev));
    let ov = app.run_tool("get_overview", &j("{}"));
    assert!(ov.text.contains("ALREADY COMPENSATED: 1 of 1") && !ov.text.contains("NOT COMPENSATED"), "{}", ov.text);
    let g = app.run_tool("get_compensation", &j("{}"));
    assert!(g.text.contains("already compensated in the file") && !g.text.contains("detectors that can be compensated"), "{}", g.text);
    let c = app.run_tool("check_compensation", &j(r#"{"sample":0}"#));
    assert!(!c.is_error, "{}", c.text);
    assert!(c.text.contains("no matrix") && c.text.contains("FJComp-APC-A: negatives centre at 29") || c.text.contains("FJComp-APC-A: negatives centre at 30"), "{}", c.text);
    assert!(c.text.contains("FJComp-BV421-A -> FJComp-PE-A: B's negatives rise"), "{}", c.text);
    // raw data still need a matrix
    let mut raw = App::new();
    raw.session.add_sample(LoadedSample::synthetic("r.fcs", &["FSC-A", "FITC-A", "PE-A"], vec![262_144.0; 3], vec![1.0; 300]));
    let e = raw.run_tool("check_compensation", &j(r#"{"sample":0}"#));
    assert!(e.is_error && e.text.contains("no matrix to check"), "{}", e.text);
}

/// ALTRA-11, -31, -37, -24, -1: groups from a metadata table, edited and deleted by an agent; members without the
/// parent are named when a gate is applied; deleting everywhere counts the samples it really left.
#[test]
fn an_agent_groups_samples_from_a_table_edits_the_groups_and_hears_what_was_skipped() {
    let mut app = three_sample_app();
    let dir = std::env::temp_dir().join(format!("sf-meta-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let csv = dir.join("design.csv");
    std::fs::write(&csv, "\u{feff}File name;Condition;Donor\nC:\\data\\s0.fcs;Stim;HC1\ns1;Unstim;HC1\nS2.FCS;Stim;\"ARI, 2\"\nmissing.fcs;Stim;X\n").unwrap();
    let p = sf_core::json::Json::Str(csv.display().to_string()).write();
    let r = app.run_tool("create_sample_group", &j(&format!(r#"{{"path":{p},"columns":["Condition"]}}"#)));
    assert!(!r.is_error && r.text.contains("Stim (2)") && r.text.contains("Unstim (1)") && r.text.contains("missing.fcs"), "{}", r.text);
    assert_eq!(app.session.member_indices("Stim"), vec![0, 2]);
    let r = app.run_tool("create_sample_group", &j(&format!(r#"{{"path":{p}}}"#)));
    assert!(r.text.contains("Donor: ARI, 2 (1)") && r.text.contains("Condition: Stim (2)"), "{}", r.text);
    // edit: rename, add, remove, sync
    let e = app.run_tool("edit_sample_group", &j(r#"{"name":"Stim","new_name":"Stimulated","add":[1],"remove":[0],"synced":true}"#));
    assert!(!e.is_error && e.text.contains("'Stimulated' (was 'Stim'): 2 sample(s) (1, 2)") && e.text.contains("synchronized"), "{}", e.text);
    // a gate applied to a group whose member lacks the parent: named
    app.run_tool("create_gate", &j(r#"{"sample":1,"parent":[],"name":"Cells","type":"interval","x_channel":"FSC-A","x_min":0,"x_max":150000}"#));
    app.run_tool("create_gate", &j(r#"{"sample":1,"parent":["Cells"],"name":"Small","type":"interval","x_channel":"FSC-A","x_min":0,"x_max":50000}"#));
    let a = app.run_tool("apply_to_samples", &j(r#"{"sample":1,"population":["Cells","Small"],"target":"Stimulated"}"#));
    assert!(!a.is_error && a.text.contains("1 member(s) did not receive it") && a.text.contains("2 s2.fcs"), "{}", a.text);
    // deleting a group that owns gates needs "release"
    let d = app.run_tool("edit_sample_group", &j(r#"{"name":"Stimulated","delete":true}"#));
    assert!(d.is_error && d.text.contains("gates \"release\""), "{}", d.text);
    // delete everywhere: counted by what is really gone
    app.run_tool("apply_to_samples", &j(r#"{"sample":1,"population":["Cells"],"target":"all_samples"}"#));
    let del = app.run_tool("delete_population", &j(r#"{"population":["Cells"],"all_samples":true}"#));
    assert!(!del.is_error && del.text.contains("from 3 sample(s)"), "{}", del.text);
    let d = app.run_tool("edit_sample_group", &j(r#"{"name":"Stimulated","delete":true,"gates":"release"}"#));
    assert!(!d.is_error && app.session.group("Stimulated").is_none(), "{}", d.text);
    // the agent is told every command that takes a file, from the same table that checks them
    let f = app.run_tool("agent_folders", &j("{}"));
    assert!(f.text.contains("create_sample_group reads .csv/.tsv/.txt") && f.text.contains("summary_plot writes"), "{}", f.text);
    let _ = std::fs::remove_dir_all(&dir);
}

/// ALTRA-10: an experiment of stained samples is summed up, not listed one line per sample.
#[test]
fn finding_controls_among_many_stained_samples_sums_them_up() {
    let mut app = comp_app();
    let found = app.run_tool("find_single_stain_controls", &j("{}")).text;
    assert!(found.contains("2: sample.fcs - not named as a control") && !found.contains("No single-stain"), "{found}");
    let mut app = App::new();
    let mut rng = Rng::new(5);
    for i in 0..9 {
        let ev: Vec<f32> = (0..400).flat_map(|_| [50_000.0, 20_000.0, (rng.next_f64() * 5000.0) as f32, (rng.next_f64() * 9000.0) as f32]).collect();
        app.session.add_sample(LoadedSample::synthetic(&format!("donor{i}.fcs"), &["FSC-A", "SSC-A", "FITC-A", "PE-A"], vec![262_144.0; 4], ev));
    }
    let found = app.run_tool("find_single_stain_controls", &j("{}")).text;
    assert!(found.contains("9 samples are not named as controls") && found.contains("No single-stain, FMO or unstained tube") && !found.contains("4: donor4.fcs"), "{found}");
}

/// ALTRA-13: view_plot of different samples shares one range per channel, so a value sits at the same place on each
/// picture; "axes": "own" fits one sample.
#[test]
fn view_plot_shares_its_axes_across_samples() {
    let mut app = App::new();
    for (i, shift) in [0.0f32, 30_000.0].iter().enumerate() {
        let ev: Vec<f32> = (0..2000).flat_map(|k| [10_000.0 + shift + (k % 100) as f32 * 100.0, 5_000.0 + (k % 50) as f32 * 100.0]).collect();
        app.session.add_sample(LoadedSample::synthetic(&format!("s{i}.fcs"), &["FSC-A", "SSC-A"], vec![262_144.0; 2], ev));
    }
    let a = app.run_tool("view_plot", &j(r#"{"sample":0,"x_channel":"FSC-A","y_channel":"SSC-A"}"#));
    assert!(!a.is_error && a.text.contains("Axes shared with 1 other sample(s)"), "{}", a.text);
    let b = app.run_tool("view_plot", &j(r#"{"sample":1,"x_channel":"FSC-A","y_channel":"SSC-A"}"#));
    assert_eq!(a.png.as_ref().map(|p| p.len() > 0), Some(true));
    assert!(b.text.contains("Axes shared"), "{}", b.text);
    let own = app.run_tool("view_plot", &j(r#"{"sample":1,"x_channel":"FSC-A","y_channel":"SSC-A","axes":"own"}"#));
    assert!(!own.is_error && !own.text.contains("Axes shared"), "{}", own.text);
    assert!(app.run_tool("view_plot", &j(r#"{"sample":1,"x_channel":"FSC-A","axes":"mine"}"#)).is_error);
}

/// FR-21, FR-23: the methods text lists the markers of every panel, and a population first met in a later sample
/// sits under its parent in the hierarchy; a Boolean gives its expression.
#[test]
fn the_methods_text_covers_every_panel_and_nests_every_population_under_its_parent() {
    let mut app = App::new();
    let ev: Vec<f32> = (0..400).flat_map(|i| [i as f32 * 100.0, 50.0, (i % 40) as f32 * 100.0]).collect();
    app.session.add_sample(LoadedSample::synthetic("p1.fcs", &["FSC-A", "SSC-A", "FITC-A"], vec![262_144.0; 3], ev.clone()));
    app.session.add_sample(LoadedSample::synthetic("p2.fcs", &["FSC-A", "SSC-A", "PE-A"], vec![262_144.0; 3], ev));
    app.session.set_marker("FITC-A", Some("CD3"));
    app.session.set_marker("PE-A", Some("CD19"));
    app.run_tool("create_gate", &j(r#"{"sample":0,"parent":[],"name":"Cells","type":"interval","x_channel":"FSC-A","x_min":0,"x_max":30000}"#));
    app.run_tool("create_gate", &j(r#"{"sample":0,"parent":[],"name":"Other","type":"interval","x_channel":"FSC-A","x_min":30000,"x_max":40000}"#));
    app.run_tool("create_gate", &j(r#"{"sample":1,"parent":[],"name":"Cells","type":"interval","x_channel":"FSC-A","x_min":0,"x_max":30000}"#));
    app.run_tool("create_gate", &j(r#"{"sample":1,"parent":["Cells"],"name":"Small","type":"interval","x_channel":"FSC-A","x_min":0,"x_max":10000}"#));
    app.run_tool("create_gate", &j(r#"{"sample":1,"parent":["Cells"],"name":"Big","type":"interval","x_channel":"FSC-A","x_min":20000,"x_max":30000}"#));
    let r = app.run_tool("create_boolean", &j(r#"{"sample":1,"parent":["Cells"],"name":"Ends","op":"or","populations":[["Cells","Small"],["Cells","Big"]]}"#));
    assert!(!r.is_error, "{}", r.text);
    let m = app.methods_text();
    assert!(m.contains("Markers, 2 panels:") && m.contains("CD3") && m.contains("CD19"), "{m}");
    let (cells, small, other) = (m.find("  Cells:").unwrap(), m.find("    Small:").unwrap(), m.find("  Other:").unwrap());
    assert!(cells < small && small < other, "Small (first met in sample 1) goes under Cells, before Other:\n{m}");
    assert!(m.contains("Ends: Boolean: Cells/Small OR Cells/Big"), "{m}");
}

/// ALTRA-32: compare_groups stratified by batch (van Elteren) finds a difference that a batch shift hides.
#[test]
fn compare_groups_stratified_by_batch_sees_through_a_batch_shift() {
    let mut app = App::new();
    // event counts: within each batch group A has more; batch 2 has 1000 more for everyone
    let counts = [[150, 160, 170, 180, 110, 120, 130, 140], [1150, 1160, 1170, 1180, 1110, 1120, 1130, 1140]];
    for (b, row) in counts.iter().enumerate() {
        for (k, &n) in row.iter().enumerate() {
            let ev: Vec<f32> = (0..n).flat_map(|i| [i as f32, 1.0]).collect();
            app.session.add_sample(LoadedSample::synthetic(&format!("b{b}_{k}.fcs"), &["FSC-A", "SSC-A"], vec![262_144.0; 2], ev));
        }
    }
    for (name, s) in [("A", "[0,1,2,3,8,9,10,11]"), ("B", "[4,5,6,7,12,13,14,15]"), ("Batch1", "[0,1,2,3,4,5,6,7]"), ("Batch2", "[8,9,10,11,12,13,14,15]")] {
        assert!(!app.run_tool("create_sample_group", &j(&format!(r#"{{"name":"{name}","samples":{s}}}"#))).is_error);
    }
    let plain = app.run_tool("compare_groups", &j(r#"{"groups":["A","B"],"metric":"count"}"#));
    let strat = app.run_tool("compare_groups", &j(r#"{"groups":["A","B"],"metric":"count","strata":["Batch1","Batch2"]}"#));
    assert!(!strat.is_error && strat.text.contains("Van Elteren test") && strat.text.contains("(A higher)") && strat.text.contains("Batch2: A n = 4"), "{}", strat.text);
    let p = |t: &str, key: &str| -> f64 { let i = t.find(key).unwrap() + key.len(); t[i..].split(|c: char| !(c.is_ascii_digit() || c == '.')).next().unwrap().parse().unwrap() };
    assert!(p(&strat.text, "p = ") < p(&plain.text, "p = "), "stratified\n{}\nplain\n{}", strat.text, plain.text);
    // overlapping strata are refused
    assert!(app.run_tool("compare_groups", &j(r#"{"groups":["A","B"],"metric":"count","strata":["Batch1","A"]}"#)).is_error);
}

/// ALTRA-16: a threshold from a pooled group of control tubes, per batch, placed as bisectors in every tube of the batch.
#[test]
fn a_threshold_from_pooled_control_tubes_is_set_per_batch_and_placed() {
    let mut app = App::new();
    let mut rng = Rng::new(9);
    // batch b shifts everything by 1000 x b; tube 2 of each batch is stimulated (half its events bright)
    for b in 0..2 {
        for k in 0..3 {
            let ev: Vec<f32> = (0..2000).flat_map(|i| {
                let bright = k == 2 && i % 2 == 0;
                [50_000.0, (1000.0 * b as f64 + if bright { 20_000.0 } else { 0.0 } + rng.next_f64() * 500.0) as f32]
            }).collect();
            app.session.add_sample(LoadedSample::synthetic(&format!("b{b}_{k}.fcs"), &["FSC-A", "FITC-A"], vec![262_144.0; 2], ev));
        }
    }
    for (name, s) in [("Unstim", "[0,1,3,4]"), ("Batch1", "[0,1,2]"), ("Batch2", "[3,4,5]")] {
        assert!(!app.run_tool("create_sample_group", &j(&format!(r#"{{"name":"{name}","samples":{s}}}"#))).is_error);
    }
    let look = app.run_tool("threshold_from_group", &j(r#"{"group":"Unstim","population":[],"channel":"FITC-A","strata":["Batch1","Batch2"]}"#));
    assert!(!look.is_error && look.text.contains("Batch1: ") && look.text.contains("Batch2: ") && look.text.contains("of 2 tube(s)") && look.text.contains("Nothing was changed"), "{}", look.text);
    assert!(app.session.tree(2).children(GateTree::ROOT).unwrap().is_empty());
    let r = app.run_tool("threshold_from_group", &j(r#"{"group":"Unstim","population":[],"channel":"FITC-A","strata":["Batch1","Batch2"],"place_bisectors":true}"#));
    assert!(!r.is_error && r.text.contains("Bisectors placed") && r.text.contains("in 6 sample(s)"), "{}", r.text);
    // each batch's cut sits above its own negatives: about half of each stimulated tube is positive
    for s in [2usize, 5] {
        let kids = app.session.tree(s).children(GateTree::ROOT).unwrap().to_vec();
        let pos = kids.iter().copied().find(|&k| app.session.tree(s).name(k).unwrap().ends_with('+')).unwrap();
        let share = app.session.count(s, pos) as f64 / 2000.0;
        assert!((share - 0.5).abs() < 0.03, "sample {s}: {share}");
    }
}

/// Found on real Aurora files (Spasic PBMC reference group): an unmixed file from a spectral cytometer carries an
/// identity $SPILLOVER; it is recognised as unmixed and checked as such, not "compensated" with the identity.
#[test]
fn an_unmixed_spectral_file_with_an_identity_matrix_is_checked_as_unmixed() {
    let mut app = App::new();
    let mut rng = Rng::new(4);
    let ev: Vec<f32> = (0..4000).flat_map(|i| [50_000.0, if i % 3 == 0 { 30_000.0 } else { 0.0 } as f32 + (rng.next_f64() * 400.0 - 200.0) as f32, (rng.next_f64() * 400.0 - 200.0) as f32]).collect();
    let mut s = LoadedSample::synthetic("CD4 BV421 (Cells).fcs", &["FSC-A", "BV421-A", "PE-A"], vec![4_194_304.0; 3], ev);
    s.keywords.insert("$CYT".into(), "Aurora".into());
    s.keywords.insert("$SPILLOVER".into(), "2,BV421-A,PE-A,1,0.000001,0.000001,1".into());
    assert!(s.unmixed_in_file() && s.precompensated() == vec!["BV421-A".to_string(), "PE-A".to_string()]);
    app.session.add_sample(s);
    let r = app.run_tool("check_compensation", &j(r#"{"sample":0}"#));
    assert!(!r.is_error && r.text.contains("no matrix") && r.text.contains("already compensated or unmixed"), "{}", r.text);
}

/// Found on the Spasic Aurora reference group: an unmixed single-stain control is judged only through its own dye's
/// channel, with the spectral cofactor, and the autofluorescence parameter is named as such.
#[test]
fn an_unmixed_single_stain_control_is_judged_through_its_own_channel() {
    // BV421 stained (30 %); AF carries its own bright events and PE's negatives fall as AF rises (an AF residual
    // between two channels without this control's stain)
    let make = |name: &str| {
        let mut rng = Rng::new(12);
        let mut g = move |sd: f64| (rng.next_f64() + rng.next_f64() + rng.next_f64() - 1.5) * 2.0 * sd;
        let ev: Vec<f32> = (0..6000)
            .flat_map(|i| {
                let bv = if i % 10 < 3 { 60_000.0 + g(8000.0) } else { g(900.0) };
                let af = if i % 7 < 2 { 40_000.0 + g(6000.0) } else { g(900.0) };
                let pe = g(900.0) - if af > 20_000.0 { 1500.0 } else { 0.0 };
                [50_000.0, bv as f32, pe as f32, af as f32]
            })
            .collect();
        let mut s = LoadedSample::synthetic(name, &["FSC-A", "BV421-A", "PE-A", "AF-A"], vec![4_194_304.0; 4], ev);
        s.keywords.insert("$CYT".into(), "Aurora".into());
        s.keywords.insert("$SPILLOVER".into(), "3,BV421-A,PE-A,AF-A,1,0.000001,0,0,1,0,0,0,1".into());
        s
    };
    let mut app = App::new();
    app.session.add_sample(make("CD3 BV421 (Cells).fcs"));
    let r = app.run_tool("check_compensation", &j(r#"{"sample":0}"#));
    assert!(!r.is_error && r.text.contains("single-stain control for BV421-A") && r.text.contains("spectral cofactor"), "{}", r.text);
    assert!(!r.text.contains("-> PE-A"), "only BV421-A is A in its own control: {}", r.text);
    // a fully stained sample: every pair is measured, and the AF residual is named as autofluorescence
    let mut app = App::new();
    app.session.add_sample(make("donor 7.fcs"));
    let r = app.run_tool("check_compensation", &j(r#"{"sample":0}"#));
    assert!(!r.is_error && !r.text.contains("single-stain") && r.text.contains("AF-A (autofluorescence) -> PE-A"), "{}", r.text);
}

/// QC benchmark (run by hand): every .fcs in $SF_QC_BENCH is cleaned by the four methods exactly as the QC screen and
/// run_qc clean it (defaults), and each mask is written next to it as <name>.SF_<method> (one byte per event, 1 kept).
#[test]
#[ignore]
fn qc_bench_writes_the_apps_cleaning_masks() {
    let Some(dir) = std::env::var_os("SF_QC_BENCH").map(std::path::PathBuf::from) else { return };
    let mut files: Vec<_> = std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.extension().is_some_and(|e| e == "fcs")).collect();
    files.sort();
    let tag = std::env::var("SF_QC_TAG").unwrap_or_else(|_| "SF".into());
    let paper = std::env::var_os("SF_QC_PAPER").is_some();
    // SF_QC_METHODS=a,b runs only those methods; masks already written are kept (a run that stops can be resumed)
    let only: Option<Vec<String>> = std::env::var("SF_QC_METHODS").ok().map(|v| v.split(',').map(str::to_string).collect());
    for p in files {
        let name = p.file_stem().unwrap().to_string_lossy().to_string();
        let todo: Vec<&str> = super::assistant_qc::CLEAN_METHODS
            .iter()
            .map(|(m, _)| *m)
            .filter(|m| only.as_ref().is_none_or(|o| o.iter().any(|x| x == m)) && !dir.join(format!("{name}.{tag}_{m}")).exists())
            .collect();
        if todo.is_empty() {
            continue;
        }
        let s = LoadedSample::from_fcs(&p).unwrap();
        for m in todo {
            let t0 = std::time::Instant::now();
            match super::assistant_qc::clean_sample(&s, m, paper) {
                Ok((keep, detail)) => {
                    std::fs::write(dir.join(format!("{name}.{tag}_{m}")), keep.iter().map(|&k| k as u8).collect::<Vec<u8>>()).unwrap();
                    let gone = keep.iter().filter(|k| !**k).count();
                    println!("BENCH {name:<13} {m:<9} removed {:6.2} %  ({:.1} s)  {detail}", 100.0 * gone as f64 / keep.len() as f64, t0.elapsed().as_secs_f64());
                }
                Err(e) => println!("BENCH {name:<13} {m:<9} ERROR {e}"),
            }
        }
    }
}

/// Four clusters (CD3 low/high x CD4 low/high, 1,000 events each) with a negative tail on both channels.
fn app_with_clusters() -> App {
    let mut app = App::new();
    let mut rng = Rng::new(11);
    let mut n = move || {
        let (u, v) = (rng.next_f64().max(1e-300), rng.next_f64());
        (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
    };
    let mut ev = Vec::new();
    for (mx, my) in [(0.0, 0.0), (20_000.0, 0.0), (0.0, 20_000.0), (20_000.0, 20_000.0)] {
        for _ in 0..1000 {
            let x: f64 = mx + n() * (150.0 + 0.1 * mx);
            let y: f64 = my + n() * (150.0 + 0.1 * my);
            ev.extend([100_000.0 + 5000.0 * n(), 50_000.0 + 5000.0 * n(), x, y].map(|v| v as f32));
        }
    }
    app.session.add_sample(LoadedSample::synthetic("c.fcs", &["FSC-A", "SSC-A", "CD3-A", "CD4-A"], vec![262_144.0; 4], ev));
    app
}

/// CD3/CD4/CD8/CD56 events: T cells (CD3+) are CD4+ or CD8+, never both; NK cells (CD3- CD56+); a rare CD3+ CD4+ CD8+
/// population of `rare` events; and the rest negative. Values in raw units, logicle-separated.
fn lineage_app(rare: usize) -> App {
    fn g(r: &mut Rng) -> f64 {
        let (u, v) = (r.next_f64().max(1e-300), r.next_f64());
        (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
    }
    fn push(ev: &mut Vec<f32>, r: &mut Rng, cd3: bool, cd4: bool, cd8: bool, cd56: bool) {
        let val = |on: bool, m: f64, r: &mut Rng| if on { (m * (1.0 + 0.15 * g(r))) as f32 } else { (150.0 * g(r)) as f32 };
        ev.extend([(60_000.0 + 5000.0 * g(r)) as f32, (20_000.0 + 3000.0 * g(r)) as f32]);
        let a = val(cd3, 20_000.0, r);
        let b = val(cd4, 8_000.0, r);
        let c = val(cd8, 30_000.0, r);
        let d = val(cd56, 12_000.0, r);
        ev.extend([a, b, c, d]);
    }
    let mut app = App::new();
    let mut r = Rng::new(21);
    let mut ev: Vec<f32> = Vec::new();
    for (count, cd3, cd4, cd8, cd56) in [(1200, true, true, false, false), (700, true, false, true, false), (500, false, false, false, true), (600, false, false, false, false), (rare, true, true, true, false)] {
        for _ in 0..count {
            push(&mut ev, &mut r, cd3, cd4, cd8, cd56);
        }
    }
    app.session.add_sample(LoadedSample::synthetic("lin.fcs", &["FSC-A", "SSC-A", "CD3-A", "CD4-A", "CD8-A", "CD56-A"], vec![262_144.0; 6], ev));
    for (c, m) in [("CD3-A", "CD3"), ("CD4-A", "CD4"), ("CD8-A", "CD8"), ("CD56-A", "CD56")] {
        assert!(!app.run_tool("set_marker", &j(&format!(r#"{{"channel":"{c}","marker":"{m}"}}"#))).is_error);
    }
    app
}

#[test]
fn the_agent_makes_flowjo_gate_tools_and_suggests_transforms() {
    let mut app = app_with_clusters();
    // gates on peaks: two peaks on CD3, every event in one of them
    let p = app.run_tool("create_gate", &j(r#"{"parent":[],"type":"peaks","x_channel":"CD3-A"}"#));
    assert!(!p.is_error && p.text.contains("2 peak(s)") && p.text.matches("Created").count() == 2, "{}", p.text);
    let t = app.session.tree(0);
    let (a, b) = (t.find(&["CD3 peak 1"]).unwrap(), t.find(&["CD3 peak 2"]).unwrap());
    assert_eq!((app.session.count(0, a), app.session.count(0, b)), (2000, 2000));
    // automatic curly quadrant: four sectors, each holding one cluster
    let q = app.run_tool("create_gate", &j(r#"{"parent":[],"type":"auto_quadrant","x_channel":"CD3-A","y_channel":"CD4-A","curly":true}"#));
    assert!(!q.is_error && q.text.contains("Crosshair at the valleys") && q.text.contains("Curliness fitted"), "{}", q.text);
    for name in ["CD3+ CD4+", "CD3- CD4+", "CD3- CD4-", "CD3+ CD4-"] {
        let k = app.session.tree(0).find(&[name]).unwrap_or_else(|| panic!("{name}"));
        assert!(matches!(app.session.gate_of(0, k).unwrap().kind, GateKind::CurlyQuad(_)));
        assert_eq!(app.session.count(0, k), 1000, "{name}");
    }
    // straighten it through edit_gate: the four move together
    let e = app.run_tool("edit_gate", &j(r#"{"population":["CD3+ CD4+"],"curliness_x":0,"curliness_y":0}"#));
    assert!(!e.is_error && e.text.matches("→").count() == 4, "{}", e.text);
    // percentile and tethered range gates report their edges and follow the parent
    let pc = app.run_tool("create_gate", &j(r#"{"parent":["CD3 peak 2"],"name":"Top","type":"percentile","x_channel":"CD4-A","low_percentile":75,"high_percentile":100}"#));
    assert!(!pc.is_error && pc.text.contains("Edges on this sample") && pc.text.contains("500 events"), "{}", pc.text);
    let pc1 = app.run_tool("create_gate", &j(r#"{"parent":["CD3 peak 1"],"name":"Top","type":"percentile","x_channel":"CD4-A","low_percentile":50,"high_percentile":100}"#));
    assert!(!pc1.is_error && pc1.text.contains("1,000 events"), "{}", pc1.text);
    let th = app.run_tool("create_gate", &j(r#"{"parent":[],"name":"Bright","type":"tethered","x_channel":"CD4-A","percentile":50,"factor":1}"#));
    assert!(!th.is_error && th.text.contains("2,000 events") && !th.text.contains("at or below zero"), "{}", th.text);
    let ed = app.run_tool("edit_gate", &j(r#"{"population":["CD3 peak 1","Top"],"low_percentile":75}"#));
    assert!(!ed.is_error && ed.text.contains("1,000 → 500"), "{}", ed.text);
    // clone: the "Top" under peak 2 already has this rule, so nothing changes; after another edit it follows
    let cl = app.run_tool("edit_gate", &j(r#"{"population":["CD3 peak 1","Top"],"clone_same_named":true}"#));
    assert!(!cl.is_error && cl.text.contains("nothing changed"), "{}", cl.text);
    let ed2 = app.run_tool("edit_gate", &j(r#"{"population":["CD3 peak 1","Top"],"low_percentile":90}"#));
    assert!(!ed2.is_error, "{}", ed2.text);
    let cl2 = app.run_tool("edit_gate", &j(r#"{"population":["CD3 peak 1","Top"],"clone_same_named":true}"#));
    assert!(!cl2.is_error && cl2.text.contains("onto 1 same-named"), "{}", cl2.text);
    let top2 = app.session.tree(0).find(&["CD3 peak 2", "Top"]).unwrap();
    assert_eq!(app.session.count(0, top2), 200);
    // the transform suggestion: linear for scatter, logicle for the fluorescence with its negative tail
    let s = app.run_tool("suggest_transform", &j(r#"{"population":[],"channels":["FSC-A","CD3-A"]}"#));
    // known truth: the negatives are half of a normal of SD 150, so r ~ -1.96 x 150 and W = (4.5 - log10(262144/r))/2 ~ 0.77
    assert!(!s.is_error && s.text.contains("FSC-A: linear") && s.text.contains("CD3-A: logicle (T 262144, W 0.770, M 4.500, A 0.000)") && s.text.contains("Nothing was changed"), "{}", s.text);
    assert!(s.text.contains("as Hyperlog"), "{}", s.text);
    let bad = app.run_tool("create_gate", &j(r#"{"parent":[],"type":"peaks","x_channel":"FSC-A"}"#));
    assert!(bad.is_error && bad.text.contains("Too few peaks"), "{}", bad.text);
}

#[test]
fn the_agent_sees_the_samples_as_their_plate_with_a_value_per_well() {
    let mut app = App::new();
    let none = app.run_tool("plate_map", &j("{}"));
    assert!(none.is_error);
    for (name, n) in [("Specimen_001_A1_A01_001.fcs", 400usize), ("Specimen_001_A2_A02_002.fcs", 200), ("Specimen_001_H12_H12_096.fcs", 100), ("beads.fcs", 50)] {
        let ev: Vec<f32> = (0..n).flat_map(|i| [i as f32, 1.0]).collect();
        app.session.add_sample(LoadedSample::synthetic(name, &["FSC-A", "SSC-A"], vec![1024.0; 2], ev));
    }
    let out = app.run_tool("plate_map", &j(r#"{"metric":"count"}"#));
    assert!(!out.is_error && out.png.is_some(), "{}", out.text);
    assert!(out.text.starts_with("96 wells · 3 samples placed · 1 with no well; each well: events of All Events"), "{}", out.text);
    assert!(out.text.contains("Colour scale (viridis, perceptually uniform): 100 (dark purple) to 400 (yellow)"), "{}", out.text);
    assert!(out.text.contains("\nA\t400\t200\t.\t") && out.text.contains("Note: beads.fcs: no well"), "{}", out.text);
    let med = app.run_tool("plate_map", &j(r#"{"metric":"median","channel":"FSC-A"}"#));
    assert!(!med.is_error && med.text.contains("\nA\t200\t99.50\t"), "{}", med.text);
    assert!(app.run_tool("plate_map", &j(r#"{"metric":"median"}"#)).is_error, "median needs a channel");
}

/// Plan I6: `hyperfinder` for agents reproduces a population made of two gates (a rectangle on A/B, then an interval
/// on C) from All Events, reports training and validation scores, adds HyFi- gates that keep their search, and the
/// search runs again from the gate to the same result.
#[test]
fn an_agent_finds_sortable_hyfi_gates_and_runs_the_saved_search_again() {
    let mut app = App::new();
    let mut rng = Rng::new(91);
    let events: Vec<f32> = (0..8000).flat_map(|_| (0..4).map(|_| (200.0 + 9800.0 * rng.next_f64()) as f32).collect::<Vec<_>>()).collect();
    app.session.add_sample(LoadedSample::synthetic("hf.fcs", &["A-A", "B-A", "C-A", "D-A"], vec![10_000.0; 4], events));
    app.set_headless();
    let run = |app: &mut App, name: &str, input: &str| {
        let out = app.run_tool(name, &j(input));
        assert!(!out.is_error, "{name}: {}", out.text);
        out
    };
    run(&mut app, "create_gate", r#"{"parent":[],"name":"Box","type":"rectangle","x_channel":"A-A","y_channel":"B-A","x_min":3000,"x_max":7000,"y_min":2000,"y_max":6000}"#);
    run(&mut app, "create_gate", r#"{"parent":["Box"],"name":"Target","type":"interval","x_channel":"C-A","x_min":5000,"x_max":10000}"#);
    let r = run(&mut app, "hyperfinder", r#"{"target":["Box","Target"],"parent":[],"channels":["A-A","B-A","C-A","D-A"],"seed":3}"#);
    eprintln!("{}", r.text);
    assert!(r.text.contains("Nothing was changed"), "{}", r.text);
    let r = run(&mut app, "hyperfinder", r#"{"target":["Box","Target"],"parent":[],"channels":["A-A","B-A","C-A","D-A"],"seed":3,"apply":true}"#);
    assert!(r.text.contains("Added HyFi-Target"), "{}", r.text);
    let t = app.session.tree(0).clone();
    let all = t.self_and_descendants(GateTree::ROOT).unwrap();
    let last = all.iter().copied().find(|&n| t.name(n).ok() == Some("HyFi-Target")).expect("the last gate is named HyFi-Target");
    let target = t.find(&["Box", "Target"]).unwrap();
    let (got, want) = (app.session.count(0, last) as f64, app.session.count(0, target) as f64);
    assert!((got - want).abs() / want < 0.05, "HyFi-Target {got} vs Target {want}");
    assert!(app.session.node_settings(0, last).is_some(), "the last gate keeps its search");
    let path = t.path(last).unwrap();
    let rr = run(&mut app, "hyperfinder", &format!(r#"{{"rerun":{}}}"#, sf_core::json::Json::Arr(path.iter().map(|p| sf_core::json::Json::Str(p.clone())).collect()).write()));
    let body = |s: &str| s.lines().filter(|l| l.contains("F1") || l.contains("F-beta")).map(str::to_string).collect::<Vec<_>>();
    assert!(!body(&r.text).is_empty(), "{}", r.text);
    assert_eq!(body(&rr.text), body(&r.text), "the saved search gives the same gates");
    // FlowJo export carries the gates
    let (xml, _) = app.session.to_wsp();
    assert!(xml.contains("HyFi-Target"));
    assert!(app.run_tool("hyperfinder", &j(r#"{"target":["Nope"]}"#)).is_error);
    assert!(app.run_tool("hyperfinder", &j(r#"{"rerun":["Box"]}"#)).text.contains("keeps no search"));
}

/// Plan I4/I5: parameter classes and the file's matrix through the agent tools, and scaling rules (preview, apply,
/// estimate W) that change nothing until applied.
#[test]
fn an_agent_reads_parameter_classes_reunmixes_an_s8_file_and_sets_scaling_rules() {
    let mut app = App::new();
    let (path, _) = crate::s8_fixture::write("ui_classes", 2000, 5);
    app.session.add_sample(LoadedSample::from_fcs(&path).unwrap());
    crate::s8_fixture::remove(&path);
    app.set_headless();
    let run = |app: &mut App, name: &str, input: &str| {
        let out = app.run_tool(name, &j(input));
        assert!(!out.is_error, "{name}: {}", out.text);
        out
    };
    let c = run(&mut app, "parameter_classes", "{}");
    eprintln!("{}", c.text);
    assert!(c.text.to_lowercase().contains("unmixed by the instrument"), "{}", c.text);
    assert!(c.text.contains("Raw detectors are hidden") && c.text.contains("UNMIXING_MATRIX") && c.text.contains("not reproduce"), "{}", c.text);
    let u = run(&mut app, "reunmix_from_file", "{}");
    assert!(u.text.contains("3 dyes over 6 detectors"), "{}", u.text);
    assert!(app.session.sample(0).channels.iter().any(|c| c.starts_with("Unmix-")));
    // rules: nothing saved in tests; preview and apply take them inline
    let before = app.session.default_scale_of(0, "UV1-A");
    let rules = r#"[{"condition":"class","value":"raw_detector","transform":{"kind":"arcsinh","cofactor":150}},{"cytometer":"S8","condition":"regex","value":"::","transform":{"kind":"logicle","w":"auto"}}]"#;
    let p = run(&mut app, "scale_rules", &format!(r#"{{"action":"preview","rules":{rules}}}"#));
    assert!(p.text.contains("UV1-A: rule 1 -> arcsinh"), "{}", p.text);
    assert!(p.text.contains("BV421-A :: CD4-A: rule 2 -> logicle"), "{}", p.text);
    assert!(p.text.contains("FSC-A: no rule"), "{}", p.text);
    assert_eq!(app.session.default_scale_of(0, "UV1-A"), before, "preview changes nothing");
    run(&mut app, "scale_rules", &format!(r#"{{"action":"apply","rules":{rules}}}"#));
    assert_eq!(app.session.default_scale_of(0, "UV1-A"), ScaleSpec::Arcsinh { cofactor: 150.0 });
    // saved with the workspace
    let ws = app.session.to_workspace_json().write();
    assert!(ws.contains("scale_defaults"));
    run(&mut app, "scale_rules", r#"{"action":"clear"}"#);
    assert_eq!(app.session.default_scale_of(0, "UV1-A"), before);
    let w = run(&mut app, "scale_rules", r#"{"action":"estimate_width","channel":"BV421-A :: CD4-A"}"#);
    assert!(w.text.contains("logicle W =") && w.text.contains("Nothing changed"), "{}", w.text);
    run(&mut app, "scale_rules", r#"{"action":"robust_range","on":true}"#);
    assert!(app.session.robust_range);
    assert!(app.run_tool("scale_rules", &j(r#"{"action":"set","rules":[{"condition":"regex","value":"(","transform":{"kind":"linear"}}]}"#)).is_error);
}

/// A tethered gate tied to a percentile at or below zero says the factor moves its edge the wrong way: 2 x a median
/// of -30 is -60, below the median (uncompensated BV421 on a real Treg tube had a median of -31.6).
#[test]
fn a_tethered_gate_on_a_negative_median_warns_that_the_factor_goes_the_wrong_way() {
    let mut app = App::new();
    let ev: Vec<f32> = (0..1000).flat_map(|i| [1000.0 + i as f32, -80.0 + 0.1 * i as f32]).collect();
    app.session.add_sample(LoadedSample::synthetic("neg.fcs", &["FSC-A", "BV421-A"], vec![262144.0; 2], ev));
    let t = app.run_tool("create_gate", &j(r#"{"parent":[],"name":"Above 2x","type":"tethered","x_channel":"BV421-A","percentile":50,"factor":2}"#));
    assert!(!t.is_error && t.text.contains("at or below zero") && t.text.contains("lies below it"), "{}", t.text);
    let k = app.session.tree(0).find(&["Above 2x"]).unwrap();
    assert!(app.session.count(0, k) > 500, "the edge fell below the median, so more than half stay in");
}

#[test]
fn coexpression_finds_exclusive_and_linked_markers_and_the_combinations_independence_misses() {
    use sf_core::json::Json;
    let mut app = lineage_app(30);
    let out = app.run_tool("inspect_marker_coexpression", &j(r#"{"population":[],"markers":["CD3","CD4","CD8","CD56"]}"#));
    assert!(!out.is_error, "{}", out.text);
    let d = out.data.clone().expect("numbers too");
    // every marker's valley sits between its populations: the shares positive are known
    let pct = |m: &str| d.get("markers").and_then(Json::as_arr).unwrap().iter().find(|x| x.get("marker").and_then(Json::as_str) == Some(m)).and_then(|x| x.get("pct_positive")).and_then(Json::as_f64).unwrap();
    let n = 3030.0;
    assert!((pct("CD3") - 100.0 * 1930.0 / n).abs() < 0.5, "CD3 {}", pct("CD3"));
    assert!((pct("CD4") - 100.0 * 1230.0 / n).abs() < 0.5, "CD4 {}", pct("CD4"));
    assert!((pct("CD56") - 100.0 * 500.0 / n).abs() < 0.5);
    let pair = |a: &str, b: &str| d.get("pairs").and_then(Json::as_arr).unwrap().iter().find(|p| p.get("a").and_then(Json::as_str) == Some(a) && p.get("b").and_then(Json::as_str) == Some(b)).cloned().unwrap();
    let phi = |a: &str, b: &str| pair(a, b).get("phi").and_then(Json::as_f64).unwrap();
    assert!(phi("CD3", "CD56") < -0.3, "NK cells are CD3-: {}", phi("CD3", "CD56"));
    assert!(phi("CD3", "CD4") > 0.3);
    assert_eq!(pair("CD4", "CD8").get("pp").and_then(Json::as_f64), Some(30.0), "the 30 double positives");
    // CD4 and CD8 exclude each other, so independence predicts many more double positives than the 30 there are
    let names = |key: &str| -> Vec<String> { d.get(key).and_then(Json::as_arr).unwrap().iter().filter_map(|c| c.get("phenotype").and_then(Json::as_str).map(String::from)).collect() };
    assert!(names("depleted").iter().any(|p| p == "CD3+ CD4+ CD8+ CD56-"), "{:?}", names("depleted"));
    assert!(names("enriched").iter().any(|p| p == "CD3- CD4- CD8- CD56+") && names("enriched").iter().any(|p| p == "CD3+ CD4+ CD8- CD56-"), "{:?}", names("enriched"));
    assert!(out.text.contains("exclusive") && out.text.contains("Independence is rarely the biology"), "{}", out.text);
    // a given threshold wins
    let given = app.run_tool("inspect_marker_coexpression", &j(r#"{"population":[],"markers":["CD3","CD4"],"thresholds":{"CD4":1000000}}"#));
    assert!(given.text.contains("CD4 (CD4-A): threshold 1000000, given -> 0.00% positive"), "{}", given.text);
    assert!(app.run_tool("inspect_marker_coexpression", &j(r#"{"population":[],"markers":["CD3"]}"#)).is_error);
}

#[test]
fn rare_populations_are_found_with_their_count_interval_and_what_sets_them_apart() {
    use sf_core::json::Json;
    let mut app = lineage_app(30);
    let out = app.run_tool("detect_rare_populations", &j(r#"{"population":[],"markers":["CD3","CD4","CD8","CD56"]}"#));
    assert!(!out.is_error, "{}", out.text);
    let d = out.data.clone().unwrap();
    let rare = d.get("rare").and_then(Json::as_arr).unwrap();
    assert_eq!(rare.len(), 1, "{}", out.text);
    let r = &rare[0];
    let events = r.get("events").and_then(Json::as_f64).unwrap();
    assert!((28.0..=32.0).contains(&events), "{}", out.text);
    let ci = r.get("pct_ci").and_then(Json::as_arr).unwrap();
    let pct = r.get("pct").and_then(Json::as_f64).unwrap();
    assert!(ci[0].as_f64().unwrap() < pct && pct < ci[1].as_f64().unwrap());
    assert!(r.get("neighbour_purity").and_then(Json::as_f64).unwrap() > 0.8, "an island: {}", out.text);
    assert!(out.text.contains("CD8high") || out.text.contains("CD4high"), "{}", out.text);
    assert_eq!(d.get("method").and_then(|m| m.get("actual")).and_then(Json::as_str), Some("xshift"));
    assert_eq!(d.get("analysed_events").and_then(Json::as_f64), Some(3030.0));
    // a seeded sample when capped, and the same answer twice
    let capped = app.run_tool("detect_rare_populations", &j(r#"{"population":[],"markers":["CD3","CD4","CD8","CD56"],"max_events":1000,"min_events":5}"#));
    assert_eq!(capped.data.as_ref().and_then(|d| d.get("analysed_events")).and_then(Json::as_f64), Some(1000.0), "{}", capped.text);
    assert!(capped.text.contains("a seeded sample of"), "{}", capped.text);
    assert_eq!(app.run_tool("detect_rare_populations", &j(r#"{"population":[],"markers":["CD3","CD4","CD8","CD56"],"max_events":1000,"min_events":5}"#)).text, capped.text);
    // without the rare cells there is none
    let mut clean = lineage_app(0);
    let none = clean.run_tool("detect_rare_populations", &j(r#"{"population":[],"markers":["CD3","CD4","CD8","CD56"]}"#));
    assert_eq!(none.data.as_ref().and_then(|d| d.get("rare")).and_then(Json::as_arr).map(|a| a.len()), Some(0), "{}", none.text);
}

#[test]
fn gate_candidates_are_compared_by_count_edge_and_overlap() {
    use sf_core::json::Json;
    let mut app = lineage_app(0);
    // a CD3 gate in the empty valley and one cutting through the positives
    let valley = r#"{"sample":0,"parent":[],"name":"T valley","type":"interval","x_channel":"CD3-A","x_min":3000,"x_max":262144}"#;
    let tight = r#"{"sample":0,"parent":[],"name":"T tight","type":"interval","x_channel":"CD3-A","x_min":20000,"x_max":262144}"#;
    assert!(!app.run_tool("create_gate", &j(valley)).is_error && !app.run_tool("create_gate", &j(tight)).is_error);
    let out = app.run_tool("compare_gate_candidates", &j(r#"{"candidates":[["T valley"],["T tight"]]}"#));
    assert!(!out.is_error, "{}", out.text);
    let d = out.data.clone().unwrap();
    let cands = d.get("candidates").and_then(Json::as_arr).unwrap();
    let ev = |i: usize| cands[i].get("events").and_then(Json::as_f64).unwrap();
    assert_eq!(ev(0), 1900.0);
    assert!(ev(1) > 700.0 && ev(1) < 1300.0, "about half the positives: {}", ev(1));
    let sens = |i: usize| cands[i].get("edge_sensitivity_pct").and_then(Json::as_f64).unwrap();
    assert!(sens(0) < 0.5 && sens(1) > 2.0, "{} {}", sens(0), sens(1));
    assert_eq!(d.get("steadiest").and_then(Json::as_f64), Some(0.0));
    let pair = &d.get("pairs").and_then(Json::as_arr).unwrap()[0];
    let jac = pair.get("jaccard").and_then(Json::as_f64).unwrap();
    assert!((jac - ev(1) / ev(0)).abs() < 1e-9, "the tight gate lies inside the other: {jac}");
    assert_eq!(pair.get("only_b").and_then(Json::as_f64), Some(0.0));
    assert!(out.text.contains("Steadiest edge: T valley") && out.text.contains("more than the counting error"), "{}", out.text);
    assert!(app.run_tool("compare_gate_candidates", &j(r#"{"candidates":[["T valley"]]}"#)).is_error);
    assert!(app.run_tool("compare_gate_candidates", &j(r#"{"candidates":[["T valley"],[]]}"#)).is_error);
}

/// `annotate_cells` (GateMeClass): a marker table names the lineage populations; counts per type come back, the
/// CD4+CD8+ events no row fits stay unassigned, a CSV table gives the same answer, and the types become populations
/// only when asked (one undo step).
#[test]
fn an_agent_annotates_cell_types_from_a_marker_table() {
    use sf_core::json::Json;
    let mut app = lineage_app(30);
    let table = r#"{"Th":"CD3+CD4+CD8-","Tc":{"CD3":"+","CD4":"-","CD8":"+"},"NK":"CD3-CD56+","Other":{"CD3":"-","CD56":"-"}}"#;
    let out = app.run_tool("annotate_cells", &j(&format!(r#"{{"population":[],"marker_table":{table}}}"#)));
    assert!(!out.is_error, "{}", out.text);
    eprintln!("{}", out.text);
    let d = out.data.clone().unwrap();
    let s0 = &d.get("samples").and_then(Json::as_arr).unwrap()[0];
    let count = |t: &str| s0.get("types").and_then(Json::as_arr).unwrap().iter().find(|x| x.get("type").and_then(Json::as_str) == Some(t)).and_then(|x| x.get("count")).and_then(Json::as_f64).unwrap();
    for (t, want) in [("Th", 1200.0), ("Tc", 700.0), ("NK", 500.0), ("Other", 600.0)] {
        assert!((count(t) - want).abs() <= 0.01 * want, "{t}: {} of {want}", count(t));
    }
    let unassigned = s0.get("unassigned").and_then(Json::as_f64).unwrap();
    assert!((25.0..=50.0).contains(&unassigned), "the 30 CD4+CD8+ T cells fit no row: {unassigned}");
    assert!(out.text.contains("Nothing was changed") && out.text.contains("CD3 in all events"), "{}", out.text);
    assert_eq!(app.session.tree(0).children(GateTree::ROOT).unwrap().len(), 0);
    // the same table from a CSV file (wide: type, then a column per marker)
    let path = std::env::temp_dir().join(format!("sf_annotate_{}.csv", std::process::id()));
    std::fs::write(&path, "Cell,CD3,CD4,CD8,CD56\nTh,+,+,-,*\nTc,+,-,+,*\nNK,-,*,*,+\nOther,-,*,*,-\n").unwrap();
    let csv = app.run_tool("annotate_cells", &j(&format!(r#"{{"population":[],"path":{}}}"#, Json::Str(path.display().to_string()).write())));
    let _ = std::fs::remove_file(&path);
    assert!(!csv.is_error, "{}", csv.text);
    assert_eq!(csv.data.as_ref().unwrap().get("samples"), d.get("samples"), "a CSV table annotates as the inline one");
    // populations on request, one undo step
    let made = app.run_tool("annotate_cells", &j(&format!(r#"{{"population":[],"marker_table":{table},"make_populations":true}}"#)));
    assert!(!made.is_error && made.text.contains("Made 4 population(s)"), "{}", made.text);
    let th = app.session.tree(0).find(&["GMC: Th"]).expect("GMC: Th");
    assert_eq!(app.session.count(0, th) as f64, count("Th"));
    assert!(!app.run_tool("undo", &j(r#"{"sample":0}"#)).is_error);
    assert!(app.session.tree(0).find(&["GMC: Th"]).is_none(), "one undo step takes all four back");
    // a drawn gate of the same name is never replaced
    assert!(!app.run_tool("create_gate", &j(r#"{"parent":[],"name":"GMC: NK","type":"interval","x_channel":"CD56-A","x_min":5000,"x_max":100000}"#)).is_error);
    let clash = app.run_tool("annotate_cells", &j(&format!(r#"{{"population":[],"marker_table":{table},"make_populations":true}}"#)));
    assert!(clash.is_error && clash.text.contains("already has a drawn gate"), "{}", clash.text);
    // bad tables say what is wrong
    assert!(app.run_tool("annotate_cells", &j(r#"{"population":[],"marker_table":{"X":"CD99+"}}"#)).text.contains("known marker"));
    assert!(app.run_tool("annotate_cells", &j(r#"{"population":[],"marker_table":{"X":{"CD3":"maybe"}}}"#)).is_error);
    assert!(app.run_tool("annotate_cells", &j(r#"{"population":[]}"#)).text.contains("marker_table"));
}

/// `dafi_refine_gate` (DAFi): a rectangle drawn too tight on the CD4 T cells' CD3 axis cuts the population; the
/// clusters whose centres lie inside it bring the whole population back. Requested and used k are reported, and the
/// refined population is made only on request.
#[test]
fn an_agent_refines_a_tight_gate_by_dafi() {
    use sf_core::json::Json;
    let mut app = lineage_app(0);
    assert!(!app.run_tool("create_gate", &j(r#"{"parent":[],"name":"Th box","type":"rectangle","x_channel":"CD3-A","y_channel":"CD4-A","x_min":18000,"x_max":200000,"y_min":4000,"y_max":200000}"#)).is_error);
    let gate_count = app.session.count(0, app.session.tree(0).find(&["Th box"]).unwrap());
    assert!(gate_count < 1100, "the drawn gate cuts the 1200 CD4 T cells: {gate_count}");
    let out = app.run_tool("dafi_refine_gate", &j(r#"{"gate":["Th box"],"channels":["CD3","CD4","CD8","CD56"],"k":4}"#));
    assert!(!out.is_error, "{}", out.text);
    eprintln!("{}", out.text);
    let s = &out.data.as_ref().unwrap().get("samples").and_then(Json::as_arr).unwrap()[0];
    let v = |k: &str| s.get(k).and_then(Json::as_f64).unwrap();
    assert_eq!((v("k_requested"), v("k_used")), (4.0, 4.0));
    assert_eq!(v("gate_events"), gate_count as f64);
    assert!((1190.0..=1210.0).contains(&v("dafi_events")), "DAFi keeps the whole population: {}", v("dafi_events"));
    assert_eq!(v("added") - v("removed"), v("dafi_events") - v("gate_events"));
    assert!(out.text.contains("Nothing was changed"), "{}", out.text);
    // k above the events' cap is reported as used
    let capped = app.run_tool("dafi_refine_gate", &j(r#"{"gate":["Th box"],"k":100000}"#));
    assert!(capped.text.contains("k requested 100000, used 300"), "{}", capped.text);
    let made = app.run_tool("dafi_refine_gate", &j(r#"{"gate":["Th box"],"channels":["CD3","CD4","CD8","CD56"],"k":4,"make_population":true}"#));
    assert!(!made.is_error, "{}", made.text);
    let n = app.session.tree(0).find(&["DAFi Th box"]).expect("the refined population");
    assert_eq!(app.session.count(0, n) as f64, v("dafi_events"));
    // an event set cannot be refined; a missing gate is named
    assert!(app.run_tool("dafi_refine_gate", &j(r#"{"gate":["DAFi Th box"]}"#)).text.contains("drawn gate"));
    assert!(app.run_tool("dafi_refine_gate", &j(r#"{"gate":["Nope"]}"#)).is_error);
}

#[test]
fn the_applied_matrix_caption_and_its_command_never_overlap() {
    // the Applied matrix dock opens at 300 px: its caption and the agent's command (get_compensation) must not be
    // drawn over each other there, nor at a wide dock
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    app.set_headless();
    let out = app.run_tool("apply_compensation", &j(r#"{"matrix":"custom","detectors":["CD3-A","CD4-A"],"spillover":[[1,0.01],[0,1]]}"#));
    assert!(!out.is_error, "{}", out.text);
    app.set_module(Module::Compensation);
    app.set_dock(docks::Side::Right, true);
    // the default dock (300 px) and the narrowest one the user can drag it to (220 px), in a small and a wide window
    for (wpx, dock) in [(960.0, None), (1490.0, None), (960.0, Some(220.0)), (1490.0, Some(220.0))] {
        let id = egui::Id::new(("dock", Module::Compensation, docks::Side::Right));
        ctx.data_mut(|d| d.remove::<egui::containers::panel::PanelState>(id));
        if let Some(w) = dock {
            let rect = Rect::from_min_max(Pos2::new(wpx - w, 80.0), Pos2::new(wpx, 860.0));
            ctx.data_mut(|d| d.insert_persisted(id, egui::containers::panel::PanelState { rect }));
        }
        let mut out = None;
        for _ in 0..3 {
            out = Some(ctx.run(egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(wpx, 900.0))), ..Default::default() }, |c| app.show(c)));
        }
        let mut found: Vec<(String, Rect)> = Vec::new();
        fn walk(s: &egui::Shape, found: &mut Vec<(String, Rect)>) {
            match s {
                egui::Shape::Text(t) => {
                    let txt = t.galley.text().to_string();
                    if txt.starts_with("% of the row dye") || txt == "get_compensation" {
                        found.push((txt, t.visual_bounding_rect()));
                    }
                }
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, found)),
                _ => {}
            }
        }
        for c in &out.unwrap().shapes {
            walk(&c.shape, &mut found);
        }
        let cap = found.iter().find(|f| f.0.starts_with("% of")).unwrap_or_else(|| panic!("no caption at {wpx} px, dock {dock:?}: {found:?}"));
        // the screen's own toolbar may also name get_compensation: only the one in the caption's dock counts
        let cmd = found.iter().filter(|f| f.0 == "get_compensation" && (f.1.top() - cap.1.top()).abs() < 40.0).min_by(|a, b| (a.1.top() - cap.1.top()).abs().total_cmp(&(b.1.top() - cap.1.top()).abs()));
        let cmd = cmd.unwrap_or_else(|| panic!("no command near the caption at {wpx} px, dock {dock:?}: {found:?}"));
        assert!(!cap.1.intersects(cmd.1), "at {wpx} px, dock {dock:?}, the caption {:?} and the command {:?} overlap", cap.1, cmd.1);
    }
}

// ---------------------------------------------------------------- Panel Builder

/// A dye database of Gaussian spectra under real fluorochrome names, and a product list selling them, for the
/// Panel Builder tests (the user's own files are never read by tests).
fn panel_builder_data() -> (sf_core::dyelib::DyeLibrary, sf_core::antibodies::Products) {
    use sf_core::antibodies::{Product, Products};
    use sf_core::dyelib::{Dye, DyeLibrary};
    let g = |mu: f64, s: f64| (300..=850).step_by(2).map(|x| (x as f64, (-((x as f64 - mu) / s).powi(2) / 2.0).exp())).collect::<Vec<_>>();
    let spec = [
        ("Brilliant Violet 421", 407.0, 421.0, 5),
        ("Brilliant Violet 510", 405.0, 510.0, 3),
        ("Brilliant Violet 605", 405.0, 603.0, 4),
        ("Brilliant Violet 650", 405.0, 645.0, 4),
        ("Brilliant Violet 711", 405.0, 711.0, 4),
        ("Brilliant Violet 786", 405.0, 786.0, 4),
        ("FITC", 495.0, 519.0, 3),
        ("PerCP-Cy5.5", 482.0, 695.0, 3),
        ("PE", 565.0, 578.0, 5),
        ("PE-Dazzle 594", 566.0, 610.0, 4),
        ("PE-Cy5", 565.0, 667.0, 4),
        ("PE-Cy7", 565.0, 778.0, 4),
        ("APC", 650.0, 660.0, 4),
        ("Alexa Fluor 700", 696.0, 719.0, 2),
        ("APC-Cy7", 650.0, 785.0, 3),
    ];
    let dyes: Vec<Dye> = spec
        .iter()
        .map(|&(n, ex, em, b)| Dye {
            name: n.into(),
            aliases: vec![],
            ex_max_nm: Some(ex),
            em_max_nm: Some(em),
            laser_nm: None,
            filter: None,
            brightness: Some(b),
            stain_index: None,
            tandem: None,
            excitation: g(ex, 30.0),
            emission: g(em, 16.0),
            excitation_is_absorption: false,
            source: "test".into(),
            note: None,
        })
        .collect();
    let mut p = Products { source: "a test list".into(), retrieved: "2026-12-11".into(), by_antigen: Default::default() };
    let antigens = ["CD45", "CD3", "CD4", "CD8", "CD45RA", "CCR7", "CD27", "CD25", "CD127", "HLA-DR", "CD38", "PD-1", "MHC II"];
    for (k, a) in antigens.iter().enumerate() {
        let rows = spec
            .iter()
            .enumerate()
            .filter(|(j, _)| (j + k) % 3 != 0)
            .map(|(j, s)| Product {
                dye: s.0.into(),
                vendor: if j % 2 == 0 { "Vendor A".into() } else { "Vendor B".into() },
                catalogue: format!("{k}-{j}"),
                clone: format!("C{k}"),
                name: format!("{} anti-{a}", s.0),
                rrid: format!("AB_{k}{j:02}"),
                species: if *a == "MHC II" { vec!["mouse".into()] } else { vec!["human".into()] },
                url: String::new(),
                discontinued: false,
            })
            .collect();
        p.by_antigen.insert(a.to_string(), rows);
    }
    (DyeLibrary::from_dyes(dyes), p)
}

/// The Panel Builder suggests one fluorochrome per antigen from what the vendors sell, every hard rule holds, the
/// order list carries each antibody's RRID, and the screen fits every window width without anything cut.
#[test]
fn the_panel_builder_suggests_a_panel_and_fits_every_width() {
    let (lib, prods) = panel_builder_data();
    crate::dye_library::set_override(Some(lib));
    crate::antibody_products::set_override(Some(prods));
    let mut app = app_with_sample();
    app.set_module(Module::PanelDesigner);
    assert_eq!(Module::PanelDesigner.label(), "Panel Builder");
    app.pb_suggest();
    let r = app.pb.result.clone().expect("a suggestion").1;
    assert!(r.check.is_empty(), "{:?}", r.check);
    assert!(r.placed() >= 10, "{} of 12 placed: {:?}", r.placed(), r.unplaced);
    let placed: Vec<&String> = r.assign.iter().flatten().collect();
    let mut u = placed.clone();
    u.sort();
    u.dedup();
    assert_eq!(u.len(), placed.len());
    let rows = app.pb_order_rows();
    for (m, row) in app.pb.markers.iter().zip(&rows) {
        assert_eq!(row[0], m.name);
        if !row[2].is_empty() {
            assert!(row[11].starts_with("RRID:AB_"), "{row:?}");
        }
    }
    assert!(app.pb_csv().starts_with("Antigen,Density,Fluorochrome,Laser,Detector,Filter,Reactivity,Vendor,Catalogue number,Clone,Product,RRID\r\n"));
    // locking a fluorochrome keeps it and refits the rest
    let alt = r.alternatives[0].iter().find(|a| Some(&a.dye) != r.assign[0].as_ref() && a.delta.is_some()).map(|a| a.dye.clone());
    if let Some(d) = alt {
        app.pb.markers[0].lock = Some(d.clone());
        app.pb_suggest();
        let r2 = &app.pb.result.as_ref().unwrap().1;
        assert_eq!(r2.assign[0].as_ref(), Some(&d));
        assert!(r2.check.is_empty());
    }
    // a changed input marks the suggestion stale
    app.pb.markers[1].density = sf_core::panelbuild::Density::Dim;
    let ctx = egui::Context::default();
    let text = drawn_text(&assays_settle(&mut app, &ctx));
    assert!(text.iter().any(|t| t.starts_with("The inputs changed since the last suggestion")), "{text:?}");
    app.pb_suggest();
    // with every kind of row in the panel too
    {
        use super::panel_builder::Act;
        use sf_core::panelbuild::Kind;
        app.pb_apply(vec![Act::AddRow(Kind::Viability { fixable: true, in_dump: true }), Act::AddRow(Kind::Dump(Vec::new())), Act::AddRow(Kind::Reserved(None)), Act::AddRow(Kind::Reporter)]);
        let n = app.pb.markers.len();
        app.pb_apply(vec![Act::DumpMembers(n - 3, "CD14, CD19".into()), Act::Reserve(n - 2, Some((1, 1)))]);
        app.pb_suggest();
        assert!(app.pb.result.as_ref().unwrap().1.check.is_empty());
    }
    app.pb.sel = Some(0);
    app.pb.show_spread = true;
    // every tab at every width: nothing cut by an edge, no widget only partly visible
    for tab in [super::panel_builder::Tab::Panel, super::panel_builder::Tab::Tubes, super::panel_builder::Tab::Rehearse, super::panel_builder::Tab::Viewer, super::panel_builder::Tab::Order] {
        app.pb.tab = tab;
        for wpx in [960.0, 1280.0, 1490.0, 1900.0] {
            app.set_dock(docks::Side::Left, true);
            let mut out = None;
            for _ in 0..3 {
                out = Some(ctx.run(egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(wpx, 900.0))), ..Default::default() }, |c| app.show(c)));
            }
            let out = out.unwrap();
            let mut bad = Vec::new();
            for c in &out.shapes {
                if let egui::Shape::Text(t) = &c.shape {
                    let rr = t.visual_bounding_rect();
                    if t.angle == 0.0 && (rr.right() > c.clip_rect.right() + 2.0 && rr.left() < c.clip_rect.right() - 2.0 || rr.left() < c.clip_rect.left() - 2.0 && rr.right() > c.clip_rect.left() + 2.0) {
                        bad.push(format!("text {:?} at {:.0}..{:.0}, area ends {:.0}", t.galley.text(), rr.left(), rr.right(), c.clip_rect.right()));
                    }
                }
            }
            ctx.viewport(|v| {
                for (_, ws) in v.this_pass.widgets.layers() {
                    for w in ws {
                        let (r, seen) = (w.rect, w.interact_rect);
                        if r.width() > 4.0 && r.width() < wpx && seen.height() > 0.0 && (seen.right() < r.right() - 2.0 || seen.left() > r.left() + 2.0) {
                            bad.push(format!("widget at {:.0}..{:.0}, y {:.0}: only {:.0}..{:.0} visible", r.left(), r.right(), r.top(), seen.left(), seen.right()));
                        }
                    }
                }
            });
            assert!(bad.is_empty(), "{tab:?} at {wpx} px:\n{}", bad.join("\n"));
        }
    }
    crate::dye_library::set_override(None);
    crate::antibody_products::set_override(None);
}

/// Typing suggests antigens by any name; a new antigen takes the table's starting values and its usual partners;
/// another name finds the products; viability, dump, kept-free and reporter rows are placed by their rules; the
/// order list gives each dumped antigen a row; the web search names antigen, dye and species; a panel file reads
/// back as it was.
#[test]
fn the_panel_builder_suggests_names_adds_every_kind_of_row_and_keeps_panels() {
    use super::panel_builder::{row_for, Act};
    use sf_core::panelbuild::{Density, Kind, Priority};
    let (lib, prods) = panel_builder_data();
    crate::dye_library::set_override(Some(lib));
    crate::antibody_products::set_override(Some(prods));
    let mut app = app_with_sample();
    app.set_module(Module::PanelDesigner);
    app.pb.markers = vec![row_for("CD3"), row_for("CD4"), row_for("PD-1")];
    assert_eq!((app.pb.markers[0].priority, app.pb.markers[2].density), (Priority::Must, Density::Dim));
    app.pb.pairs.clear();
    // another name for one already in the panel
    app.pb_apply(vec![Act::AddMarker("CD279".into())]);
    assert_eq!(app.pb.markers.len(), 3);
    assert!(app.status.contains("already in the panel, as PD-1"), "{}", app.status);
    // a new antigen: starting values and the pairs usually on the same cells
    app.pb_apply(vec![Act::AddMarker("CD25".into())]);
    let m = app.pb.markers.last().unwrap();
    assert_eq!((m.name.as_str(), m.density, m.priority), ("CD25", Density::Dim, Priority::Wanted));
    assert!(app.pb.pairs.contains(&("CD4".to_string(), "CD25".to_string())), "{:?}", app.pb.pairs);
    assert!(app.status.contains("on the same cells as CD4"), "{}", app.status);
    // a CD number finds the products listed under the common name
    app.pb.markers[2].name = "CD279".into();
    app.pb_suggest();
    let r = app.pb.result.clone().unwrap().1;
    assert!(r.assign[2].is_some(), "{:?}", r.unplaced);
    let rows = app.pb_order_rows();
    assert!(rows[2][11].starts_with("RRID:"), "{:?}", rows[2]);
    // every kind of row
    app.pb_apply(vec![Act::AddRow(Kind::Dump(Vec::new())), Act::AddRow(Kind::Viability { fixable: true, in_dump: true }), Act::AddRow(Kind::Reserved(None)), Act::AddRow(Kind::Reporter)]);
    let n = app.pb.markers.len();
    let (dump, viab, free, rep) = (n - 4, n - 3, n - 2, n - 1);
    app.pb_apply(vec![Act::DumpMembers(dump, "CD45RA, CD27 ; CD45RA".into()), Act::Reserve(free, Some((0, 0)))]);
    assert_eq!(app.pb.markers[dump].kind, Kind::Dump(vec!["CD45RA".into(), "CD27".into()]));
    app.pb_suggest();
    let r = app.pb.result.clone().unwrap().1;
    assert!(r.check.is_empty(), "{:?}", r.check);
    assert!(r.assign[free].is_none() && !r.unplaced.iter().any(|u| u.0 == free));
    assert!(r.why.iter().flatten().all(|w| w.detector != (0, 0)), "nothing in the detector kept free");
    // the test dye database has no viability or reporter dyes: those rows say so
    for k in [viab, rep] {
        assert!(r.assign[k].is_none());
    }
    assert!(r.assign[dump].is_some(), "a viability dye with nothing on offer never costs the dump its place: {:?}", r.unplaced);
    {
        let rows = app.pb_order_rows();
        assert!(rows.iter().any(|row| row[0] == "CD45RA (Dump)") && rows.iter().any(|row| row[0] == "CD27 (Dump)"), "{:?}", rows.iter().map(|r| r[0].clone()).collect::<Vec<_>>());
        assert!(!rows.iter().any(|row| row[0] == "Kept free"));
    }
    // the web search
    let d = r.assign[0].clone().unwrap();
    assert_eq!(crate::web_search::query(&["CD3"], &d, &app.pb.species), format!("anti-human CD3 {d} antibody"));
    // typing suggests from the antigen table, with what each marks
    // the bar with icons only: with names the rows wrap and the suggestions lie below this window, a scroll away
    app.nav_expanded = false;
    let ctx = egui::Context::default();
    let _ = assays_settle(&mut app, &ctx);
    ctx.data_mut(|m| m.insert_temp(egui::Id::new("pb_add_text"), "treg".to_string()));
    let text = drawn_text(&assays_settle(&mut app, &ctx));
    assert!(text.iter().any(|t| t == "FOXP3"), "{text:?}");
    assert!(text.iter().any(|t| t.contains("regulatory T cells")), "{text:?}");
    // a panel file reads back as it was
    let dir = std::env::temp_dir().join(format!("sf-panel-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("p.sfpanel");
    std::fs::write(&f, sf_core::panelfile::to_json(&app.pb_doc()).write()).unwrap();
    let before = app.pb_doc();
    app.pb.markers.clear();
    app.pb_open_path(&f).unwrap();
    assert_eq!(app.pb_doc(), before);
    assert!(!app.pb.autosave, "tests never write the user's last panel");
    let _ = std::fs::remove_dir_all(&dir);
    crate::dye_library::set_override(None);
    crate::antibody_products::set_override(None);
}

/// A full panel in the Panel Builder: two markers share a colour and a choice for one is a choice for both; the pair
/// is let go when it stops being allowed; an empty detector says what fits; the tubes to stain follow the Fc block;
/// the user's own tubes change the ratings; a panel file keeps all of it; and plan_panel does the same for an agent.
#[test]
fn a_full_panel_shares_colours_and_lists_the_tubes_to_stain() {
    use super::panel_builder::{Act, Tab};
    let (lib, prods) = panel_builder_data();
    let rated: Vec<sf_core::dyelib::Dye> = lib.dyes.iter().cloned().enumerate().map(|(k, d)| sf_core::dyelib::Dye { brightness: Some((k % 5 + 1) as u8), stain_index: Some(10f64.powf(0.4 * (k % 5 + 1) as f64)), ..d }).collect();
    crate::dye_library::set_override(Some(sf_core::dyelib::DyeLibrary::from_dyes(rated.clone())));
    crate::antibody_products::set_override(Some(prods));
    let mut app = app_with_sample();
    app.set_module(Module::PanelDesigner);
    let o = app.run_tool("plan_panel", &j(r#"{"species":"human","markers":["CD3",{"name":"PD-1","density":"dim"},"CD8","CD45RA","CD38"],"viability":false}"#));
    assert!(!o.is_error && o.text.contains("not blocked; block them: Human Fc receptor block") && !o.text.contains("sotype"), "{}", o.text);
    let o = app.run_tool("plan_panel", &j(r#"{"isotype_check":true}"#));
    assert!(o.text.contains("Isotype control, for sticking only: ") && o.text.contains("sets no gate"), "{}", o.text);
    app.pb_apply(vec![Act::Isotypes(false), Act::Suggest]);
    let row = |app: &App, n: &str| app.pb.markers.iter().position(|m| m.name == n).unwrap();
    let (cd3, cd8, ra) = (row(&app, "CD3"), row(&app, "CD8"), row(&app, "CD45RA"));
    // dropped on another's detector: the bar offers the shared colour, or says why not
    let ctx = egui::Context::default();
    let det = |app: &App, i: usize| app.pb.result.as_ref().unwrap().1.why[i].as_ref().unwrap().detector;
    let d = det(&app, cd8);
    app.pb_apply(vec![Act::TryOn(cd3, d)]);
    let text = drawn_text(&assays_settle(&mut app, &ctx));
    assert!(text.iter().any(|t| t.contains("cannot share one colour") && t.contains("same cells")), "{text:?}");
    let d = det(&app, ra);
    app.pb_apply(vec![Act::TryOn(cd8, d)]);
    let text = drawn_text(&assays_settle(&mut app, &ctx));
    assert!(text.iter().any(|t| t == "Share the colour"), "{text:?}");
    app.pb_apply(vec![Act::Untry, Act::Share(ra, cd8, cd3)]);
    let r = app.pb.result.clone().unwrap().1;
    assert_eq!(r.assign[cd8], r.assign[ra]);
    assert!(r.assign[ra].is_some() && r.check.is_empty() && app.status.contains("share a colour"), "{}", app.status);
    app.pb_apply(vec![Act::Select(Some(cd8))]);
    let text = drawn_text(&assays_settle(&mut app, &ctx));
    for w in ["CD45RA or CD8", "Give each its own colour"] {
        assert!(text.iter().any(|t| t.contains(w)), "{w}: {text:?}");
    }
    assert!(!text.iter().any(|t| t.contains("look alike") && t.contains("CD8")), "a shared colour is not a clash");
    // choosing a dye on the second of the pair chooses it for both
    if let Some(a) = r.alternatives[cd8].iter().find(|a| a.delta.is_some() && r.assign[cd8].as_ref() != Some(&a.dye)).map(|a| a.dye.clone()) {
        app.pb_apply(vec![Act::Lock(cd8, Some(a.clone()))]);
        let r = &app.pb.result.as_ref().unwrap().1;
        assert_eq!((r.assign[ra].as_ref(), r.assign[cd8].as_ref()), (Some(&a), Some(&a)));
    }
    // one tube for the shared colour; the dim marker's FMO; isotype controls only when they are asked for
    let tubes = app.pb_tube_list();
    assert_eq!(tubes.iter().filter(|t| t.contains("CD45RA or CD8") && t.starts_with("Single stain")).count(), 1, "{tubes:?}");
    assert!(tubes.iter().all(|t| !t.starts_with("Isotype")), "{tubes:?}");
    app.pb_apply(vec![Act::Isotypes(true)]);
    let tubes = app.pb_tube_list();
    assert!(tubes.iter().any(|t| t.starts_with("Isotype control, for sticking only") && t.contains("PD-1")), "{tubes:?}");
    app.pb.tab = Tab::Tubes;
    let text = drawn_text(&assays_settle(&mut app, &ctx));
    assert!(text.iter().any(|t| t == "Fc receptors: not blocked") && text.iter().any(|t| t == "Use the block") && text.iter().any(|t| t.contains("sets no gate")), "{text:?}");
    app.pb_apply(vec![Act::FcBlock(true), Act::Species("mouse".into())]);
    app.pb_apply(vec![Act::Suggest]);
    let text = drawn_text(&assays_settle(&mut app, &ctx));
    assert!(text.iter().any(|t| t == "Fc receptors: blocked") && text.iter().any(|t| t.contains("2.4G2")), "{text:?}");
    assert!(app.pb_tube_list().iter().all(|t| !t.starts_with("Isotype")));
    app.pb_apply(vec![Act::Species("human".into()), Act::Suggest]);
    // the FMO of a marker is picked or dropped by a click, and stays with its marker when it is renamed
    let was = app.pb_tube_list().iter().filter(|t| t.starts_with("FMO")).count();
    let f = app.pb_fmo().first().expect("a panel with spread calls for FMO tubes").row;
    app.pb_apply(vec![Act::Fmo(f)]);
    let now = app.pb_tube_list().iter().filter(|t| t.starts_with("FMO")).count();
    assert_eq!(was.abs_diff(now), 1);
    // brightness from the user's tubes: twice as bright on every dye changes nothing, one dim dye is rated down
    let mut mine: Vec<(String, f64)> = rated.iter().map(|d| (d.name.clone(), 2.0 * d.stain_index.unwrap())).collect();
    let k = rated.iter().position(|d| d.brightness == Some(5)).unwrap();
    mine[k].1 /= 40.0;
    app.pb_apply(vec![Act::OwnTubes(mine), Act::Own(true)]);
    let alts = &app.pb.result.as_ref().unwrap().1.alternatives;
    let b = alts.iter().flatten().find(|a| a.dye == rated[k].name).map(|a| a.brightness);
    assert!(b.is_none_or(|b| b < Some(5)), "{b:?}");
    // a file keeps it
    let doc = app.pb_doc();
    let back = sf_core::panelfile::from_json(&j(&sf_core::panelfile::to_json(&doc).write())).unwrap();
    assert_eq!(back, doc);
    app.pb_set_doc(back);
    assert_eq!(app.pb_doc(), doc);
    // renaming keeps the pair, putting the two on the same cells ends it, and so does removing one
    app.pb_apply(vec![Act::Rename(cd8, "CD8a".into())]);
    assert_eq!(app.pb_shares().len(), 1);
    app.pb_apply(vec![Act::Pair("CD8a".into(), "CD45RA".into(), true)]);
    assert!(app.pb_shares().is_empty() && app.status.contains("no longer share"), "{}", app.status);
    // an empty detector: what fits, and an antigen added right there
    app.pb.tab = Tab::Panel;
    app.pb_apply(vec![Act::Suggest]);
    let room = app.pb.full.room.first().cloned().expect("a small panel leaves room");
    app.pb_apply(vec![Act::Room(Some(room.detector))]);
    let text = drawn_text(&assays_settle(&mut app, &ctx));
    assert!(text.iter().any(|t| t.starts_with("Room in ")), "{text:?}");
    let n = app.pb.markers.len();
    app.pb_apply(vec![Act::AddAt("CD27".into(), room.detector)]);
    assert_eq!(app.pb.markers.len(), n + 1);
    assert!(app.status.starts_with("Added CD27"), "{}", app.status);
    // the agent's words are checked before the screen changes
    let doc = app.pb_doc();
    for (q, w) in [(r#"{"species":"rat"}"#, "human or mouse"), (r#"{"shared_colours":[["CD3","CD8a","CD27"]]}"#, "cannot share a colour"), (r#"{"cytometer":"nonesuch"}"#, "the examples are")] {
        let o = app.run_tool("plan_panel", &j(q));
        assert!(o.is_error && o.text.contains(w), "{}", o.text);
        assert_eq!(app.pb_doc(), doc);
    }
    crate::dye_library::set_override(None);
    crate::antibody_products::set_override(None);
}

/// Picking a fluorochrome that clashes with another antigen's chosen one: the newest choice wins, the other is
/// let go (and said), and the suggestion keeps every rule.
#[test]
fn the_panel_builder_lets_go_of_a_choice_the_newest_one_clashes_with() {
    let (lib, prods) = panel_builder_data();
    crate::dye_library::set_override(Some(lib));
    crate::antibody_products::set_override(Some(prods));
    let mut app = app_with_sample();
    app.set_module(Module::PanelDesigner);
    app.pb_suggest();
    let r = app.pb.result.clone().expect("a suggestion").1;
    // an alternative for some antigen that clashes with another antigen's fluorochrome or detector
    let (i, alt, k) = r.alternatives.iter().enumerate().find_map(|(i, alts)| alts.iter().find(|a| a.clash.is_some() && !a.weak).map(|a| (i, a.dye.clone(), a.clash.unwrap()))).expect("a clashing alternative");
    // the other antigen's fluorochrome is a choice too: both cannot stay
    app.pb.markers[k].lock = r.assign[k].clone();
    app.pb.markers[i].lock = Some(alt.clone());
    let released = app.pb_release_clashing_locks(i);
    assert_eq!(released.len(), 1, "{released:?}");
    assert!(released[0].starts_with(&format!("{}'s ", app.pb.markers[k].name)), "{released:?}");
    assert_eq!((app.pb.markers[k].lock.clone(), app.pb.markers[i].lock.clone()), (None, Some(alt.clone())));
    app.pb_suggest();
    let r2 = app.pb.result.clone().unwrap().1;
    assert_eq!(r2.assign[i].as_ref(), Some(&alt), "the newest choice stays");
    assert!(r2.check.is_empty(), "{:?}", r2.check);
    crate::dye_library::set_override(None);
    crate::antibody_products::set_override(None);
}

/// A starting list is only a start: every row of every list can be renamed, reclassed, re-prioritised, moved inside
/// the cell, unpaired, turned into another kind, removed and added to; the panel before it comes back; an edited
/// list saves and reads back as edited; and the species, vendors and instrument stay free to change.
#[test]
fn every_starting_list_of_the_panel_builder_is_fully_editable() {
    use super::panel_builder::Act;
    use sf_core::antigens::STARTING_LISTS;
    use sf_core::panelbuild::{Density, Kind, Priority};
    let (lib, prods) = panel_builder_data();
    crate::dye_library::set_override(Some(lib));
    crate::antibody_products::set_override(Some(prods));
    let mut app = app_with_sample();
    app.set_module(Module::PanelDesigner);
    let mine = app.pb_doc();
    for (k, (_, title, names)) in STARTING_LISTS.iter().enumerate() {
        app.pb_apply(vec![Act::Start(k)]);
        assert_eq!(app.pb.markers.len(), names.len() + 1, "{title}");
        assert!(app.pb.markers.iter().all(|m| m.lock.is_none()), "{title}: nothing is fixed");
        for i in 0..names.len() {
            let to = format!("Mine {i}");
            app.pb_apply(vec![Act::Rename(i, to.clone()), Act::Density(i, Density::Dim), Act::Priority(i, Priority::Optional), Act::Inside(i, true), Act::Key(i, true)]);
            let m = &app.pb.markers[i];
            assert_eq!((m.name.as_str(), m.density, m.priority, m.intracellular, m.key), (to.as_str(), Density::Dim, Priority::Optional, true, true), "{title}");
        }
        app.pb_apply(vec![Act::Pair("Mine 0".into(), "Mine 1".into(), true)]);
        assert!(app.pb.pairs.contains(&("Mine 0".into(), "Mine 1".into())));
        app.pb_apply(vec![Act::Pair("Mine 1".into(), "Mine 0".into(), false)]);
        assert!(!app.pb.pairs.iter().any(|p| p.0 == "Mine 0" && p.1 == "Mine 1"));
        // another kind and back
        app.pb_apply(vec![Act::Kind(0, Kind::Dump(Vec::new()))]);
        assert_eq!(app.pb.markers[0].kind, Kind::Dump(vec!["Mine 0".into()]));
        app.pb_apply(vec![Act::Kind(0, Kind::Antigen)]);
        assert_eq!((app.pb.markers[0].name.as_str(), &app.pb.markers[0].kind), ("Mine 0", &Kind::Antigen));
        // any name is taken, in the antigen table or not
        app.pb_apply(vec![Act::AddMarker("My own antibody".into())]);
        assert_eq!(app.pb.markers.last().unwrap().name, "My own antibody");
        let edited = app.pb_doc();
        app.pb_apply(vec![Act::Previous]);
        assert_eq!(app.pb_doc(), mine, "{title}: the panel before is back");
        let back = sf_core::panelfile::from_json(&sf_core::json::Json::parse(&sf_core::panelfile::to_json(&edited).write()).unwrap()).unwrap();
        assert_eq!(back, edited, "{title}: the edited list saves as edited");
        app.pb_apply(vec![Act::Start(k)]);
        while !app.pb.markers.is_empty() {
            app.pb_apply(vec![Act::RmMarker(0)]);
        }
        app.pb_apply(vec![Act::AddMarker("CD4".into())]);
        assert_eq!(app.pb.markers.len(), 1, "{title}: cleared and begun again");
        app.pb_apply(vec![Act::Previous]);
        app.pb_set_doc(mine.clone());
    }
    crate::dye_library::set_override(None);
    crate::antibody_products::set_override(None);
}

/// Trying a row on another detector shows what it would take there and changes nothing until it is kept; kept, the
/// row stays on that detector and the rest is fitted around it.
#[test]
fn a_row_of_the_panel_builder_is_tried_on_another_detector() {
    use super::panel_builder::Act;
    let (lib, prods) = panel_builder_data();
    crate::dye_library::set_override(Some(lib));
    crate::antibody_products::set_override(Some(prods));
    let mut app = app_with_sample();
    app.set_module(Module::PanelDesigner);
    app.pb_suggest();
    let r = app.pb.result.clone().unwrap().1;
    let (i, a) = r.alternatives.iter().enumerate().find_map(|(i, v)| v.iter().find(|a| a.delta.is_some() && r.why[i].as_ref().is_some_and(|w| w.detector != a.detector)).map(|a| (i, a.clone()))).expect("a move");
    app.pb_apply(vec![Act::TryOn(i, a.detector)]);
    let t = app.pb.try_move.clone().expect("trying");
    let alt = t.alt.clone().expect("a fluorochrome there");
    assert_eq!((t.row, t.det, alt.detector), (i, a.detector, a.detector));
    assert_eq!(app.pb.result.as_ref().unwrap().1.assign, r.assign, "nothing changes while trying");
    let ctx = egui::Context::default();
    let text = drawn_text(&assays_settle(&mut app, &ctx));
    assert!(text.iter().any(|t| t.starts_with("Trying ")) && text.iter().any(|t| t == "Keep it there"), "{text:?}");
    app.pb_apply(vec![Act::Untry]);
    assert!(app.pb.try_move.is_none() && app.pb.markers[i].lock.is_none());
    app.pb_apply(vec![Act::TryOn(i, a.detector), Act::Lock(i, Some(alt.dye.clone()))]);
    let r = app.pb.result.clone().unwrap().1;
    assert_eq!((r.assign[i].as_ref(), r.why[i].as_ref().map(|w| w.detector)), (Some(&alt.dye), Some(a.detector)));
    assert!(r.check.is_empty() && app.pb.try_move.is_none(), "{:?}", r.check);
    crate::dye_library::set_override(None);
    crate::antibody_products::set_override(None);
}

/// Mouse cells: only products that react with mouse count, so CD3 (human-only here) is left out and MHC II placed.
#[test]
fn the_panel_builder_switches_species() {
    let (lib, prods) = panel_builder_data();
    crate::dye_library::set_override(Some(lib));
    crate::antibody_products::set_override(Some(prods));
    let mut app = app_with_sample();
    app.set_module(Module::PanelDesigner);
    let ctx = egui::Context::default();
    let _ = assays_settle(&mut app, &ctx);
    app.pb.species = "mouse".into();
    for m in &mut app.pb.markers {
        if m.name == "HLA-DR" {
            m.name = "MHC II".into();
        }
    }
    app.pb.any_dye = false;
    app.pb_suggest();
    let r = app.pb.result.clone().unwrap().1;
    let i = app.pb.markers.iter().position(|m| m.name == "MHC II").unwrap();
    assert!(r.assign[i].is_some(), "{:?}", r.unplaced);
    let k = app.pb.markers.iter().position(|m| m.name == "CD3").unwrap();
    assert_eq!(r.assign[k], None);
    assert!(r.unplaced.iter().any(|(u, why)| *u == k && why.starts_with("the product list has no antibody to it")));
    crate::dye_library::set_override(None);
    crate::antibody_products::set_override(None);
}

/// A reply to a gating change carries Undo, which takes back every sample the action touched; a problem is marked
/// as one and is gone once another action reports.
#[test]
fn the_status_line_offers_undo_for_a_gating_change_and_marks_problems() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    frame(&mut app, &ctx);
    app.run_tool("create_gate", &j(CELLS));
    app.status = "Gate added.".into();
    frame(&mut app, &ctx);
    let seq = app.status_undo().expect("the reply offers Undo");
    assert!(drawn_text(&frame(&mut app, &ctx)).iter().any(|t| t == "Undo"));
    assert_eq!(app.session.undo_since(seq), 1);
    assert!(app.session.tree(0).find(&["Cells"]).is_none() && app.status_undo().is_none(), "nothing left to take back");
    app.fail("Could not do it");
    let text = drawn_text(&frame(&mut app, &ctx));
    assert!(app.status_is_problem() && text.iter().any(|t| t == "Close") && !text.iter().any(|t| t == "Undo"), "{text:?}");
    app.status = "Saved.".into();
    frame(&mut app, &ctx);
    assert!(!app.status_is_problem() && app.status_undo().is_none(), "a reply that is no gating change has no Undo");
}

/// Approving clusters again gives the population its new events and keeps the gates drawn below it.
#[test]
fn approving_a_population_again_keeps_the_gates_below_it() {
    let mut app = app_with_sample();
    let root = GateTree::ROOT;
    let a = app.session.add_index_populations(0, root, vec![("Tregs".into(), (0..500).collect())]).unwrap()[0];
    let below = app.session.add_index_populations(0, a, vec![("Bright".into(), (0..100).collect())]).unwrap()[0];
    let b = app.session.add_index_populations(0, root, vec![("Tregs".into(), (0..300).collect())]).unwrap()[0];
    assert_eq!(a, b);
    assert!(app.session.tree(0).is_alive(below) && app.session.count(0, b) == 300 && app.session.count(0, below) == 100);
    assert!(app.session.undo(0) && app.session.count(0, a) == 500, "one step takes it back");
}

#[test]
fn the_inspector_says_how_far_a_gate_can_be_trusted() {
    let mut app = app_with_sample();
    app.run_tool("create_gate", &j(CELLS));
    let r = app.review_report(0, &["Cells".to_string()]).unwrap();
    let lines = super::graph_area::trust_lines(&r, &|s| format!("s{s}"));
    assert!(lines[0].1.starts_with("Counting error") && lines[1].1.starts_with("Moving the edge by 1 %") && lines[2].1.contains("Too few samples"), "{lines:?}");
    let mut odd = r.clone();
    odd.freqs = vec![(0, 50.0, 0.1), (1, 51.0, 0.6), (2, 20.0, -9.0), (3, 50.5, 0.3)];
    assert_eq!(super::graph_area::trust_lines(&odd, &|s| format!("s{s}"))[2], (false, "Differs strongly from the other samples: s2.".to_string()));
}

// ---- the Workstation's linked parts (linked.rs) ------------------------------------------------------------

/// Three samples with "Cells" (a rectangle on FSC / SSC) and "Low" (an interval on CD3) below it, All Events and Cells open on sample 1.
fn app_linked(ctx: &egui::Context) -> (App, u64, u64) {
    let mut app = app_with_sample();
    for (k, name) in ["u.fcs", "v.fcs"].iter().enumerate() {
        let mut rng = Rng::new(20 + k as u64);
        let events = (0..2500).flat_map(|_| [(rng.next_f64() * 200_000.0) as f32, (rng.next_f64() * 100_000.0) as f32, (rng.next_f64() * 20_000.0) as f32, (rng.next_f64() * 20_000.0) as f32]).collect();
        app.session.add_sample(LoadedSample::synthetic(name, &["FSC-A", "SSC-A", "CD3-A", "CD4-A"], vec![262_144.0; 4], events));
    }
    for s in 0..3 {
        let r = app.run_tool("create_gate", &j(&format!(r#"{{"sample":{s},"parent":[],"name":"Cells","type":"rectangle","x_channel":"FSC-A","y_channel":"SSC-A","x_min":40000,"x_max":160000,"y_min":20000,"y_max":80000}}"#)));
        assert!(!r.is_error, "{}", r.text);
        let r = app.run_tool("create_gate", &j(&format!(r#"{{"sample":{s},"parent":["Cells"],"name":"Low","type":"interval","x_channel":"FSC-A","x_min":0,"x_max":90000}}"#)));
        assert!(!r.is_error, "{}", r.text);
    }
    app.session.windows.clear();
    app.ws.tree_sample = 0;
    let cells = app.session.tree(0).find(&["Cells"]).unwrap();
    let b = app.open_tab(0, cells).unwrap();
    let a = app.open_tab(0, GateTree::ROOT).unwrap();
    app.set_dock(super::docks::Side::Left, true);
    settle(&mut app, ctx);
    (app, a, b)
}

/// Where a text is drawn in the left panel.
fn left_text(app: &mut App, ctx: &egui::Context, text: &str) -> Pos2 {
    fn walk(s: &egui::Shape, text: &str, out: &mut Vec<Pos2>) {
        match s {
            egui::Shape::Text(t) if t.galley.text() == text => out.push(t.pos + t.galley.size() * 0.5),
            egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, text, out)),
            _ => {}
        }
    }
    let o = frame(app, ctx);
    let mut at = Vec::new();
    o.shapes.iter().for_each(|s| walk(&s.shape, text, &mut at));
    at.into_iter().filter(|p| p.x < 340.0).min_by(|a, b| a.y.total_cmp(&b.y)).unwrap_or_else(|| panic!("'{text}' is not in the left panel"))
}

fn at_rest(app: &mut App, ctx: &egui::Context, frames: usize) {
    for _ in 0..frames {
        pointer(app, ctx, vec![]);
    }
}

#[test]
fn a_click_in_the_samples_list_moves_its_graphs_and_leaves_graphs_of_other_samples() {
    let ctx = egui::Context::default();
    let (mut app, a, b) = app_linked(&ctx);
    let other = app.open_tab(2, GateTree::ROOT).unwrap();
    app.session.selected = app.session.tree(0).find(&["Cells"]).map(|n| (0, n));
    let p = left_text(&mut app, &ctx, "u");
    pointer(&mut app, &ctx, vec![egui::Event::PointerMoved(p)]);
    pointer(&mut app, &ctx, vec![button(p, true)]);
    pointer(&mut app, &ctx, vec![button(p, false)]);
    let of = |app: &App, id| app.session.window(id).unwrap().sample;
    assert_eq!((of(&app, a), of(&app, b), of(&app, other), app.ws.tree_sample), (1, 1, 2, 1));
    assert_eq!(app.session.selected, app.session.tree(1).find(&["Cells"]).map(|n| (1, n)), "the same population stays selected");
}

#[test]
fn holding_a_sample_shows_it_until_release_and_leaves_no_trace() {
    let ctx = egui::Context::default();
    let (mut app, a, b) = app_linked(&ctx);
    let (sel, range, journal, seq) = (app.session.selected, app.ws.graphs[&a].range, app.journal.len(), app.session.undo_seq());
    let p = left_text(&mut app, &ctx, "u");
    pointer(&mut app, &ctx, vec![egui::Event::PointerMoved(p)]);
    pointer(&mut app, &ctx, vec![button(p, true)]);
    assert!(!app.peeking(), "a press is not yet a hold");
    at_rest(&mut app, &ctx, 12);
    assert!(app.peeking());
    assert_eq!((app.session.window(a).unwrap().sample, app.session.window(b).unwrap().sample, app.ws.tree_sample), (1, 1, 1));
    assert_eq!(app.ws.graphs[&a].range, range, "the same view, to compare by eye");
    assert!(drawn_text(&frame(&mut app, &ctx)).iter().any(|t| t == "Showing u while you hold. Release to return to t."));
    pointer(&mut app, &ctx, vec![button(p, false)]);
    settle(&mut app, &ctx);
    assert!(!app.peeking());
    assert_eq!((app.session.window(a).unwrap().sample, app.session.window(b).unwrap().sample, app.ws.tree_sample), (0, 0, 0));
    assert_eq!((app.session.selected, app.ws.graphs[&a].range, app.journal.len(), app.session.undo_seq()), (sel, range, journal, seq));
}

#[test]
fn resting_on_a_population_lights_it_on_the_graphs_above_it_only() {
    let ctx = egui::Context::default();
    let (mut app, a, b) = app_linked(&ctx);
    app.ws.linked.lit_off = false;
    let low = app.session.tree(0).find(&["Cells", "Low"]).unwrap();
    let c = app.open_tab(0, low).unwrap();
    settle(&mut app, &ctx);
    let journal = app.journal.len();
    let p = left_text(&mut app, &ctx, "Low");
    pointer(&mut app, &ctx, vec![egui::Event::PointerMoved(p)]);
    at_rest(&mut app, &ctx, 2);
    assert_eq!(app.ws.linked.lit, None, "passing over lights nothing");
    at_rest(&mut app, &ctx, 10);
    assert_eq!(app.ws.linked.lit, Some((0, low)));
    let lit = |app: &App, id| app.lit_on(app.session.window(id).unwrap());
    assert_eq!((lit(&app, a), lit(&app, b), lit(&app, c)), (Some(low), Some(low), None));
    assert!(app.ws.graphs[&a].lit.is_some() && app.ws.graphs[&c].lit.is_none(), "and it was drawn");
    app.session.window_mut(b).unwrap().kind = crate::density::PlotKind::Histogram;
    at_rest(&mut app, &ctx, 3);
    let g = &app.ws.graphs[&b];
    let Some((_, super::graph::Lit::Curve(part))) = &g.lit else { panic!("a histogram shows the share as a curve") };
    let whole = g.curve.as_ref().unwrap();
    assert!(part.heights.iter().zip(&whole.heights).all(|(p, w)| *p <= w + 1e-9) && part.heights.iter().any(|h| *h > 0.1));
    pointer(&mut app, &ctx, vec![egui::Event::PointerMoved(Pos2::new(900.0, 500.0))]);
    at_rest(&mut app, &ctx, 1);
    assert_eq!(app.ws.linked.lit, None);
    assert_eq!(app.journal.len(), journal, "pointing is not a step of the analysis");
    app.ws.linked.lit_off = true;
    pointer(&mut app, &ctx, vec![egui::Event::PointerMoved(p)]);
    at_rest(&mut app, &ctx, 12);
    assert_eq!(app.ws.linked.lit, None, "switched off in the View menu");
}

#[test]
fn the_percentages_beside_a_dragged_gate_are_those_the_tree_shows_after_release() {
    let ctx = egui::Context::default();
    let (mut app, a, _) = app_linked(&ctx);
    let (cells, low) = (app.session.tree(0).find(&["Cells"]).unwrap(), app.session.tree(0).find(&["Cells", "Low"]).unwrap());
    app.session.selected = Some((0, cells));
    settle(&mut app, &ctx);
    let pct = |app: &mut App, n, up| 100.0 * app.session.count(0, n) as f64 / app.session.count(0, up) as f64;
    let was = (pct(&mut app, cells, GateTree::ROOT), pct(&mut app, low, cells));
    let r = app.ws.graphs[&a].plot_rect.unwrap();
    let map = super::graph::Mapper { rect: r, range: app.ws.graphs[&a].range.unwrap() };
    let g = gate_of(&app, cells);
    let (x, y) = (g.xs.iter().cloned().fold(f64::INFINITY, f64::min), (g.ys[0] + g.ys[1]) / 2.0);
    let (from, to) = (map.to_screen((x, y)), map.to_screen((x, y)) + egui::vec2(r.width() * 0.12, 0.0));
    pointer(&mut app, &ctx, vec![egui::Event::PointerMoved(from)]);
    pointer(&mut app, &ctx, vec![button(from, true)]);
    for k in 1..=4 {
        pointer(&mut app, &ctx, vec![egui::Event::PointerMoved(from + (to - from) * (k as f32 / 4.0))]);
    }
    let w = app.session.window(a).unwrap().clone();
    let (rows, part) = app.moving_rows(a, &w).expect("a gate is being dragged");
    assert!(!part, "every event is counted on a small file");
    let shown = drawn_text(&frame(&mut app, &ctx));
    assert!(shown.contains(&format!("{:.1}", rows[0].2)), "the samples list follows: {shown:?}");
    assert_eq!(rows.iter().map(|r| r.0.as_str()).collect::<Vec<_>>(), ["Cells", "Low"]);
    assert!((rows[0].1 - was.0).abs() < 1e-9 && (rows[1].1 - was.1).abs() < 1e-9);
    pointer(&mut app, &ctx, vec![button(to, false)]);
    settle(&mut app, &ctx);
    let now = (pct(&mut app, cells, GateTree::ROOT), pct(&mut app, low, cells));
    assert!((now.0 - was.0).abs() > 1.0, "the gate changed: {was:?} {now:?}");
    assert!((rows[0].2 - now.0).abs() < 1e-9 && (rows[1].2 - now.1).abs() < 1e-9, "{rows:?} {now:?}");
    let w = app.session.window(a).unwrap().clone();
    assert!(app.moving_rows(a, &w).is_none());
}

#[test]
fn quick_nudges_are_one_undo_step_that_names_itself_and_an_open_end_stays() {
    let ctx = egui::Context::default();
    let (mut app, _, b) = app_linked(&ctx);
    let low = app.session.tree(0).find(&["Cells", "Low"]).unwrap();
    app.session.window_mut(b).unwrap().kind = crate::density::PlotKind::Histogram;
    app.ws.graphs.get_mut(&b).unwrap().refit = true;
    app.ws.tab = Tab::Graph(b);
    settle(&mut app, &ctx);
    app.session.selected = Some((0, low));
    let before = gate_of(&app, low);
    let steps = app.session.undo_steps_after(0, 0);
    for k in 0..4 {
        app.nudge_gate(b, 0.02, 0.0, 10.0 + 0.2 * k as f64);
    }
    let after = gate_of(&app, low);
    assert_eq!(after.xs[0], before.xs[0], "the end below every event stays");
    assert!(after.xs[1] > before.xs[1]);
    assert_eq!(app.session.undo_steps_after(0, 0), steps + 1);
    settle(&mut app, &ctx);
    assert_eq!(app.undo_name(0, false).as_deref(), Some("Moved 'Low'"));
    app.nudge_gate(b, 0.02, 0.0, 20.0);
    assert_eq!(app.session.undo_steps_after(0, 0), steps + 2, "after a pause it is a new step");
    settle(&mut app, &ctx);
    app.do_undo(0);
    assert_eq!(app.status, "Undone: Moved 'Low'.");
    assert_eq!(gate_of(&app, low), after);
    settle(&mut app, &ctx);
    app.do_undo(0);
    assert_eq!(gate_of(&app, low), before);
    assert_eq!(app.undo_name(0, true).as_deref(), Some("Moved 'Low'"));
    settle(&mut app, &ctx);
    app.do_redo(0);
    assert_eq!((app.status.as_str(), gate_of(&app, low)), ("Redone: Moved 'Low'.", after));
    settle(&mut app, &ctx);
    assert_eq!(app.undo_name(0, false).as_deref(), Some("Moved 'Low'"), "a step done again keeps its name");
}

/// Whole-window pictures of any files, off screen, so they never touch an open StreamFLOW or its saved state. SF_PIC
/// names a JSON file: {"out": folder, "files": [..], "steps": [..]}, each step one of {"tool": name, "args": {..}},
/// {"point" or "click": word on the window}, {"at": [graph, x, y]}, {"hold": "Space", "C", "X", "U", "Shift" or ""}, {"select": [path]},
/// {"module": label}, {"open": [population path], "sample": n}, {"clean": method}, {"run": "cross" or "statistics"}, {"look": "classic"}, {"wall": [x, y], "pick": event}, {"docks": [left, right]} or
/// {"save": name} (written light and dark at twice the size: name-light.png, name-dark.png).
#[test]
#[ignore]
fn pictures_of_open_files() {
    use sf_core::json::Json;
    let Some(spec) = std::env::var_os("SF_PIC") else { return };
    let spec = Json::parse(&std::fs::read_to_string(spec).unwrap()).unwrap();
    let text = |j: &Json, k: &str| j.get(k).and_then(Json::as_str).map(str::to_string);
    let out = std::path::PathBuf::from(text(&spec, "out").unwrap());
    std::fs::create_dir_all(&out).unwrap();
    let files: Vec<std::path::PathBuf> = spec.get("files").and_then(Json::as_arr).unwrap().iter().map(|f| f.as_str().unwrap().into()).collect();
    let (pw, ph, scale) = (1440.0f32, 900.0f32, 2.0f32);
    let mut app = App::new();
    app.set_headless();
    app.load_files(&files);
    // one context for the whole run: plots and cell images are textures of the context they were first drawn in
    let ctx = egui::Context::default();
    ctx.set_pixels_per_point(scale);
    let mut snap = super::snapshot::Snapshotter::default();
    let mut time = 1.0;
    // what the hand does: events for the next frame, and whether Shift is down
    let hand = std::cell::RefCell::new((Vec::<egui::Event>::new(), false));
    let seen = std::cell::RefCell::new(Vec::<(String, Pos2)>::new());
    let quiet = std::cell::Cell::new(false); // frames only, no picture
    let mut draw = |app: &mut App, dark: bool, n: usize| {
        let mut last = None;
        for k in 0..n {
            // the app sets its colours when the theme changes, so every picture starts in the other theme
            app.theme_choice = if dark == (k > 0) { theme::Choice::Dark } else { theme::Choice::Light };
            time += 0.05;
            let (events, shift) = { let mut h = hand.borrow_mut(); (std::mem::take(&mut h.0), h.1) };
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(pw, ph))), time: Some(time), events, modifiers: egui::Modifiers { shift, ..Default::default() }, focused: true, ..Default::default() };
            let o = ctx.run(input, |c| app.show(c));
            snap.update(&o.textures_delta);
            *seen.borrow_mut() = o.shapes.iter().filter_map(|s| if let egui::Shape::Text(t) = &s.shape { Some((t.galley.text().to_string(), t.pos + t.galley.size() * 0.5)) } else { None }).collect();
            last = Some(o);
        }
        let (w, h) = ((pw * scale) as usize, (ph * scale) as usize);
        (w, h, if quiet.get() { vec![] } else { snap.render(&ctx, &last.unwrap(), w, h) })
    };
    for step in spec.get("steps").and_then(Json::as_arr).unwrap() {
        if let Some(tool) = text(step, "tool") {
            let r = app.run_tool(&tool, step.get("args").unwrap_or(&j("{}")));
            println!("PIC {tool}: {}", r.text.lines().take(12).collect::<Vec<_>>().join(" / "));
            assert!(!r.is_error, "{tool}: {}", r.text);
            while app.run_tool("wait_for_job", &j("{}")).text.starts_with("running") {}
        } else if let Some(word) = text(step, "point").or_else(|| text(step, "click")) {
            // the pointer on a word of the window (the leftmost of several), or a click on it
            let _ = draw(&mut app, false, 4);
            let at = seen.borrow().iter().filter(|t| t.0 == word).map(|t| t.1).min_by(|a, b| a.x.total_cmp(&b.x)).unwrap_or_else(|| panic!("no '{word}' in {:?}", seen.borrow().iter().map(|t| &t.0).collect::<Vec<_>>()));
            hand.borrow_mut().0.push(egui::Event::PointerMoved(at));
            let _ = draw(&mut app, false, 2);
            if step.get("click").is_some() {
                hand.borrow_mut().0.push(button(at, true));
                let _ = draw(&mut app, false, 1);
                hand.borrow_mut().0.push(button(at, false));
            }
            let _ = draw(&mut app, false, 6);
        } else if let Some(d) = step.get("at").and_then(Json::as_arr) {
            // the pointer on a place of the k-th open graph, in the numbers of its axes: [k, x, y]
            let _ = draw(&mut app, false, 4);
            let v: Vec<f64> = d.iter().filter_map(Json::as_f64).collect();
            let id = app.session.windows[v[0] as usize].id;
            let g = &app.ws.graphs[&id];
            let map = super::graph::Mapper { rect: g.plot_rect.unwrap(), range: g.range.unwrap() };
            let w = app.session.window(id).unwrap();
            let at = map.to_screen((w.x_scale.build().unwrap().forward(v[1]), w.y_scale.build().unwrap().forward(v[2])));
            hand.borrow_mut().0.push(egui::Event::PointerMoved(at));
            let _ = draw(&mut app, false, 2);
        } else if let Some(tool) = text(step, "sheet") {
            // a command's window with these settings: {"sheet": tool, "on": [path], "sample": n, "set": {setting: value}}
            let w = super::sheet::Work::full(&tool).unwrap_or_else(|| super::sheet::Work::ALL.into_iter().find(|w| w.about().tool == tool).unwrap());
            let on = step.get("on").and_then(Json::as_arr).unwrap_or(&[]).iter().filter_map(Json::as_str).map(str::to_string).collect();
            app.open_sheet(w, step.get("sample").and_then(Json::as_f64).unwrap_or(0.0) as usize, on);
            for x in super::sheet_more::more_of(w, false) {
                if let Some(v) = step.get("set").and_then(|s| s.get(x.key)) {
                    app.sheets.kept.get_mut(&w).unwrap().extra.insert(x.key, v.clone());
                }
            }
            app.sheets.kept.get_mut(&w).unwrap().on.insert("more open");
            quiet.set(true);
            let mut slowest = std::time::Duration::ZERO;
            for k in 0..60 {
                let t = std::time::Instant::now();
                let _ = draw(&mut app, false, 2);
                if k > 2 {
                    slowest = slowest.max(t.elapsed()); // the first frames lay the text out
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            quiet.set(false);
            println!("PIC {tool}: the slowest two frames took {} ms", slowest.as_millis());
        } else if let Some(k) = text(step, "hold") {
            // a key held until {"hold": ""}
            hand.borrow_mut().1 = k == "Shift";
            for key in [egui::Key::Space, egui::Key::C, egui::Key::X, egui::Key::U] {
                hand.borrow_mut().0.push(egui::Event::Key { key, physical_key: None, pressed: key.name() == k, repeat: false, modifiers: Default::default() });
            }
            let _ = draw(&mut app, false, 6);
        } else if let Some(path) = step.get("select").and_then(Json::as_arr) {
            let names: Vec<&str> = path.iter().filter_map(Json::as_str).collect();
            app.session.selected = Some((0, app.session.tree(0).find(&names).unwrap()));
        } else if let Some(m) = text(step, "module") {
            let all = Module::GROUPS.iter().flat_map(|(_, i)| i.iter().copied());
            app.set_module(all.into_iter().find(|x| x.label() == m).unwrap_or_else(|| panic!("no module {m}")));
        } else if let Some(path) = step.get("open").and_then(Json::as_arr) {
            let sample = step.get("sample").and_then(Json::as_f64).unwrap_or(0.0) as usize;
            let mut node = GateTree::ROOT;
            for name in path.iter().filter_map(Json::as_str) {
                node = app.session.tree(sample).children(node).unwrap().iter().copied().find(|&c| app.session.tree(sample).name(c).unwrap() == name).unwrap();
            }
            app.open_tab(sample, node).unwrap();
        } else if let Some(look) = text(step, "look") {
            // {"look": "classic", "front": k}: the other arrangement, its graph windows side by side, the k-th in front
            app.set_look(if look == "classic" { theme::Look::Classic } else { theme::Look::StreamFlow });
            let _ = draw(&mut app, false, 6);
            app.arrange_windows(true);
            if let Some(k) = step.get("front").and_then(Json::as_f64) {
                app.ws.tab = super::workstation::Tab::Graph(app.session.windows[k as usize].id);
            }
        } else if let Some(what) = text(step, "run") {
            match what.as_str() {
                "cross" => app.run_cross_sample(),
                _ => drop(app.compute_statistics()),
            }
        } else if let Some(axes) = step.get("wall").and_then(Json::as_arr) {
            // the first sample's plot on two channels, with its Image Wall beside it
            let plot = app.open_tab(0, GateTree::ROOT).unwrap();
            let ch: Vec<String> = axes.iter().filter_map(Json::as_str).map(str::to_string).collect();
            let (xs, ys) = (app.session.default_scale_of(0, &ch[0]), app.session.default_scale_of(0, &ch[1]));
            let w = app.session.window_mut(plot).unwrap();
            (w.x_chan, w.y_chan, w.x_scale, w.y_scale) = (ch[0].clone(), ch[1].clone(), xs, ys);
            app.open_image_wall(0, GateTree::ROOT).unwrap();
            app.pick_event(0, step.get("pick").and_then(Json::as_f64).unwrap_or(0.0) as usize);
            app.set_module(Module::Workstation);
        } else if let Some(m) = text(step, "clean") {
            app.show_qc_cleaning(&m);
            let _ = draw(&mut app, false, 4);
            while !app.qc_idle() {
                std::thread::sleep(std::time::Duration::from_millis(50));
                let _ = draw(&mut app, false, 1);
            }
        } else if let Some(p) = step.get("pair").and_then(Json::as_arr) {
            // the two detectors of the before and after plots on the Compensation screen
            (app.comp.prev_x, app.comp.prev_y) = (p[0].as_str().unwrap().into(), p[1].as_str().unwrap().into());
        } else if let Some(d) = step.get("docks").and_then(Json::as_arr) {
            app.set_dock(super::docks::Side::Left, d[0].as_bool() == Some(true));
            app.set_dock(super::docks::Side::Right, d[1].as_bool() == Some(true));
        } else if let Some(name) = text(step, "save") {
            for dark in [false, true] {
                let (w, h, rgba) = draw(&mut app, dark, 10);
                super::snapshot::write_png(&out.join(format!("{name}-{}.png", if dark { "dark" } else { "light" })), w, h, &rgba).unwrap();
            }
        }
    }
}

/// Pictures of the linked parts on real files: `SF_SNAPSHOT_DIR=<folder> cargo test ... linked_pictures -- --ignored`
#[test]
#[ignore]
fn linked_pictures() {
    let dir = sf_fcs::test_assets().join("Treg-exp01");
    if !dir.join("TREG_G1-1_014.fcs").exists() {
        eprintln!("SKIPPED: Treg-exp01 missing");
        return;
    }
    let out = std::env::var_os("SF_SNAPSHOT_DIR").map(std::path::PathBuf::from).unwrap_or_else(|| std::env::temp_dir().join("sf-snapshots"));
    std::fs::create_dir_all(&out).unwrap();
    for dark in [false, true] {
        let ctx = egui::Context::default();
        let mut snap = super::snapshot::Snapshotter::default();
        let mut app = App::new();
        app.ws.linked.lit_off = false;
        app.theme_choice = if dark { theme::Choice::Dark } else { theme::Choice::Light };
        app.load_files(&["TREG_G1-1_014.fcs", "TREG_G1-2_015.fcs", "TREG_G2-1_018.fcs"].iter().map(|f| dir.join(f)).collect::<Vec<_>>());
        for s in 0..3 {
            for g in [
                r#""parent":[],"name":"Cells","type":"rectangle","x_channel":"FSC-A","y_channel":"SSC-A","x_min":50000,"x_max":240000,"y_min":10000,"y_max":200000"#,
                r#""parent":["Cells"],"name":"Singlets","type":"rectangle","x_channel":"FSC-A","y_channel":"FSC-W","x_min":60000,"x_max":200000,"y_min":70000,"y_max":130000"#,
                r#""parent":["Cells","Singlets"],"name":"Small","type":"interval","x_channel":"SSC-A","x_min":0,"x_max":60000"#,
            ] {
                let r = app.run_tool("create_gate", &j(&format!("{{\"sample\":{s},{g}}}")));
                assert!(!r.is_error, "{}", r.text);
            }
        }
        app.session.windows.clear();
        let cells = app.session.tree(0).find(&["Cells"]).unwrap();
        let singlets = app.session.tree(0).find(&["Cells", "Singlets"]).unwrap();
        let small = app.session.tree(0).find(&["Cells", "Singlets", "Small"]).unwrap();
        for (n, x, y) in [(cells, "FSC-A", "FSC-W"), (singlets, "SSC-A", "FSC-A")] {
            let id = app.open_tab(0, n).unwrap();
            let (xs, ys) = (app.session.default_scale_of(0, x), app.session.default_scale_of(0, y));
            let w = app.session.window_mut(id).unwrap();
            (w.x_chan, w.y_chan, w.x_scale, w.y_scale) = (x.into(), y.into(), xs, ys);
            if n == singlets {
                w.kind = crate::density::PlotKind::Histogram;
            }
        }
        let root = app.open_tab(0, GateTree::ROOT).unwrap();
        app.set_dock(super::docks::Side::Left, true);
        app.session.selected = Some((0, small));
        let mut t = 1.0;
        let mut run = |app: &mut App, events: Vec<egui::Event>, name: Option<&str>| {
            t += 0.05;
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1440.0, 900.0))), time: Some(t), events, ..Default::default() };
            let o = ctx.run(input, |c| app.show(c));
            snap.update(&o.textures_delta);
            if let Some(n) = name {
                let file = out.join(format!("linked-{n}-{}.png", if dark { "dark" } else { "light" }));
                super::snapshot::write_png(&file, 1440, 900, &snap.render(&ctx, &o, 1440, 900)).unwrap();
            }
            o
        };
        let find = |o: &egui::FullOutput, text: &str| {
            o.shapes.iter().filter_map(|s| match &s.shape { egui::Shape::Text(t) if t.galley.text() == text && t.pos.x < 340.0 => Some(t.pos + t.galley.size() * 0.5), _ => None }).next().unwrap_or_else(|| panic!("no {text}"))
        };
        for _ in 0..5 {
            run(&mut app, vec![], None);
        }
        let o = run(&mut app, vec![], None);
        let p = find(&o, "Small");
        run(&mut app, vec![egui::Event::PointerMoved(p)], None);
        let started = std::time::Instant::now();
        for _ in 0..8 {
            run(&mut app, vec![], None);
        }
        eprintln!("lighting three graphs, 8 frames: {:?}", started.elapsed());
        run(&mut app, vec![], Some("lit"));
        app.session.selected = Some((0, cells));
        let g = gate_of(&app, cells);
        let map = super::graph::Mapper { rect: app.ws.graphs[&root].plot_rect.unwrap(), range: app.ws.graphs[&root].range.unwrap() };
        let a = map.to_screen((g.xs[0].min(g.xs[1]), (g.ys[0] + g.ys[1]) / 2.0));
        run(&mut app, vec![egui::Event::PointerMoved(a)], None);
        run(&mut app, vec![button(a, true)], None);
        let started = std::time::Instant::now();
        for k in 1..=5 {
            run(&mut app, vec![egui::Event::PointerMoved(a + egui::vec2(12.0 * k as f32, 0.0))], None);
        }
        eprintln!("dragging, 5 frames: {:?}", started.elapsed());
        run(&mut app, vec![], Some("moving"));
        run(&mut app, vec![button(a + egui::vec2(60.0, 0.0), false)], None);
        run(&mut app, vec![], None);
    }
}

// ---- finding the way, one shared gate, questions to the cells (explore.rs, shared.rs, asks.rs) ------------------

/// Three samples sharing "Cells" (a rectangle) and "Low" (a range of FSC in it), both drawn on sample t; All Events (a)
/// and Cells (b) are open on it.
fn app_shared(ctx: &egui::Context) -> (App, u64, u64) {
    let mut app = app_with_sample();
    for (k, name) in ["u.fcs", "v.fcs"].iter().enumerate() {
        let mut rng = Rng::new(20 + k as u64);
        let events = (0..2500).flat_map(|_| [(rng.next_f64() * 200_000.0) as f32, (rng.next_f64() * 100_000.0) as f32, (rng.next_f64() * 20_000.0) as f32, (rng.next_f64() * 20_000.0) as f32]).collect();
        app.session.add_sample(LoadedSample::synthetic(name, &["FSC-A", "SSC-A", "CD3-A", "CD4-A"], vec![262_144.0; 4], events));
    }
    let a = app.open_tab(0, GateTree::ROOT).unwrap();
    let cells = app.session.commit_shape(a, &Shape::Rect { x0: 40_000.0, x1: 160_000.0, y0: 20_000.0, y1: 80_000.0 }, "Cells").unwrap();
    let b = app.open_tab(0, cells).unwrap();
    app.session.commit_shape(b, &Shape::Interval { x0: 0.0, x1: 90_000.0 }, "Low").unwrap();
    app.session.selected = Some((0, cells));
    app.ws.tab = Tab::Graph(a);
    app.set_dock(super::docks::Side::Left, true);
    settle(&mut app, ctx);
    (app, a, b)
}

fn mods(app: &mut App, ctx: &egui::Context, m: egui::Modifiers, events: Vec<egui::Event>) -> egui::FullOutput {
    let now = ctx.input(|i| i.time);
    let t = CLOCK.with(|c| {
        c.set((c.get() + 0.04).max(now + 0.01));
        c.get()
    });
    ctx.run(egui::RawInput { screen_rect: Some(screen()), time: Some(t), modifiers: m, events, ..Default::default() }, |c| app.show(c))
}

fn press(app: &mut App, ctx: &egui::Context, k: egui::Key, down: bool) {
    pointer(app, ctx, vec![egui::Event::Key { key: k, physical_key: Some(k), pressed: down, repeat: false, modifiers: Default::default() }]);
}

fn tap(app: &mut App, ctx: &egui::Context, k: egui::Key) {
    press(app, ctx, k, true);
    press(app, ctx, k, false);
}

fn screen_map(app: &App, id: u64) -> super::graph::Mapper {
    let g = &app.ws.graphs[&id];
    super::graph::Mapper { rect: g.plot_rect.unwrap(), range: g.range.unwrap() }
}

fn lefts(app: &App, path: &[&str]) -> Vec<f64> {
    (0..app.session.samples().len()).map(|s| gate_of_sample(app, s, app.session.tree(s).find(path).unwrap()).xs.iter().copied().fold(f64::INFINITY, f64::min)).collect()
}

fn drag_with(app: &mut App, ctx: &egui::Context, m: egui::Modifiers, a: Pos2, b: Pos2) {
    mods(app, ctx, m, vec![egui::Event::PointerMoved(a)]);
    mods(app, ctx, m, vec![button(a, true)]);
    for k in 1..=4 {
        mods(app, ctx, m, vec![egui::Event::PointerMoved(a + (b - a) * (k as f32 / 4.0))]);
    }
    mods(app, ctx, m, vec![button(b, false)]);
    settle(app, ctx);
}

#[test]
fn a_drag_moves_the_gate_in_every_sample_and_alt_drag_in_one_with_the_other_choice_offered() {
    let ctx = egui::Context::default();
    let (mut app, a, _) = app_shared(&ctx);
    let edge = |app: &App| screen_map(app, a).to_screen((lefts(app, &["Cells"])[0], 50_000.0));
    let was = lefts(&app, &["Cells"])[0];
    let p = edge(&app);
    drag_with(&mut app, &ctx, Default::default(), p, p + egui::vec2(30.0, 0.0));
    let l = lefts(&app, &["Cells"]);
    assert!(l[0] > was + 1000.0 && l[1] == l[0] && l[2] == l[0], "{l:?}");
    assert!(app.status.starts_with("Changed 'Cells' in all 3 samples: "), "{}", app.status);
    // kept in this sample alone after all
    let text = drawn_text(&frame(&mut app, &ctx));
    assert!(text.iter().any(|t| t == "Undo") && text.iter().any(|t| t == "Only in t"), "{text:?}");
    app.take_share_offer();
    settle(&mut app, &ctx);
    assert_eq!(lefts(&app, &["Cells"]), [l[0], was, was]);
    assert!(app.status.starts_with("Changed 'Cells' only in t: ") && drawn_text(&frame(&mut app, &ctx)).iter().any(|t| t == "Use in all 3 samples"), "{}", app.status);
    app.take_share_offer();
    settle(&mut app, &ctx);
    assert_eq!(lefts(&app, &["Cells"]), [l[0]; 3]);
    // Undo reaches every sample
    app.do_undo(0);
    settle(&mut app, &ctx);
    assert_eq!(lefts(&app, &["Cells"]), [l[0], was, was]);
    app.do_undo(0);
    settle(&mut app, &ctx);
    assert_eq!(lefts(&app, &["Cells"]), [was; 3]);
    let p = edge(&app);
    drag_with(&mut app, &ctx, egui::Modifiers::ALT, p, p + egui::vec2(30.0, 0.0));
    let l = lefts(&app, &["Cells"]);
    assert!(l[0] > was + 1000.0 && l[1] == was && l[2] == was, "{l:?}");
    let cells = app.session.tree(0).find(&["Cells"]).unwrap();
    assert_eq!(app.share_words(0, cells), ("own position here".into(), true));
    assert_eq!(app.share_words(1, app.session.tree(1).find(&["Cells"]).unwrap()), ("1 sample differs".into(), true));
    app.share_back(0, cells, None);
    assert_eq!((lefts(&app, &["Cells"]), app.share_words(0, cells).0), (vec![was; 3], "same in all 3".into()));
}

#[test]
fn a_shows_the_gate_on_every_sample_live_and_goes_back_to_the_same_graphs() {
    let ctx = egui::Context::default();
    let (mut app, a, b) = app_shared(&ctx);
    let (journal, range) = (app.journal.len(), app.ws.graphs[&a].range);
    tap(&mut app, &ctx, egui::Key::A);
    settle(&mut app, &ctx);
    assert_eq!(app.session.windows.iter().map(|w| w.sample).collect::<Vec<_>>(), [0, 1, 2]);
    let text = drawn_text(&frame(&mut app, &ctx));
    assert!(text.iter().any(|t| t == "Cells on 3 samples") && text.iter().any(|t| t == "Back to your graphs"), "{text:?}");
    assert!(["t", "u", "v"].iter().all(|n| text.iter().filter(|t| t == n).count() >= 2), "each graph says whose it is, as the list does: {text:?}");
    // the gate is live on each
    let c = app.session.windows[2].id;
    let was = lefts(&app, &["Cells"])[0];
    let p = screen_map(&app, c).to_screen((was, 50_000.0));
    drag_with(&mut app, &ctx, Default::default(), p, p + egui::vec2(20.0, 0.0));
    let l = lefts(&app, &["Cells"]);
    assert!(l[0] > was + 1000.0 && l == [l[0]; 3], "{l:?}");
    // the workspace remembers the user's graphs meanwhile
    app.workspace_content();
    assert_eq!(app.session.windows.len(), 3);
    // 1 to 9: that sample large, and back
    tap(&mut app, &ctx, egui::Key::Num2);
    assert_eq!(app.ws.maxed, Some(app.session.windows[1].id));
    tap(&mut app, &ctx, egui::Key::Num2);
    assert_eq!(app.ws.maxed, None);
    tap(&mut app, &ctx, egui::Key::Escape);
    settle(&mut app, &ctx);
    assert_eq!(app.session.windows.iter().map(|w| w.id).collect::<Vec<_>>(), [a, b]);
    assert_eq!((app.ws.tab, app.ws.graphs[&a].range), (Tab::Graph(a), range));
    assert_eq!(app.journal.len(), journal + 1, "looking is not logged, the move is: {:?}", app.journal);
}

/// The golden rule holds from the side-by-side view and in a deep tree: a double-click opens the population.
#[test]
fn a_double_click_still_opens_a_population_but_on_a_range_edge_it_finds_the_dip() {
    let ctx = egui::Context::default();
    let mut app = App::new();
    // two groups on CD4 with a gap between 3000 and 7000
    let mut rng = Rng::new(5);
    let ev = (0..4000).flat_map(|i| [(rng.next_f64() * 1000.0) as f32, if i % 2 == 0 { (rng.next_f64() * 3000.0) as f32 } else { (7000.0 + rng.next_f64() * 3000.0) as f32 }]).collect();
    app.session.add_sample(LoadedSample::synthetic("t.fcs", &["FSC-A", "Time"], vec![1000.0, 10_000.0], ev));
    let w = app.open_tab(0, GateTree::ROOT).unwrap();
    {
        let win = app.session.window_mut(w).unwrap();
        (win.x_chan, win.y_chan, win.x_scale, win.y_scale) = ("Time".into(), "FSC-A".into(), sf_core::scale::ScaleSpec::Identity, sf_core::scale::ScaleSpec::Identity);
    }
    let g = app.session.commit_shape(w, &Shape::Interval { x0: 3400.0, x1: 20_000.0 }, "High").unwrap();
    app.refit_window(w);
    settle(&mut app, &ctx);
    let dbl = |app: &mut App, p: Pos2| {
        pointer(app, &ctx, vec![egui::Event::PointerMoved(p)]);
        for down in [true, false, true, false] {
            pointer(app, &ctx, vec![button(p, down)]);
        }
        settle(app, &ctx);
    };
    let at = screen_map(&app, w).to_screen((3400.0, 200.0));
    dbl(&mut app, at);
    let x = gate_of(&app, g).xs[0];
    assert!((4500.0..5500.0).contains(&x), "{x}, {}", app.status);
    assert_eq!(app.session.windows.len(), 1, "an edge does not open");
    at_rest(&mut app, &ctx, 20);
    let at = screen_map(&app, w).to_screen((8500.0, 200.0));
    dbl(&mut app, at);
    assert_eq!(app.session.windows.len(), 2, "inside the gate it opens");
}

#[test]
fn backspace_goes_back_through_the_places_and_the_arrows_walk_the_tree() {
    let ctx = egui::Context::default();
    let (mut app, _, b) = app_shared(&ctx);
    let (cells, low) = (app.session.tree(0).find(&["Cells"]).unwrap(), app.session.tree(0).find(&["Cells", "Low"]).unwrap());
    let journal = app.journal.len();
    tap(&mut app, &ctx, egui::Key::ArrowDown);
    assert_eq!(app.session.selected, Some((0, low)));
    assert!(app.look_text().unwrap().starts_with("Low: "));
    tap(&mut app, &ctx, egui::Key::ArrowUp);
    assert_eq!((app.session.selected, app.ws.tab), (Some((0, cells)), Tab::Graph(b)), "its graph becomes the active one");
    app.show_sample(1);
    settle(&mut app, &ctx);
    app.set_module(Module::Statistics);
    settle(&mut app, &ctx);
    tap(&mut app, &ctx, egui::Key::Backspace);
    assert_eq!((app.module(), app.ws.tree_sample), (Module::Workstation, 1));
    tap(&mut app, &ctx, egui::Key::Backspace);
    assert_eq!((app.ws.tree_sample, app.session.window(b).unwrap().sample, app.session.selected), (0, 0, Some((0, cells))));
    assert_eq!(app.look_text().as_deref(), Some("Back to Cells in t."));
    tap(&mut app, &ctx, egui::Key::Backspace);
    assert_eq!(app.session.selected, Some((0, low)));
    for _ in 0..6 {
        tap(&mut app, &ctx, egui::Key::Backspace);
    }
    assert_eq!(app.look_text().as_deref(), Some("This is where you started."));
    for _ in 0..9 {
        app.go_back(true);
        settle(&mut app, &ctx);
    }
    assert_eq!((app.module(), app.look_text().as_deref()), (Module::Statistics, Some("This is the newest place.")));
    assert_eq!(app.journal.len(), journal, "finding the way is not a step of the analysis");
}

#[test]
fn space_looks_inside_a_gate_and_shift_names_the_cells_under_the_pointer() {
    let ctx = egui::Context::default();
    let (mut app, a, b) = app_shared(&ctx);
    let cells = app.session.tree(0).find(&["Cells"]).unwrap();
    let (range, journal) = (app.ws.graphs[&a].range, app.journal.len());
    let p = screen_map(&app, a).to_screen((100_000.0, 50_000.0));
    pointer(&mut app, &ctx, vec![egui::Event::PointerMoved(p)]);
    press(&mut app, &ctx, egui::Key::Space, true);
    at_rest(&mut app, &ctx, 2);
    assert_eq!((app.session.window(a).unwrap().node, app.session.window(b).unwrap().node), (cells, cells));
    assert!(app.look_text().unwrap().starts_with("Inside Cells: "));
    press(&mut app, &ctx, egui::Key::Space, false);
    at_rest(&mut app, &ctx, 2);
    assert_eq!((app.session.window(a).unwrap().node, app.ws.graphs[&a].range), (GateTree::ROOT, range));
    // an agent's command ends the look before it reads anything
    press(&mut app, &ctx, egui::Key::Space, true);
    app.run_tool("get_overview", &j("{}"));
    assert_eq!(app.session.window(a).unwrap().node, GateTree::ROOT);
    press(&mut app, &ctx, egui::Key::Space, false);
    let journal = journal + 1; // the agent's command

    let o = mods(&mut app, &ctx, egui::Modifiers::SHIFT, vec![egui::Event::PointerMoved(p)]);
    drop(o);
    mods(&mut app, &ctx, egui::Modifiers::SHIFT, vec![]);
    let text = drawn_text(&mods(&mut app, &ctx, egui::Modifiers::SHIFT, vec![]));
    let map = screen_map(&app, a);
    let near = app.session.window_points(a).unwrap().iter().filter(|d| map.to_screen(**d).distance(p) <= 9.0).count();
    assert!(near > 0 && text.contains(&format!("{near} events here")), "{near} {text:?}");
    assert!(text.iter().any(|t| t == "100 %"), "all of them are Cells: {text:?}");
    assert!(app.ws.graphs[&b].lit.is_some(), "they are lit on the other graph");
    mods(&mut app, &ctx, Default::default(), vec![]);
    assert!(!drawn_text(&frame(&mut app, &ctx)).iter().any(|t| t.ends_with("events here")));
    assert_eq!(app.journal.len(), journal);
}

#[test]
fn holding_undo_shows_how_it_was_and_undoes_nothing() {
    let ctx = egui::Context::default();
    let (mut app, a, _) = app_shared(&ctx);
    let was = lefts(&app, &["Cells"])[0];
    let p = screen_map(&app, a).to_screen((was, 50_000.0));
    drag_with(&mut app, &ctx, Default::default(), p, p + egui::vec2(30.0, 0.0));
    let now = lefts(&app, &["Cells"]);
    let (journal, seq) = (app.journal.len(), app.session.undo_seq());
    // the Undo button, found by its place: hold every spot of the toolbar row until the look begins
    let y = 50.0;
    let mut found = false;
    for x in (300..900).step_by(12) {
        let q = Pos2::new(x as f32, y);
        pointer(&mut app, &ctx, vec![egui::Event::PointerMoved(q)]);
        at_rest(&mut app, &ctx, 1);
        if ctx.input(|i| i.pointer.hover_pos()).is_some() && drawn_text(&{ let mut o = None; for _ in 0..20 { o = Some(mods(&mut app, &ctx, Default::default(), vec![])); } o.unwrap() }).iter().any(|t| t.contains("Hold to see how it was")) {
            pointer(&mut app, &ctx, vec![button(q, true)]);
            at_rest(&mut app, &ctx, 12);
            assert_eq!(lefts(&app, &["Cells"]), [was; 3], "every sample as it was");
            assert_eq!(app.look_text().as_deref(), Some("Before “Changed 'Cells' in all 3 samples”. Let go to come back to now."));
            pointer(&mut app, &ctx, vec![button(q, false)]);
            settle(&mut app, &ctx);
            found = true;
            break;
        }
    }
    assert!(found, "the Undo button says it can be held");
    assert_eq!(lefts(&app, &["Cells"]), now, "nothing was undone");
    assert_eq!((app.journal.len(), app.session.undo_seq(), app.look_text().as_deref()), (journal, seq, Some("Back to now. Nothing was undone.")));
}

#[test]
fn keys_held_ask_the_cells_and_the_answers_light_them() {
    let ctx = egui::Context::default();
    let (mut app, a, b) = app_shared(&ctx);
    let cells = app.session.tree(0).find(&["Cells"]).unwrap();
    press(&mut app, &ctx, egui::Key::U, true);
    at_rest(&mut app, &ctx, 2);
    let l = app.session.cells_on_line(0, cells).unwrap();
    let head = format!("On the line  {:.1} % of All Events", l.share());
    assert!(drawn_text(&frame(&mut app, &ctx)).contains(&head), "{head}");
    assert!(app.ws.graphs[&a].lit.is_some());
    press(&mut app, &ctx, egui::Key::U, false);
    at_rest(&mut app, &ctx, 1);
    assert!(app.answer().is_none());
    press(&mut app, &ctx, egui::Key::X, true);
    assert!(app.answer().unwrap().lines[0].starts_with("The only gate here, Low, leaves"));
    press(&mut app, &ctx, egui::Key::X, false);
    // one cell: outside Cells, so its mark on Cells is dashed and the card says by how much
    let map = screen_map(&app, a);
    let pts = app.session.window_points(a).unwrap();
    let k = pts.iter().position(|p| p.0 < 30_000.0 && (30_000.0..70_000.0).contains(&p.1)).unwrap();
    pointer(&mut app, &ctx, vec![egui::Event::PointerMoved(map.to_screen(pts[k]))]);
    press(&mut app, &ctx, egui::Key::C, true);
    let text = drawn_text(&mods(&mut app, &ctx, Default::default(), vec![]));
    assert!(text.iter().any(|t| t == "This one cell") && text.iter().any(|t| t.starts_with("out by ")), "{text:?}");
    press(&mut app, &ctx, egui::Key::C, false);
    assert!(app.ws.asks.cell.is_none());
    let _ = b;
}

#[test]
fn a_description_finds_cells_and_a_range_is_checked_in_every_sample() {
    let ctx = egui::Context::default();
    let (mut app, a, _) = app_shared(&ctx);
    app.session.set_marker("CD4-A", Some("CD4"));
    let cells = app.session.tree(0).find(&["Cells"]).unwrap();
    // F puts the keyboard in the box
    tap(&mut app, &ctx, egui::Key::F);
    settle(&mut app, &ctx);
    assert!(ctx.wants_keyboard_input());
    pointer(&mut app, &ctx, vec![egui::Event::Text("CDX+".into())]);
    settle(&mut app, &ctx);
    assert_eq!(app.ws.filter, "CDX+");
    let ans = app.answer().unwrap();
    assert!(ans.bad && ans.lines[0] == "CDX is not in this panel.", "{:?}", ans.lines);
    assert_eq!(app.tree_rows(0).len(), 3, "a description chooses no rows");
    // the user's own gate says where + begins
    let scale = app.session.default_scale_of(0, "CD4-A");
    let t = scale.build().unwrap();
    let mut g = Gate::new(GateKind::Interval, "CD4-A", None, vec![t.forward(10_000.0), t.forward(1.0e6)], vec![]).unwrap();
    g.x_scale = scale;
    app.session.add_gate_set(0, GateTree::ROOT, vec![("Helper".into(), g)]).unwrap();
    app.session.selected = Some((0, cells));
    app.ws.filter = "CD4+".into();
    settle(&mut app, &ctx);
    let ans = app.answer().unwrap();
    assert!(!ans.bad && ans.head.ends_with("% of Cells") && ans.lines[0].ends_with("CD4 from your Helper gate."), "{} {:?}", ans.head, ans.lines);
    assert!(app.ws.graphs[&a].lit.is_some());
    // what is expected of a population
    app.ws.filter = "Cells 0-1 %".into();
    assert!(app.answer().unwrap().lines[0].contains("0 of 3 samples are"));
    app.keep_expected();
    assert!(app.status.starts_with("'Cells' expected 0 to 1 %: t, u, v are outside."), "{}", app.status);
    settle(&mut app, &ctx);
    let text = drawn_text(&frame(&mut app, &ctx));
    assert_eq!(text.iter().filter(|t| *t == "high").count(), 3, "{text:?}");
    assert!(text.iter().any(|t| t == "% Cells, 0–1"));
    app.do_undo(0);
    assert_eq!(app.session.expected(&["Cells".to_string()]), None);
}

#[test]
fn pointing_at_a_channel_tries_it_and_a_click_or_esc_decides() {
    let ctx = egui::Context::default();
    let (mut app, a, _) = app_shared(&ctx);
    let title = |app: &mut App, t: &str| -> Pos2 {
        let plot = app.ws.graphs[&a].plot_rect.unwrap();
        fn walk(s: &egui::Shape, t: &str, out: &mut Vec<Pos2>) {
            match s {
                egui::Shape::Text(x) if x.galley.text() == t => out.push(x.pos + x.galley.size() * 0.5),
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, t, out)),
                _ => {}
            }
        }
        let mut at = Vec::new();
        frame(app, &ctx).shapes.iter().for_each(|s| walk(&s.shape, t, &mut at));
        at.into_iter().filter(|p| plot.expand(60.0).contains(*p)).last().unwrap_or_else(|| panic!("no {t}"))
    };
    let click = |app: &mut App, p: Pos2| {
        for e in [egui::Event::PointerMoved(p), button(p, true), button(p, false)] {
            pointer(app, &ctx, vec![e]);
        }
        at_rest(app, &ctx, 2);
    };
    let p = title(&mut app, "FSC-A");
    click(&mut app, p);
    assert!(drawn_text(&frame(&mut app, &ctx)).iter().any(|t| t == "Point to try, click to keep"));
    let list = |app: &mut App, t: &str| -> Pos2 {
        let mut at = Vec::new();
        for s in frame(app, &ctx).shapes {
            if let egui::Shape::Text(x) = &s.shape {
                if x.galley.text() == t {
                    at.push(x.pos + x.galley.size() * 0.5);
                }
            }
        }
        *at.last().unwrap()
    };
    let q = list(&mut app, "CD3-A");
    pointer(&mut app, &ctx, vec![egui::Event::PointerMoved(q)]);
    at_rest(&mut app, &ctx, 2);
    assert_eq!(app.session.window(a).unwrap().x_chan, "CD3-A", "pointing shows it");
    tap(&mut app, &ctx, egui::Key::Escape);
    at_rest(&mut app, &ctx, 1);
    assert_eq!(app.session.window(a).unwrap().x_chan, "FSC-A", "Esc puts it back");
    let p = title(&mut app, "FSC-A");
    click(&mut app, p);
    let q = list(&mut app, "CD3-A");
    click(&mut app, q);
    assert_eq!((app.session.window(a).unwrap().x_chan.as_str(), app.status.as_str()), ("CD3-A", "X axis: CD3-A"));
}

/// Pictures of these on real files, light and dark, as for the linked parts.
#[test]
#[ignore]
fn way_pictures() {
    let dir = sf_fcs::test_assets().join("Treg-exp01");
    if !dir.join("TREG_G1-1_014.fcs").exists() {
        eprintln!("SKIPPED: Treg-exp01 missing");
        return;
    }
    let out = std::env::var_os("SF_SNAPSHOT_DIR").map(std::path::PathBuf::from).unwrap_or_else(|| std::env::temp_dir().join("sf-snapshots"));
    std::fs::create_dir_all(&out).unwrap();
    for dark in [false, true] {
        let ctx = egui::Context::default();
        let mut snap = super::snapshot::Snapshotter::default();
        let mut app = App::new();
        app.theme_choice = if dark { theme::Choice::Dark } else { theme::Choice::Light };
        app.load_files(&["TREG_G1-1_014.fcs", "TREG_G1-2_015.fcs", "TREG_G2-1_018.fcs"].iter().map(|f| dir.join(f)).collect::<Vec<_>>());
        let root = app.open_tab(0, GateTree::ROOT).unwrap();
        let cells = app.session.commit_shape(root, &Shape::Rect { x0: 50_000.0, x1: 240_000.0, y0: 10_000.0, y1: 200_000.0 }, "Cells").unwrap();
        let wc = app.open_tab(0, cells).unwrap();
        app.session.commit_shape(wc, &Shape::Interval { x0: 60_000.0, x1: 130_000.0 }, "Small").unwrap();
        app.set_dock(super::docks::Side::Left, true);
        app.set_dock(super::docks::Side::Right, true);
        app.session.selected = Some((0, cells));
        app.ws.tab = Tab::Graph(root);
        let mut t = 1.0;
        let mut run = |app: &mut App, m: egui::Modifiers, events: Vec<egui::Event>, name: Option<&str>| {
            t += 0.05;
            let started = std::time::Instant::now();
            let o = ctx.run(egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1440.0, 900.0))), time: Some(t), modifiers: m, events, ..Default::default() }, |c| app.show(c));
            let took = started.elapsed();
            snap.update(&o.textures_delta);
            if let Some(n) = name {
                eprintln!("{n}: {took:?}");
                super::snapshot::write_png(&out.join(format!("way-{n}-{}.png", if dark { "dark" } else { "light" })), 1440, 900, &snap.render(&ctx, &o, 1440, 900)).unwrap();
            }
        };
        let none = egui::Modifiers::default();
        let k = |k: egui::Key, down: bool| vec![egui::Event::Key { key: k, physical_key: Some(k), pressed: down, repeat: false, modifiers: Default::default() }];
        for _ in 0..5 {
            run(&mut app, none, vec![], None);
        }
        let mut hold = |app: &mut App, key: egui::Key, name: &str| {
            let started = std::time::Instant::now();
            run(app, none, k(key, true), None);
            run(app, none, vec![], None);
            eprintln!("{name}, first two frames: {:?}", started.elapsed());
            run(app, none, vec![], Some(name));
            run(app, none, k(key, false), None);
            run(app, none, vec![], None);
        };
        hold(&mut app, egui::Key::U, "line");
        hold(&mut app, egui::Key::X, "nogate");
        app.toggle_apart();
        hold(&mut app, egui::Key::F9, "apart");
        app.toggle_apart();
        app.toggle_across();
        hold(&mut app, egui::Key::F9, "across");
        app.toggle_across();
        let map = screen_map(&app, wc);
        let p = map.to_screen((90_000.0, 60_000.0));
        run(&mut app, none, vec![egui::Event::PointerMoved(p)], None);
        run(&mut app, egui::Modifiers::SHIFT, vec![], None);
        run(&mut app, egui::Modifiers::SHIFT, vec![], None);
        run(&mut app, egui::Modifiers::SHIFT, vec![], Some("near"));
        run(&mut app, none, k(egui::Key::C, true), None);
        run(&mut app, none, vec![], Some("cell"));
        run(&mut app, none, k(egui::Key::C, false), None);
        // the channel chooser with each channel's curve, then the marker sheets
        let at = app.ws.graphs[&wc].canvas_rect.unwrap();
        let w = app.session.window(wc).unwrap().clone();
        app.ws.shared.trying = Some(super::shared::Trying { id: wc, x_axis: true, was: (w.x_chan, w.y_chan, w.x_scale, w.y_scale), at, fresh: true });
        for _ in 0..40 {
            run(&mut app, none, vec![], None);
        }
        run(&mut app, none, vec![], Some("choose"));
        app.stop_trying();
        app.set_module(Module::DimReduction);
        for _ in 0..60 {
            run(&mut app, none, vec![], None);
        }
        run(&mut app, none, vec![], Some("markers"));
    }
}

/// Work saved while a move changed one sample keeps doing so when it is opened, says so, and can be switched.
#[test]
fn an_older_workspace_keeps_a_move_in_one_sample_until_the_user_says_otherwise() {
    let ctx = egui::Context::default();
    let (mut app, a, _) = app_shared(&ctx);
    assert!(app.session.moves_together("All Samples"), "new work moves everywhere");
    app.session.all_synced = false;
    let was = lefts(&app, &["Cells"])[0];
    let p = screen_map(&app, a).to_screen((was, 50_000.0));
    drag_with(&mut app, &ctx, Default::default(), p, p + egui::vec2(30.0, 0.0));
    let l = lefts(&app, &["Cells"]);
    assert!(l[0] > was + 1000.0 && l[1] == was && l[2] == was, "{l:?}");
    assert!(app.status.starts_with("Changed 'Cells' only in t: "), "{}", app.status);
    app.take_share_offer();
    assert_eq!(lefts(&app, &["Cells"]), [l[0]; 3]);
}

/// Beside a graph every gate has a line with its % in each sample; a click on a dot goes to that sample.
#[test]
fn each_gate_shows_its_share_in_every_sample_and_a_dot_goes_there() {
    let ctx = egui::Context::default();
    let mut app = three_sample_app();
    let (w, plot) = ready_tab(&mut app, &ctx);
    // no gate yet: the channels' curves stand there instead, and no lines
    let said = drawn_text(&frame(&mut app, &ctx));
    assert!(said.iter().any(|t| t == "All Events in each channel") && !said.iter().any(|t| t.starts_with("% of ")), "{said:?}");
    assert!(app.ws.graphs[&w].canvas_rect.unwrap().right() < plot.right() + 40.0, "a copied picture is the graph alone");
    app.session.commit_shape(w, &Shape::Rect { x0: 0.0, x1: 100_000.0, y0: 0.0, y1: 150_000.0 }, "A").unwrap();
    // three samples that differ clearly: each gets its own position
    app.session.all_synced = false;
    for (s, x1) in [(1, 40_000.0), (2, 180_000.0)] {
        let k = app.session.tree(s).find(&["A"]).unwrap();
        let mut g = app.session.gate_of(s, k).unwrap();
        g.xs.iter_mut().for_each(|x| if *x > 50_000.0 { *x = x1 });
        app.session.edit_gate(s, k, g).unwrap();
    }
    settle(&mut app, &ctx);
    let out = frame(&mut app, &ctx);
    let said = drawn_text(&out);
    assert!(said.iter().any(|t| t == "% of All Events in 3 samples"), "{said:?}");
    let share = |app: &mut App, s: usize| {
        let k = app.session.tree(s).find(&["A"]).unwrap();
        100.0 * app.session.count(s, k) as f64 / app.session.count(s, GateTree::ROOT) as f64
    };
    let v: Vec<f64> = (0..3).map(|s| share(&mut app, s)).collect();
    assert!(v[1] < v[0] && v[0] < v[2], "{v:?}");
    assert!(said.contains(&format!("{:.1} %", v[0])), "the number beside the name is this sample's");
    let line = ctx.read_response(egui::Id::new(("gate_line", w, 0usize))).expect("a line for the gate").rect;
    let end = super::glance::axis_end(v.iter().copied().fold(0.0, f64::max));
    let at = |v: f64| Pos2::new(line.left() + 6.0 + (v / end) as f32 * (line.width() - 12.0), line.center().y);
    assert!(!app.ws.graphs[&w].canvas_rect.unwrap().contains(at(v[2])), "a copied picture is the graph alone");
    let steps = app.journal.len();
    for ev in [vec![egui::Event::PointerMoved(at(v[2]))], vec![button(at(v[2]), true)], vec![button(at(v[2]), false)]] {
        pointer(&mut app, &ctx, ev);
    }
    assert_eq!((app.ws.tree_sample, app.session.window(w).unwrap().sample), (2, 2));
    assert_eq!(app.journal.len(), steps, "looking at a sample is not a step of the analysis");
    let said = drawn_text(&frame(&mut app, &ctx));
    assert!(said.contains(&format!("{:.1} %", v[2])));
}

/// Before a run, Dim. Reduction shows the markers themselves and what is still missing.
#[test]
fn the_markers_are_chosen_by_their_curves_and_a_blank_screen_says_what_is_missing() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    app.module = Module::DimReduction;
    settle(&mut app, &ctx);
    let said = drawn_text(&frame(&mut app, &ctx));
    assert!(said.iter().any(|t| t == "2 of 4 markers") && said.iter().any(|t| t == "Ready: press Run embedding."), "{said:?}");
    assert_eq!(app.shapes(&ctx, &[0], &[], "CD3-A").len(), 1);
    assert!(app.shapes(&ctx, &[0], &["gone".into()], "CD3-A").is_empty(), "no population, no curve");
    app.disc.features[0].1 = false;
    let said = drawn_text(&frame(&mut app, &ctx));
    assert!(said.iter().any(|t| t == "Tick at least two markers") && !said.iter().any(|t| t.starts_with("Ready")), "{said:?}");
    app.module = Module::StatsComparison;
    settle(&mut app, &ctx);
    let said = drawn_text(&frame(&mut app, &ctx));
    assert!(said.iter().any(|t| t == "Population: All Events") && said.iter().any(|t| t.starts_with("No sample has a group yet")), "{said:?}");
}

/// The bar names every module without scrolling, and its last row folds the names away and back.
#[test]
fn every_module_in_the_left_bar_has_its_name_and_the_names_fold_away() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    app.nav_expanded = true;
    for _ in 0..12 {
        pointer(&mut app, &ctx, vec![]);
    }
    let named = |out: &egui::FullOutput| -> Vec<Rect> {
        out.shapes.iter().filter_map(|c| match &c.shape {
            egui::Shape::Text(t) if Module::GROUPS.iter().any(|(_, m)| m.iter().any(|m| m.label() == t.galley.text())) && t.pos.x < 160.0 => Some(Rect::from_min_size(t.pos, t.galley.size())),
            _ => None,
        }).collect()
    };
    let n = named(&frame(&mut app, &ctx));
    assert_eq!(n.len(), Module::GROUPS.iter().map(|g| g.1.len()).sum::<usize>());
    assert!(n.iter().all(|r| r.right() <= 155.0 && r.bottom() < 850.0), "cut or below the window: {n:?}");
    app.nav_expanded = false;
    for _ in 0..12 {
        pointer(&mut app, &ctx, vec![]);
    }
    assert!(named(&frame(&mut app, &ctx)).is_empty());
}

/// Pictures of a population opened below its parent and of a graph in a window of its own (SF_SNAPSHOT_DIR).
#[test]
#[ignore]
fn window_pictures() {
    let dir = sf_fcs::test_assets().join("Treg-exp01");
    if !dir.join("TREG_G1-1_014.fcs").exists() {
        eprintln!("SKIPPED: Treg-exp01 missing");
        return;
    }
    let out = std::env::var_os("SF_SNAPSHOT_DIR").map(std::path::PathBuf::from).unwrap_or_else(|| std::env::temp_dir().join("sf-snapshots"));
    std::fs::create_dir_all(&out).unwrap();
    for dark in [false, true] {
        let ctx = egui::Context::default();
        let mut snap = super::snapshot::Snapshotter::default();
        let mut app = App::new();
        app.theme_choice = if dark { theme::Choice::Dark } else { theme::Choice::Light };
        app.nav_expanded = true;
        app.load_files(&["TREG_G1-1_014.fcs", "TREG_G1-2_015.fcs", "TREG_G2-1_018.fcs"].iter().map(|f| dir.join(f)).collect::<Vec<_>>());
        let root = app.open_tab(0, GateTree::ROOT).unwrap();
        let cells = app.session.commit_shape(root, &Shape::Rect { x0: 50_000.0, x1: 240_000.0, y0: 10_000.0, y1: 200_000.0 }, "Cells").unwrap();
        let mut t = 1.0;
        let mut run = |app: &mut App, n: usize, name: Option<&str>| {
            for i in 0..n {
                t += 0.05;
                let o = ctx.run(egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1440.0, 900.0))), time: Some(t), ..Default::default() }, |c| app.show(c));
                snap.update(&o.textures_delta);
                if let Some(name) = name.filter(|_| i + 1 == n) {
                    super::snapshot::write_png(&out.join(format!("win-{name}-{}.png", if dark { "dark" } else { "light" })), 1440, 900, &snap.render(&ctx, &o, 1440, 900)).unwrap();
                }
            }
        };
        run(&mut app, 6, Some("before"));
        let sub = app.open_tab(0, cells).unwrap();
        run(&mut app, 20, Some("opened"));
        app.ws.detached.insert(sub);
        run(&mut app, 20, Some("detached"));
    }
}

/// A run of 20,000 events over 20 s with a burst in one detector at 10 s.
fn qc_run_app(names: &[&str]) -> App {
    let mut app = App::new();
    app.set_headless();
    for (k, name) in names.iter().enumerate() {
        let mut ev: Vec<f32> = Vec::new();
        for i in 0..20_000usize {
            let r = |m: usize| ((i * 7919 + 131 * k + 17 * m) % 1000) as f32 / 1000.0;
            let burst = if (10_000..10_500).contains(&i) { 6.0 } else { 1.0 };
            ev.extend([i as f32 / 1000.0, 50_000.0 + 20_000.0 * r(1), 2_000.0 * burst * (1.0 + 0.3 * r(2)), 500.0 * (1.0 + 0.4 * r(3))]);
        }
        let mut s = LoadedSample::synthetic(name, &["Time", "FSC-A", "PE-A", "FITC-A"], vec![262_144.0; 4], ev);
        s.keywords.insert("$TIMESTEP".into(), "1".into());
        app.session.add_sample(s);
    }
    app.set_module(Module::Qc);
    app
}

fn until_idle(app: &mut App, ctx: &egui::Context) {
    for _ in 0..3 {
        frame(app, ctx);
    }
    let t0 = std::time::Instant::now();
    while !app.qc_idle() {
        assert!(t0.elapsed().as_secs() < 60, "the QC work did not finish");
        std::thread::sleep(std::time::Duration::from_millis(5));
        frame(app, ctx);
    }
    frame(app, ctx);
}

/// The method shown cleans by itself; another method, file or view does not lose what is worked out, and only a
/// change of the events does.
#[test]
fn a_qc_result_stays_until_its_events_change() {
    let ctx = egui::Context::default();
    let mut app = qc_run_app(&["a.fcs", "b.fcs", "c.fcs"]);
    app.qc.view = qc_view::QcView::Cleaning;
    app.qc.clean_method = 2;
    until_idle(&mut app, &ctx);
    let first = app.qc_cleaned(0, 2).expect("cleaned without a press").clone().unwrap();
    app.qc.clean_method = 4;
    until_idle(&mut app, &ctx);
    app.qc.picked = Some(1);
    until_idle(&mut app, &ctx);
    app.run_qc_screen();
    assert_eq!(app.qc.view, qc_view::QcView::Score);
    until_idle(&mut app, &ctx);
    let same = app.qc_cleaned(0, 2).unwrap().clone().unwrap();
    assert!(std::rc::Rc::ptr_eq(&first, &same), "the same result, not worked out again");
    assert!(app.qc_cleaned(0, 4).is_some() && app.qc_cleaned(1, 4).is_some() && app.qc_cleaned(1, 2).is_none());
    // gating does not touch it, other events do
    app.put_qc_pass(0, &first.keep, "QC pass", "flowCut").unwrap();
    frame(&mut app, &ctx);
    assert!(app.qc_cleaned(0, 2).is_some());
    let mut other = app.session.sample(0).clone();
    other.events.iter_mut().for_each(|v| *v *= 1.5);
    assert_ne!(super::qc_run::run_id(app.session.sample(0)), super::qc_run::run_id(&other), "compensated or unmixed events are another run");
}

/// One press cleans every file and makes the population in each, while the window stays usable; also when the user
/// is on another screen.
#[test]
fn qc_pass_is_made_in_every_file() {
    let ctx = egui::Context::default();
    let mut app = qc_run_app(&["a.fcs", "b.fcs", "c.fcs"]);
    app.qc.view = qc_view::QcView::Cleaning;
    app.qc.clean_method = 2;
    frame(&mut app, &ctx);
    app.qc.rule = 2;
    app.qc.own = vec![None, Some(4), None];
    app.qc.runs_kept.make_all = true;
    frame(&mut app, &ctx);
    app.set_module(Module::Workstation);
    until_idle(&mut app, &ctx);
    assert!(!app.qc.runs_kept.make_all);
    for s in 0..3 {
        let kept = app.qc_cleaned(s, app.qc_rule_of(s)).unwrap().clone().unwrap().keep.iter().filter(|k| **k).count();
        let n = app.session.tree(s).find(&["QC pass"]).expect("made");
        assert_eq!(app.session.count(s, n), kept);
    }
    // the file with its own rule is named wherever these files are compared, and only when it is among them
    let w = app.qc_mixed(&[0, 1, 2]).expect("two rules");
    assert!(w.starts_with("b (StreamFLOW QC) differs from the rest, which are cleaned by flowCut"), "{w}");
    assert_eq!(app.qc_mixed(&[0, 2]), None);
    // a workspace opened again has the rules its populations say
    app.qc = qc_view::State::new();
    app.set_module(Module::Qc);
    frame(&mut app, &ctx);
    assert_eq!((app.qc.rule, app.qc.own.clone()), (2, vec![None, Some(4), None]));
    // one Undo takes the population back in every file
    app.do_undo(0);
    assert!((0..3).all(|s| app.session.tree(s).find(&["QC pass"]).is_none()), "{}", app.status);
}

/// Scores, ticks and roles stay with their files when others are removed, and a file added later is listed.
#[test]
fn qc_choices_stay_with_their_files() {
    let ctx = egui::Context::default();
    let mut app = qc_run_app(&["a.fcs", "b.fcs", "c.fcs"]);
    app.run_qc_screen();
    app.qc.roles = vec![0, 1, 2];
    app.qc.runs = vec![true, false, true];
    app.qc.picked = Some(2);
    frame(&mut app, &ctx);
    let c = app.qc.scores.iter().find(|s| s.0 == 2).unwrap().1.score;
    // another workspace with b and c only, then with a file more
    let mut next = qc_run_app(&["x.fcs", "b.fcs", "c.fcs"]);
    let (b, last) = (app.session.sample(1).clone(), app.session.sample(2).clone());
    next.session = crate::session::Session::new();
    [b, last].into_iter().for_each(|s| {
        next.session.add_sample(s);
    });
    std::mem::swap(&mut app.session, &mut next.session);
    frame(&mut app, &ctx);
    assert_eq!((app.qc.roles.clone(), app.qc.runs.clone(), app.qc.picked), (vec![1, 2], vec![false, true], Some(1)));
    assert_eq!(app.qc.scores.len(), 2);
    assert_eq!(app.qc.scores.iter().find(|s| s.0 == 1).unwrap().1.score, c);
    let extra = qc_run_app(&["d.fcs"]).session.sample(0).clone();
    app.session.add_sample(extra);
    frame(&mut app, &ctx);
    assert_eq!((app.qc.scores.len(), app.qc.runs.clone()), (2, vec![false, true, true]), "a new file waits for its score and loses nobody else's");
}

/// Dragging along one chart zooms all of them, a double-click shows the whole run again.
#[test]
fn a_drag_on_a_run_chart_zooms_every_chart() {
    let ctx = egui::Context::default();
    let mut app = qc_run_app(&["a.fcs"]);
    app.qc.view = qc_view::QcView::Cleaning;
    app.qc.clean_method = 2;
    until_idle(&mut app, &ctx);
    let t = app.qc_cleaned(0, 2).unwrap().clone().unwrap();
    let mut time = 10.0;
    let mut go = |app: &mut App, events: Vec<egui::Event>, dt: f64| {
        time += dt;
        let o = ctx.run(egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1440.0, 900.0))), time: Some(time), events, ..Default::default() }, |c| app.show(c));
        o
    };
    // the flow-rate chart: found by its name on the left
    let o = go(&mut app, vec![], 0.05);
    let o = if o.shapes.is_empty() { go(&mut app, vec![], 0.05) } else { o };
    let at = o.shapes.iter().filter_map(|s| match &s.shape {
        egui::Shape::Text(t) if t.galley.text() == "events / s" => Some(t.pos),
        _ => None,
    }).next().expect("the flow-rate chart");
    let (a, b) = (at + egui::vec2(300.0, 40.0), at + egui::vec2(500.0, 40.0));
    let press = |p: Pos2, down: bool| egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed: down, modifiers: Default::default() };
    go(&mut app, vec![egui::Event::PointerMoved(a)], 0.05);
    go(&mut app, vec![press(a, true)], 0.05);
    go(&mut app, vec![egui::Event::PointerMoved(a + egui::vec2(60.0, 0.0))], 0.05);
    go(&mut app, vec![egui::Event::PointerMoved(b)], 0.05);
    go(&mut app, vec![press(b, false)], 0.05);
    go(&mut app, vec![], 0.05);
    let (x0, x1) = app.qc.runs_kept.span().expect("zoomed");
    assert!(x0 > 0.5 && x1 > x0 + 1.0 && x1 < *t.trace.x.last().unwrap() - 0.5, "{x0} {x1}");
    go(&mut app, vec![], 1.0);
    for _ in 0..2 {
        go(&mut app, vec![press(b, true)], 0.05);
        go(&mut app, vec![press(b, false)], 0.05);
    }
    go(&mut app, vec![], 0.05);
    assert_eq!(app.qc.runs_kept.span(), None, "the whole run again");
}

/// The chosen part of a segmented control has its whole outline drawn after every fill beside it.
#[test]
fn a_segmented_control_draws_its_choice_last() {
    let ctx = egui::Context::default();
    let draw = |on: usize| {
        let mut o = None;
        for _ in 0..2 {
            o = Some(ctx.run(Default::default(), |c| {
                egui::CentralPanel::default().show(c, |ui| {
                    super::panel_result::seg(ui, &[("Panel", ""), ("Spread", ""), ("Order list", "")], on);
                });
            }));
        }
        o.unwrap().shapes.into_iter().filter_map(|s| match s.shape {
            egui::Shape::Rect(r) => Some(r),
            _ => None,
        }).collect::<Vec<_>>()
    };
    for on in 0..3 {
        let r = draw(on);
        let last = r.last().unwrap();
        assert!(last.stroke.color == theme::accent() && last.fill == egui::Color32::TRANSPARENT, "{on}: the outline comes last");
        let track = r.iter().find(|x| x.fill == theme::input() && x.rect.width() > last.rect.width() * 1.5).expect("one track under all");
        assert!(track.rect.contains_rect(last.rect), "{on}");
    }
}

/// Changing the sample and coming back brings the fit back; so does an earlier clustering after a newer one.
#[test]
fn a_fit_and_a_clustering_come_back() {
    let ctx = egui::Context::default();
    let mut app = qc_run_app(&["a.fcs", "b.fcs"]);
    app.set_module(Module::Apoptosis);
    frame(&mut app, &ctx);
    (app.ana.annexin_channel, app.ana.pi_channel) = ("PE-A".into(), "FITC-A".into());
    app.run_apoptosis();
    let first = app.ana.apop.clone().expect(&app.status);
    frame(&mut app, &ctx);
    app.ana.sample = 1;
    frame(&mut app, &ctx);
    app.run_apoptosis();
    let second = app.ana.apop.clone().expect(&app.status);
    assert_ne!(first.0, second.0);
    app.ana.sample = 0;
    frame(&mut app, &ctx);
    let back = app.ana.apop.clone().unwrap();
    assert_eq!((back.0, back.1.quadrants.live), (first.0, first.1.quadrants.live), "the first sample's own numbers again");
    // clusterings
    app.set_module(Module::Clustering);
    frame(&mut app, &ctx);
    app.disc.per_sample = 300;
    app.disc.cluster_method = crate::embed::ClusterMethod::KMeans;
    let cluster = |app: &mut App, k: usize| {
        app.disc.k = k;
        app.disc_run_clustering();
        let t0 = std::time::Instant::now();
        while app.disc.is_busy() {
            assert!(t0.elapsed().as_secs() < 60);
            std::thread::sleep(std::time::Duration::from_millis(5));
            frame(app, &ctx);
        }
        app.disc.clus.clone().expect(&app.status)
    };
    let four = cluster(&mut app, 4);
    app.disc.names[0] = "Mine".into();
    let seven = cluster(&mut app, 7);
    assert_eq!((app.disc.shelf.len(), seven.n_clusters), (1, 7));
    app.disc_bring_back(0);
    assert_eq!(app.disc.clus.as_ref().unwrap().labels, four.labels);
    assert_eq!(app.disc.names[0], "Mine", "with the names it had");
    app.disc_bring_back(0);
    assert_eq!(app.disc.clus.as_ref().unwrap().labels, seven.labels, "and back again");
    frame(&mut app, &ctx);
}

/// Light and dark pictures of the QC views and of the Inspector on a gate (`SF_SNAPSHOT_DIR`).
#[test]
#[ignore]
fn qc_and_inspector_pictures() {
    let dir = sf_fcs::test_assets().join("Treg-exp01");
    let file = dir.join("TREG_ZOMBIE AL700_003.fcs");
    if !file.exists() {
        eprintln!("SKIPPED: Treg-exp01 missing");
        return;
    }
    let out = std::env::var_os("SF_SNAPSHOT_DIR").map(std::path::PathBuf::from).unwrap_or_else(|| std::env::temp_dir().join("sf-snapshots"));
    std::fs::create_dir_all(&out).unwrap();
    for dark in [false, true] {
        let ctx = egui::Context::default();
        let mut snap = super::snapshot::Snapshotter::default();
        let mut app = App::new();
        app.theme_choice = if dark { theme::Choice::Dark } else { theme::Choice::Light };
        app.load_files(&["TREG_ZOMBIE AL700_003.fcs", "TREG_G1-1_014.fcs", "TREG_G1-2_015.fcs", "TREG_G2-1_018.fcs"].iter().map(|f| dir.join(f)).collect::<Vec<_>>());
        let mut t = 1.0;
        let mut run = |app: &mut App, n: usize, at: Option<Pos2>, name: Option<&str>| {
            let high = if name == Some("cleaning") { 2300 } else { 1200 };
            for i in 0..n {
                t += 0.05;
                let events = at.map(egui::Event::PointerMoved).into_iter().collect();
                // tall: the whole of a view on one picture
                let o = ctx.run(egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1440.0, high as f32))), time: Some(t), events, ..Default::default() }, |c| app.show(c));
                snap.update(&o.textures_delta);
                if let Some(name) = name.filter(|_| i + 1 == n) {
                    super::snapshot::write_png(&out.join(format!("qc-{name}-{}.png", if dark { "dark" } else { "light" })), 1440, high, &snap.render(&ctx, &o, 1440, high)).unwrap();
                }
            }
        };
        let wait = |app: &mut App, run: &mut dyn FnMut(&mut App, usize, Option<Pos2>, Option<&str>)| {
            run(app, 4, None, None);
            while !app.qc_idle() {
                std::thread::sleep(std::time::Duration::from_millis(30));
                run(app, 1, None, None);
            }
        };
        app.set_module(Module::Qc);
        app.run_qc_screen();
        app.qc.picked = Some(0);
        wait(&mut app, &mut run);
        run(&mut app, 6, Some(Pos2::new(800.0, 500.0)), Some("score"));
        app.show_qc_cleaning("streamflow");
        run(&mut app, 2, None, Some("cleaning-first"));
        for m in [0, 1, 2, 3] {
            app.qc.clean_method = m;
            app.qc_clean_picked();
        }
        app.qc.clean_method = 1;
        wait(&mut app, &mut run);
        run(&mut app, 6, Some(Pos2::new(900.0, 250.0)), Some("cleaning"));
        app.qc.view = qc_view::QcView::LeveyJennings;
        for (runs, rcv) in [(vec![0, 1, 2, 3], false)] {
            let ch: Vec<String> = ["FITC-A", "APC-A", "BV711-A"].iter().map(|c| c.to_string()).collect();
            let r = app.lj_report(&runs, &[], &ch, rcv, 4);
            app.qc_put_lj(&runs, rcv, 4, r);
        }
        run(&mut app, 4, Some(Pos2::new(700.0, 330.0)), Some("lj"));
        app.set_module(Module::Workstation);
        let root = app.open_tab(1, GateTree::ROOT).unwrap();
        let cells = app.session.commit_shape(root, &Shape::Rect { x0: 50_000.0, x1: 240_000.0, y0: 10_000.0, y1: 200_000.0 }, "Cells").unwrap();
        let w = app.open_tab(1, cells).unwrap();
        let sub = app.session.commit_shape(w, &Shape::Rect { x0: 60_000.0, x1: 160_000.0, y0: 20_000.0, y1: 120_000.0 }, "Singlets").unwrap();
        let _ = app.open_tab(1, sub).unwrap();
        app.ws.options_open = true;
        run(&mut app, 20, None, Some("inspector"));
    }
}

/// A population opens on the axes its own gates are drawn on, with their scale, beside the graph of its parent.
#[test]
fn a_population_opens_where_its_gates_are_and_beside_its_parent() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    let (root, _) = ready_tab(&mut app, &ctx);
    let a = app.session.commit_shape(root, &Shape::Rect { x0: 0.0, x1: 150_000.0, y0: 0.0, y1: 80_000.0 }, "A").unwrap();
    let b = app.session.commit_shape(root, &Shape::Rect { x0: 10_000.0, x1: 90_000.0, y0: 0.0, y1: 50_000.0 }, "B").unwrap();
    let wa = app.open_tab(0, a).unwrap();
    let scale = ScaleSpec::Arcsinh { cofactor: 777.0 };
    {
        let w = app.session.window_mut(wa).unwrap();
        (w.x_chan, w.y_chan, w.x_scale, w.y_scale) = ("CD3-A".into(), "CD4-A".into(), scale.clone(), scale.clone());
    }
    app.session.commit_shape(wa, &Shape::Rect { x0: 0.5, x1: 2.0, y0: 0.5, y1: 2.0 }, "T").unwrap();
    // closed without its view being remembered: the gate alone says where to look
    app.session.close_window(wa);
    let again = app.open_tab(0, a).unwrap();
    let w = app.session.window(again).unwrap().clone();
    assert_eq!((w.x_chan.as_str(), w.y_chan.as_str(), &w.x_scale), ("CD3-A", "CD4-A", &scale));
    let g = app.session.gate_of(0, app.session.tree(0).find(&["A", "T"]).unwrap()).unwrap();
    assert!(super::graph::gate_on_axes(&g, &w), "the gate is in sight");
    // a remembered view comes back with its own scale
    {
        let w = app.session.window_mut(again).unwrap();
        (w.x_chan, w.x_scale) = ("SSC-A".into(), ScaleSpec::Arcsinh { cofactor: 12.0 });
    }
    app.session.remember_view(again);
    app.session.close_window(again);
    let third = app.open_tab(0, a).unwrap();
    let w = app.session.window(third).unwrap();
    assert_eq!((w.x_chan.as_str(), &w.x_scale), ("SSC-A", &ScaleSpec::Arcsinh { cofactor: 12.0 }));
    // the order of the graphs follows the gating: T goes between A and B
    let t = app.session.tree(0).find(&["A", "T"]).unwrap();
    let wb = app.open_tab(0, b).unwrap();
    let wt = app.open_tab(0, t).unwrap();
    assert_eq!(app.session.windows.iter().map(|w| w.id).collect::<Vec<_>>(), [root, third, wt, wb]);
}

/// A detached graph has the tile's header and the toolbar's icons, goes back with one button, and its channels can
/// be chosen by their curves.
#[test]
fn a_detached_graph_has_the_same_tools_and_goes_back() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    let (w, _) = ready_tab(&mut app, &ctx);
    app.ws.detached.insert(w);
    for _ in 0..6 {
        pointer(&mut app, &ctx, vec![]);
    }
    let said = drawn_text(&frame(&mut app, &ctx));
    for old in ["↶ Undo", "⧉ Detach", "⚙ Options", "↖", "⬠", "Y axis"] {
        assert!(!said.iter().any(|t| t == old), "{old} is from the old window");
    }
    assert!(said.iter().any(|t| t == "All Events in each channel"), "{said:?}");
    // CD4 on Y, then CD3 on X
    let at = |ctx: &egui::Context, what: &'static str, k: usize| ctx.read_response(egui::Id::new((what, w, k))).expect("a channel").rect.center();
    let click = |app: &mut App, p: Pos2| {
        for ev in [vec![egui::Event::PointerMoved(p)], vec![button(p, true)], vec![button(p, false)]] {
            pointer(app, &ctx, ev);
        }
    };
    let p = at(&ctx, "sheet_y", 1);
    click(&mut app, p);
    let p = at(&ctx, "sheet_chan", 0);
    click(&mut app, p);
    let g = app.session.window(w).unwrap();
    assert_eq!((g.x_chan.as_str(), g.y_chan.as_str()), ("CD3-A", "CD4-A"));
    // X asked for the channel that is on Y: they change places
    let p = at(&ctx, "sheet_chan", 1);
    click(&mut app, p);
    let g = app.session.window(w).unwrap();
    assert_eq!((g.x_chan.as_str(), g.y_chan.as_str()), ("CD4-A", "CD3-A"));
    assert_eq!(app.ws.tab, Tab::Graph(w));
    // the button that puts it back sits just left of the close button
    let c = app.ws.graphs[&w].canvas_rect.unwrap();
    let area = ctx.memory(|m| m.area_rect(egui::Id::new(("g_detached", w)))).unwrap();
    assert!(area.contains_rect(c.shrink(2.0)), "the plot stays inside its window: {c:?} in {area:?}");
    let mut x = area.right() - 12.0;
    while app.ws.detached.contains(&w) && app.session.window(w).is_some() && x > area.right() - 80.0 {
        x -= 22.0 + 8.0;
        click(&mut app, Pos2::new(x, area.top() + 16.0));
    }
    assert!(app.session.window(w).is_some() && !app.ws.detached.contains(&w), "back among the graphs");
}

#[test]
fn a_dye_name_is_shortened_without_losing_its_number() {
    use super::panel_builder::short_dye;
    assert_eq!(["Brilliant Violet 421", "Brilliant Ultraviolet 395", "Alexa Fluor 700", "PE-Cy7"].map(short_dye), ["BV421", "BUV395", "AF700", "PE-Cy7"]);
}

// ---- cytometer measurements (measure_view.rs) ----------------------------------------------------------------

/// Five dyes on one marker at stain indexes 20 to 400 and an unstained tube; the FITC tube's negatives are widened.
fn stain_tubes() -> App {
    let mut rng = Rng::new(17);
    let mut normal = move || sf_core::distrib::norm_ppf(rng.next_f64() * 0.9998 + 0.0001);
    let dets = ["FITC-A", "PE-A", "APC-A", "BV421-A", "BV711-A", "BV605-A"];
    let chans: Vec<&str> = std::iter::once("FSC-A").chain(dets).collect();
    let si = [20.0, 200.0, 60.0, 400.0, 30.0, 90.0];
    let mut app = App::new();
    for tube in 0..7usize {
        let ev: Vec<f32> = (0..6_000)
            .flat_map(|i| {
                let mut row = vec![50_000.0f32];
                row.extend((0..6).map(|k| {
                    let sd = if tube == 0 && k == 0 { 200.0 } else { 50.0 };
                    (100.0 + sd * normal() + if k == tube && i % 2 == 0 { 100.0 * si[k] * (1.0 + 0.1 * normal()) } else { 0.0 }) as f32
                }));
                row
            })
            .collect();
        let name = if tube == 6 { "Unstained.fcs".to_string() } else { format!("CD4 {}.fcs", dets[tube].trim_end_matches("-A")) };
        app.session.add_sample(LoadedSample::synthetic(&name, &chans, vec![262_144.0; 7], ev));
    }
    app
}

fn walk_tubes() -> App {
    let mut rng = Rng::new(9);
    let mut app = App::new();
    for v in [400.0f64, 450.0, 500.0, 550.0, 600.0, 650.0, 700.0] {
        let signal = 200.0 * (v / 400.0).powi(7);
        let ev: Vec<f32> = (0..5_000)
            .flat_map(|_| {
                let mut z = || sf_core::distrib::norm_ppf(rng.next_f64() * 0.9998 + 0.0001);
                [50_000.0f32, (signal * (1.0 + 0.04 * z()) + 40.0 * z()) as f32]
            })
            .collect();
        let mut s = LoadedSample::synthetic(&format!("walk_{v}.fcs"), &["FSC-A", "PE-A"], vec![262_144.0; 2], ev);
        for (k, val) in [("$PAR", "2".to_string()), ("$P1N", "FSC-A".into()), ("$P2N", "PE-A".into()), ("$P1V", "300".into()), ("$P2V", v.to_string())] {
            s.keywords.insert(k.into(), val);
        }
        app.session.add_sample(s);
    }
    app
}

/// Assays ▸ Brightness and Voltage: every number on the screen is the tool's.
#[test]
fn the_brightness_and_voltage_tabs_show_their_tools_numbers() {
    use super::assays_view::Tab as ATab;
    let ctx = egui::Context::default();
    let mut app = stain_tubes();
    app.set_headless();
    app.set_module(Module::Assays);
    app.assays.tab = ATab::Brightness;
    let text = drawn_text(&assays_settle(&mut app, &ctx));
    assert!(text.iter().any(|t| t == "Measure") && app.assays_reason().is_none(), "{text:?}");
    app.run_assay();
    let text = drawn_text(&assays_settle(&mut app, &ctx));
    let r = app.assays.bright.clone().expect("stain_index stores its report");
    assert_eq!(r.rows.len(), 6);
    let has = |text: &[String], w: &str| assert!(text.iter().any(|t| t.contains(w)), "missing {w:?} in {text:?}");
    for x in &r.rows {
        assert!((x.hist.iter().copied().fold(0f32, f32::max) - 1.0).abs() < 1e-6);
        has(&text, if x.unclean() { "too low" } else { "BV" });
        if !x.unclean() {
            has(&text, &super::measure_view::nice(x.sep.stain_index));
        }
    }
    assert_eq!(r.rows.iter().filter(|x| x.unclean()).map(|x| x.channel.as_str()).collect::<Vec<_>>(), ["FITC-A"]);
    assert!(r.rows.iter().all(|x| x.grade.is_none()));
    // ticking the box grades what is there, as the tool would
    app.assays.same_antigen = true;
    let (tool, input) = app.assays_input();
    let out = app.run_tool(tool, &input);
    assert!(out.text.contains("brightness 5 of 5"), "{}", out.text);
    app.assays.b_pick = Some(0);
    let text = drawn_text(&assays_settle(&mut app, &ctx));
    has(&text, "5 of 5");
    has(&text, "Width against unstained");
    let tsv = app.assays.bright.as_ref().unwrap().tsv();
    assert!(tsv.lines().count() == 7 && tsv.lines().all(|l| l.matches('\t').count() == 10), "{tsv}");

    // the two populations of a gate leave the screen alone; a workspace without controls says what is missing
    let mut plain = app_with_sample();
    plain.assays.tab = ATab::Brightness;
    assert!(plain.assays_reason().unwrap().contains("named after their dye"));
    plain.assays.tab = ATab::Voltage;
    assert!(plain.assays_reason().unwrap().contains("three or more voltages"));

    let mut app = walk_tubes();
    app.set_headless();
    app.set_module(Module::Assays);
    app.assays.tab = ATab::Voltage;
    assays_settle(&mut app, &ctx);
    app.assays.v_channel = "PE-A".into();
    assert_eq!(app.assays_reason(), None);
    app.run_assay();
    let text = drawn_text(&assays_settle(&mut app, &ctx));
    let v = app.assays.volt.clone().expect("voltage_walk stores its report");
    let (tool, input) = app.assays_input();
    let out = app.run_tool(tool, &input).text;
    let (a, b) = (v.by_spread.unwrap(), v.by_median.unwrap());
    assert!(out.contains(&format!("at: {a:.0} V.")) && out.contains(&format!("at: {b:.0} V.")), "{out}");
    has(&text, &format!("{a:.0} V: clear of the noise"));
    has(&text, "electronic noise");
    assert_eq!(v.steps.len(), 7);
    assert!(v.steps.windows(2).all(|w| w[0].noise_pct > w[1].noise_pct), "{:?}", v.steps.iter().map(|s| s.noise_pct).collect::<Vec<_>>());
}

/// The spread panel: a dye that three others explain is named with its factor, and a click says what helps.
#[test]
fn the_spread_of_a_panel_is_drawn_and_answers_a_click() {
    let col = [[1.0, 0.2, 0.0, 0.0], [0.0, 0.2, 1.0, 0.0], [0.7, 0.35, 0.7, 0.0], [0.0, 0.0, 0.0, 1.0]];
    let m: Vec<f64> = (0..4).flat_map(|i| (0..4).map(move |j| col[j][i])).collect();
    let names: Vec<String> = ["A", "B", "Sum", "Free"].iter().map(|s| s.to_string()).collect();
    let ctx = egui::Context::default();
    let show = |events: Vec<egui::Event>| {
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(900.0, 400.0))), events, ..Default::default() };
        drawn_text(&ctx.run(input, |c| {
            egui::CentralPanel::default().show(c, |ui| super::measure_view::spread_widths(ui, "t", &names, &m, 4));
        }))
    };
    show(vec![]);
    let text = show(vec![]);
    let h = sf_core::panel::hotspots(&m, 4, 4).unwrap();
    assert!(text.contains(&format!("{:.1}×", h.sif[2])) && !text.iter().any(|t| t == "Free") && text.iter().any(|t| t.contains("The other 1 stay")), "{text:?}");
    let at = Pos2::new(60.0, 30.0);
    let press = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
    show(vec![egui::Event::PointerMoved(at)]);
    show(vec![press(true)]);
    show(vec![press(false)]);
    let text = show(vec![]);
    let (left, q) = super::measure_view::best_removal(&h, 2).unwrap();
    assert!(text.contains(&format!("without {}: {left:.1}×", names[q])), "{text:?}");
}

/// Light and dark pictures of these screens (`SF_SNAPSHOT_DIR`); the Panel Builder needs STREAMFLOW_DYE_LIBRARY.
#[test]
#[ignore]
fn measurement_pictures() {
    use super::assays_view::Tab as ATab;
    let out = std::env::var_os("SF_SNAPSHOT_DIR").map(std::path::PathBuf::from).unwrap_or_else(|| std::env::temp_dir().join("sf-snapshots"));
    std::fs::create_dir_all(&out).unwrap();
    for dark in [false, true] {
        let shoot = |app: &mut App, name: &str, h: usize| {
            let ctx = egui::Context::default();
            let mut snap = super::snapshot::Snapshotter::default();
            app.theme_choice = if dark { theme::Choice::Dark } else { theme::Choice::Light };
            for k in 0..14 {
                let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1440.0, h as f32))), time: Some(1.0 + k as f64 * 0.05), ..Default::default() };
                let o = ctx.run(input, |c| app.show(c));
                snap.update(&o.textures_delta);
                if k == 13 {
                    super::snapshot::write_png(&out.join(format!("measure-{name}-{}.png", if dark { "dark" } else { "light" })), 1440, h, &snap.render(&ctx, &o, 1440, h)).unwrap();
                }
            }
        };
        let mut app = stain_tubes();
        app.set_module(Module::Assays);
        app.assays.tab = ATab::Brightness;
        shoot(&mut app, "ready", 900);
        // a new window needs a new app: the theme is set once per app
        let mut app = stain_tubes();
        app.set_module(Module::Assays);
        app.assays.tab = ATab::Brightness;
        app.assays.same_antigen = true;
        let (t, i) = app.assays_input();
        assert!(!app.run_tool(t, &i).is_error);
        app.assays.b_pick = Some(1);
        shoot(&mut app, "brightness", 900);
        let mut app = walk_tubes();
        app.set_module(Module::Assays);
        app.assays.tab = ATab::Voltage;
        app.assays.v_channel = "PE-A".into();
        let (t, i) = app.assays_input();
        assert!(!app.run_tool(t, &i).is_error);
        shoot(&mut app, "voltage", 900);
        let mut app = app_with_sample();
        app.set_module(Module::PanelDesigner);
        app.pb_suggest();
        shoot(&mut app, "builder", 2600);
    }
}

/// Four single stains and an unstained tube; PE throws light and its noise into FITC, BV421 into nothing.
fn double_stain_tubes(with_unstained: bool) -> App {
    let mut rng = Rng::new(23);
    let mut z = move || sf_core::distrib::norm_ppf(rng.next_f64() * 0.9998 + 0.0001);
    let dets = ["FSC-A", "FITC-A", "PE-A", "APC-A", "BV421-A"];
    let spec = [[1.0, 0.1, 0.0, 0.0], [0.5, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];
    let mut app = App::new();
    let names = ["CD3 FITC.fcs", "CD4 PE.fcs", "CD8 APC.fcs", "CD19 BV421.fcs", "Unstained.fcs"];
    for (tube, name) in names.iter().enumerate().take(if with_unstained { 5 } else { 4 }) {
        let mut ev: Vec<f32> = Vec::new();
        for i in 0..4000 {
            let amount = if tube < 4 && i % 2 == 0 { 20_000.0 * (0.2 * z()).exp() } else { 0.0 };
            ev.push(50_000.0);
            for d in 0..4 {
                let m = if tube < 4 { amount * spec[tube][d] } else { 0.0 };
                ev.push((100.0 + m + z() * (400.0 + 4.0 * m).sqrt()) as f32);
            }
        }
        app.session.add_sample(LoadedSample::synthetic(name, &dets, vec![262_144.0; 5], ev));
    }
    app
}

/// Panel Builder ▸ Rehearse two colours reads the workspace's single stains, opens on the worst pair, dims a colour
/// by its cloud, its axis mark or the arrow keys, and gives an agent the same numbers.
#[test]
fn two_single_stains_are_rehearsed_as_a_double_stain() {
    use super::panel_builder::{Act, Tab};
    let ctx = egui::Context::default();
    let mut app = double_stain_tubes(true);
    app.set_headless();
    app.set_module(Module::PanelDesigner);
    app.pb.tab = Tab::Rehearse;
    let text = drawn_text(&assays_settle(&mut app, &ctx));
    let has = |text: &[String], w: &str| assert!(text.iter().any(|t| t.contains(w)), "missing {w:?} in {text:?}");
    has(&text, "4 single stains");
    has(&text, "6 double stains");
    // FITC beside PE is the pair in trouble, and it is the one shown
    has(&text, "FITC beside PE");
    let (a, b) = app.pb.reh.pick.unwrap();
    assert_eq!((a, b), (0, 1));
    // full brightness: seen; at 2 % of the tube PE hides it, and beside APC it does not
    let ask = |app: &mut App, q: &str| { let o = app.run_tool("rehearse_double_stain", &j(q)); assert!(!o.is_error, "{}", o.text); o.text };
    assert!(ask(&mut app, r#"{"dye":"FITC","beside":"PE"}"#).contains("stays clear"));
    let t = ask(&mut app, r#"{"dye":"FITC","beside":"PE","dye_brightness_pct":1.5}"#);
    assert!(t.contains("PE hides FITC"), "{t}");
    let t = ask(&mut app, r#"{"dye":"FITC","beside":"APC","dye_brightness_pct":1.5}"#);
    assert!(t.contains("stays clear"), "{t}");
    let t = ask(&mut app, "{}");
    assert!(t.contains("FITC beside PE: ") && !t.contains("APC beside"), "{t}");
    for bad in [r#"{"dye":"FITC"}"#, r#"{"dye":"FITC","beside":"FITC"}"#, r#"{"dye":"BB515","beside":"PE"}"#, r#"{"dye":"FITC","beside":"PE","dye_brightness_pct":0}"#] {
        assert!(app.run_tool("rehearse_double_stain", &j(bad)).is_error, "{bad}");
    }
    // the brightness stays with the dye; the button goes back to the tubes
    has(&drawn_text(&assays_settle(&mut app, &ctx)), "Back to the tubes");
    app.pb_apply(vec![Act::Dim("FITC".into(), 1.0), Act::Rehearse("PE".into(), "FITC".into())]);
    let text = drawn_text(&assays_settle(&mut app, &ctx));
    has(&text, "PE beside FITC");
    assert!(!text.iter().any(|t| t == "Back to the tubes"));
    // a mark on the axis takes the focus by a click, and the arrows dim it
    app.pb_apply(vec![Act::Rehearse("FITC".into(), "PE".into())]);
    assays_settle(&mut app, &ctx);
    let mark = |ctx: &egui::Context| -> Vec<Rect> { ctx.viewport(|v| v.this_pass.widgets.layers().flat_map(|(_, w)| w.iter()).filter(|w| w.sense.click && w.sense.drag && w.rect.width() == 22.0 && w.rect.height() == 22.0).map(|w| w.rect).collect()) };
    let m = mark(&ctx);
    assert_eq!(m.len(), 2, "{m:?}");
    let run = |app: &mut App, events: Vec<egui::Event>| { let _ = ctx.run(egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1500.0, 1600.0))), events, ..Default::default() }, |c| app.show(c)); };
    let button = |pos: Pos2, pressed: bool| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
    let p = m[0].center();
    run(&mut app, vec![egui::Event::PointerMoved(p)]);
    run(&mut app, vec![button(p, true)]);
    run(&mut app, vec![button(p, false)]);
    run(&mut app, vec![egui::Event::Key { key: egui::Key::ArrowDown, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() }]);
    run(&mut app, vec![]);
    let f = app.pb.reh.bright["FITC"];
    assert!((f - 1.0 / 1.15).abs() < 0.03, "{f}");
    // the cloud itself is taken hold of: down dims the first colour, the second stays
    let from = Pos2::new(m[0].center().x + 0.35 * (m[1].center().x - m[0].center().x), mark(&ctx)[0].center().y);
    run(&mut app, vec![egui::Event::PointerMoved(from)]);
    run(&mut app, vec![button(from, true)]);
    for k in 1..=6 {
        run(&mut app, vec![egui::Event::PointerMoved(from + egui::vec2(0.0, 20.0 * k as f32))]);
    }
    run(&mut app, vec![button(from + egui::vec2(0.0, 120.0), false)]);
    run(&mut app, vec![]);
    let g = app.pb.reh.bright["FITC"];
    assert!(g < 0.5 * f, "{f} -> {g}");
    assert!(app.pb.reh.bright.get("PE").copied().unwrap_or(1.0) == 1.0);
    // let go, it stays where it is
    run(&mut app, vec![egui::Event::PointerMoved(from)]);
    run(&mut app, vec![]);
    assert_eq!(app.pb.reh.bright["FITC"], g);
}

/// Without single stains the tab says what to load; without an unstained tube the tubes' own negatives serve, and
/// the screen says so. Both at every width without anything cut.
#[test]
fn the_rehearsal_says_what_it_lacks_and_fits_every_width() {
    use super::panel_builder::Tab;
    let ctx = egui::Context::default();
    let mut empty = app_with_sample();
    empty.set_headless();
    empty.set_module(Module::PanelDesigner);
    empty.pb.tab = Tab::Rehearse;
    let text = drawn_text(&assays_settle(&mut empty, &ctx));
    assert!(text.iter().any(|t| t.contains("Load the single-stain tubes")), "{text:?}");
    assert!(empty.run_tool("rehearse_double_stain", &j("{}")).is_error);
    let ctx = egui::Context::default();
    let mut app = double_stain_tubes(false);
    app.set_headless();
    app.set_module(Module::PanelDesigner);
    app.pb.tab = Tab::Rehearse;
    let text = drawn_text(&assays_settle(&mut app, &ctx));
    assert!(text.iter().any(|t| t.contains("no unstained tube")), "{text:?}");
    for wpx in [960.0, 1280.0, 1490.0, 1900.0] {
        let mut out = None;
        for _ in 0..3 {
            out = Some(ctx.run(egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(wpx, 900.0))), ..Default::default() }, |c| app.show(c)));
        }
        for c in &out.unwrap().shapes {
            if let egui::Shape::Text(t) = &c.shape {
                let r = t.visual_bounding_rect();
                assert!(t.angle != 0.0 || !(r.right() > c.clip_rect.right() + 2.0 && r.left() < c.clip_rect.right() - 2.0), "{wpx}: {:?} cut at {r:?}, area {:?}", t.galley.text(), c.clip_rect);
            }
        }
    }
}

/// Frames with the pointer going down at `from`, moving to `to` and let go there.
fn drag_pointer(app: &mut App, ctx: &egui::Context, from: Pos2, to: Pos2) {
    let button = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
    let steps = [vec![egui::Event::PointerMoved(from)], vec![button(from, true)], vec![egui::Event::PointerMoved(from + (to - from) * 0.5)], vec![egui::Event::PointerMoved(to)], vec![button(to, false)], vec![]];
    for events in steps {
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1440.0, 1000.0))), events, ..Default::default() };
        let _ = ctx.run(input, |c| app.show(c));
    }
}

#[test]
fn a_plot_of_an_analysis_screen_is_dragged_to_size_and_goes_into_a_window_that_outlives_its_screen() {
    use super::plot_panel;
    let ctx = egui::Context::default();
    let mut app = two_sample_app();
    app.ana.sample = 0;
    app.ana.annexin_channel = "CD3-A".into();
    app.ana.pi_channel = "CD4-A".into();
    app.run_apoptosis();
    app.module = Module::Apoptosis;
    let still = |app: &mut App| drag_pointer(app, &ctx, Pos2::new(1.0, 1.0), Pos2::new(1.0, 1.0));
    still(&mut app);

    // it opens compact, never as wide as the screen
    let r = plot_panel::last_rect(&ctx, "apoptosis").expect("the plot was drawn");
    assert_eq!(r.size(), egui::vec2(480.0, 470.0));
    let next: f32 = ctx.data(|d| d.get_temp(egui::Id::new(("next at", "apoptosis")))).unwrap();
    assert!(next >= r.bottom(), "what follows the plot lies on it: {next} in {r:?}");
    // the right edge changes the width alone, the bottom edge the height alone, the corner both
    drag_pointer(&mut app, &ctx, Pos2::new(r.right() - 1.0, r.center().y), Pos2::new(r.right() + 119.0, r.center().y + 30.0));
    let wide = plot_panel::last_rect(&ctx, "apoptosis").unwrap();
    assert!((wide.width() - 600.0).abs() < 1.5 && wide.height() == 470.0, "{wide:?}");
    drag_pointer(&mut app, &ctx, Pos2::new(wide.center().x, wide.bottom() - 1.0), Pos2::new(wide.center().x + 40.0, wide.bottom() - 101.0));
    let low = plot_panel::last_rect(&ctx, "apoptosis").unwrap();
    assert!((low.height() - 370.0).abs() < 1.5 && low.width() == wide.width(), "{low:?}");
    drag_pointer(&mut app, &ctx, low.max - egui::vec2(4.0, 4.0), low.max - egui::vec2(104.0, 54.0));
    let small = plot_panel::last_rect(&ctx, "apoptosis").unwrap();
    assert!((small.width() - 500.0).abs() < 1.5 && (small.height() - 320.0).abs() < 1.5, "{small:?}");

    // a threshold line is dragged on the plot, and every event is counted again
    let was = app.ana.apop.as_ref().unwrap().1.annexin_threshold;
    let f = plot_panel::last_field(&ctx, "apoptosis").unwrap();
    let cof = app.ana.cofactor;
    let x = f.to_screen((was / cof).asinh(), f.y0).x;
    drag_pointer(&mut app, &ctx, Pos2::new(x, f.rect.top() + 60.0), Pos2::new(x + 40.0, f.rect.top() + 60.0));
    let now = app.ana.apop.as_ref().unwrap().1.annexin_threshold;
    let want = cof * f.to_data(Pos2::new(x + 40.0, f.rect.top())).0.sinh();
    assert!((now - want).abs() < want.abs() * 0.02 + 1.0, "{was} -> {now}, wanted {want}; {} at {x} in {:?}", app.status, f.rect);

    // out into its own window: it stays when another screen opens, and closes with the samples
    plot_panel::take_out(&ctx, "apoptosis");
    still(&mut app);
    assert!(plot_panel::is_out(&ctx, "apoptosis"));
    app.module = Module::Statistics;
    still(&mut app);
    assert!(plot_panel::is_out(&ctx, "apoptosis"));
    app.session = crate::session::Session::new();
    still(&mut app);
    assert!(!plot_panel::is_out(&ctx, "apoptosis"));
}

/// Light and dark pictures of the analysis plots on real files (`SF_SNAPSHOT_DIR`; `SF_CYCLE_FCS` names a DNA-stained
/// file with PI-A).
#[test]
#[ignore]
fn analysis_plot_pictures() {
    let out = std::env::var_os("SF_SNAPSHOT_DIR").map(std::path::PathBuf::from).unwrap_or_else(|| std::env::temp_dir().join("sf-snapshots"));
    std::fs::create_dir_all(&out).unwrap();
    let dual = sf_fcs::test_assets().join("fcs/dual stain");
    let stained: Vec<std::path::PathBuf> = ["Unstained.fcs", "dual-stain-pe-fitc.fcs", "annexin alone.fcs", "pe alone.fcs"].iter().map(|f| dual.join(f)).collect();
    for dark in [false, true] {
        let shoot = |app: &mut App, ctx: &egui::Context, snap: &mut super::snapshot::Snapshotter, name: &str, key: Option<&str>| {
            app.theme_choice = if dark { theme::Choice::Dark } else { theme::Choice::Light };
            for k in 0..14 {
                if let (5, Some(key)) = (k, key) {
                    super::plot_panel::take_out(ctx, key);
                }
                let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1440.0, 900.0))), time: Some(1.0 + k as f64 * 0.05), ..Default::default() };
                let o = ctx.run(input, |c| app.show(c));
                snap.update(&o.textures_delta);
                if k == 13 {
                    super::snapshot::write_png(&out.join(format!("plot-{name}-{}.png", if dark { "dark" } else { "light" })), 1440, 900, &snap.render(ctx, &o, 1440, 900)).unwrap();
                }
            }
        };
        if let Some(file) = std::env::var_os("SF_CYCLE_FCS") {
            let (ctx, mut snap, mut app) = (egui::Context::default(), super::snapshot::Snapshotter::default(), App::new());
            crate::cli::load_inputs(&mut app, &[file.into()]).unwrap();
            let a = app.run_tool("run_cell_cycle", &j(r#"{"sample":0,"channel":"PI-A"}"#));
            assert!(!a.is_error, "{}", a.text);
            shoot(&mut app, &ctx, &mut snap, "cycle", None);
            shoot(&mut app, &ctx, &mut snap, "cycle-window", Some("cell cycle"));
        }
        if stained.iter().all(|f| f.is_file()) {
            let (ctx, mut snap, mut app) = (egui::Context::default(), super::snapshot::Snapshotter::default(), App::new());
            crate::cli::load_inputs(&mut app, &stained).unwrap();
            assert!(!app.run_tool("run_apoptosis", &j(r#"{"sample":1,"annexin_channel":"FITC-A","viability_channel":"PE-A","control_sample":0}"#)).is_error);
            shoot(&mut app, &ctx, &mut snap, "apoptosis", None);
            app.run_tool("create_sample_group", &j(r#"{"name":"Stained","samples":[1,2]}"#));
            app.run_tool("create_sample_group", &j(r#"{"name":"Other","samples":[0,3]}"#));
            assert!(!app.run_tool("compare_groups", &j(r#"{"groups":["Stained","Other"],"metric":"median","channel":"FITC-A"}"#)).is_error);
            app.set_module(Module::StatsComparison);
            shoot(&mut app, &ctx, &mut snap, "compare", None);
            assert!(!app.run_tool("run_kinetics", &j(r#"{"channel":"FITC-A"}"#)).is_error);
            app.set_module(Module::Kinetic);
            shoot(&mut app, &ctx, &mut snap, "kinetics", None);
        }
        // three divisions of a dye, made here
        let mut rng = sf_core::rng::Rng::new(4);
        let mut normal = move || (-2.0 * rng.next_f64().max(1e-300).ln()).sqrt() * (2.0 * std::f64::consts::PI * rng.next_f64()).cos();
        let dye: Vec<f64> = (0..30_000).map(|i| (50_000.0 / 2f64.powi([0, 1, 1, 2, 2, 2, 3, 3, 4][i % 9])) * (0.14 * normal()).exp()).collect();
        let (ctx, mut snap, mut app) = (egui::Context::default(), super::snapshot::Snapshotter::default(), two_sample_app());
        app.ana.prolif_channel = "CD3-A".into();
        app.ana.prolif = Some(("made for this picture".into(), sf_core::analysis::proliferation(&dye, 8, None).unwrap()));
        app.module = Module::Proliferation;
        shoot(&mut app, &ctx, &mut snap, "proliferation", None);
    }
}

#[test]
fn a_gate_dragged_in_the_tree_is_copied_under_the_population_or_the_sample_it_is_dropped_on() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    let other: Vec<f32> = app.session.sample(0).events.to_vec();
    app.session.add_sample(LoadedSample::synthetic("other.fcs", &["FSC-A", "SSC-A", "CD3-A", "CD4-A"], vec![262_144.0; 4], other));
    let add = |app: &mut App, up: usize, name: &str, ch: &str, hi: f64| app.session.add_gate_set(0, up, vec![(name.to_string(), Gate::interval(ch, 0.0, hi).unwrap())]).unwrap()[0];
    let cells = add(&mut app, GateTree::ROOT, "Lymphs", "FSC-A", 100_000.0);
    let big = add(&mut app, GateTree::ROOT, "Monos", "SSC-A", 50_000.0);
    let t = add(&mut app, cells, "Tcells", "CD3-A", 9000.0);
    add(&mut app, t, "Helpers", "CD4-A", 9000.0);
    settle(&mut app, &ctx);
    let at = |app: &mut App, w: &str| left_text(app, &ctx, w) + egui::vec2(10.0, 0.0);
    // onto a population: the gate and the one below it, and one Ctrl+Z takes them back
    let (a, b) = (at(&mut app, "Tcells"), at(&mut app, "Monos"));
    drag(&mut app, &ctx, a, b);
    let made = app.session.tree(0).find(&["Monos", "Tcells"]).unwrap_or_else(|| panic!("{}", app.status));
    assert!(app.session.tree(0).find(&["Monos", "Tcells", "Helpers"]).is_some() && app.session.tree(0).is_alive(t), "a copy, the first stays");
    let want = app.session.sample(0).events.chunks(4).filter(|e| (0.0..50_000.0).contains(&e[1]) && (0.0..9000.0).contains(&e[2])).count();
    assert_eq!(app.session.count(0, made), want, "the same limits on the other cells");
    assert!(app.ws.gate_clip.is_none(), "the clipboard is left alone");
    app.session.undo(0);
    assert!(app.session.tree(0).find(&["Monos", "Tcells"]).is_none() && app.session.tree(0).find(&["Lymphs", "Tcells", "Helpers"]).is_some());
    settle(&mut app, &ctx);
    // onto its own parent or below itself nothing happens; Escape gives it up
    let before = app.tree_rows(0).len();
    let (a, own, below) = (at(&mut app, "Tcells"), at(&mut app, "Lymphs"), at(&mut app, "Helpers"));
    drag(&mut app, &ctx, a, own);
    drag(&mut app, &ctx, a, below);
    assert_eq!(app.tree_rows(0).len(), before);
    let b = at(&mut app, "Monos");
    pointer(&mut app, &ctx, vec![egui::Event::PointerMoved(a)]);
    pointer(&mut app, &ctx, vec![button(a, true)]);
    pointer(&mut app, &ctx, vec![egui::Event::PointerMoved(b)]);
    pointer(&mut app, &ctx, vec![egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() }]);
    pointer(&mut app, &ctx, vec![button(b, false)]);
    settle(&mut app, &ctx);
    assert_eq!(app.tree_rows(0).len(), before, "{}", app.status);
    // onto a sample of the list above the tree
    let (a, b) = (at(&mut app, "Monos"), at(&mut app, "other"));
    drag(&mut app, &ctx, a, b);
    assert!(app.session.tree(1).find(&["Monos"]).is_some(), "{}", app.status);
    assert!(app.session.tree(0).is_alive(big));
    // a plain click still selects, a double click still opens
    let c = at(&mut app, "Lymphs");
    drag(&mut app, &ctx, c, c);
    assert_eq!(app.session.selected, Some((0, cells)));
}

#[test]
fn the_densest_share_of_a_smear_is_gated() {
    let mut app = App::new();
    let mut rng = Rng::new(5);
    let mut g = move || (-2.0 * rng.next_f64().max(1e-300).ln()).sqrt() * (2.0 * std::f64::consts::PI * rng.next_f64()).cos();
    let ev: Vec<f32> = (0..8000).flat_map(|_| { let a = g(); [(60_000.0 + 15_000.0 * a) as f32, (40_000.0 + 8_000.0 * a + 5_000.0 * g()) as f32] }).collect();
    app.session.add_sample(LoadedSample::synthetic("coli.fcs", &["FSC-A", "SSC-A"], vec![262_144.0; 2], ev));
    let r = app.run_tool("gate_densest", &j(r#"{"sample":0,"name":"Core","x_channel":"FSC-A","y_channel":"SSC-A","keep_percent":50}"#));
    assert!(!r.is_error, "{}", r.text);
    let n = app.session.count(0, app.session.tree(0).find(&["Core"]).unwrap());
    assert!((3900..=4150).contains(&n), "{n}: {}", r.text);
    assert!(app.run_tool("gate_densest", &j(r#"{"sample":0,"name":"Core","x_channel":"FSC-A","y_channel":"SSC-A"}"#)).is_error, "the name is taken");
    assert!(app.run_tool("gate_densest", &j(r#"{"sample":0,"name":"All","x_channel":"FSC-A","y_channel":"SSC-A","keep_percent":0}"#)).is_error);
}

/// Three dyes on five detectors, counting noise and cells that differ in their emission: the width predicted from the
/// single stains is the one the stained sample has.
#[test]
fn spread_measured_on_single_stains_predicts_a_stained_sample() {
    let sig = [[1.0, 0.5, 0.1, 0.0, 0.0], [0.4, 1.0, 0.5, 0.1, 0.0], [0.0, 0.1, 0.5, 1.0, 0.3]];
    let mut rng = Rng::new(8);
    let mut g = move || (-2.0 * rng.next_f64().max(1e-300).ln()).sqrt() * (2.0 * std::f64::consts::PI * rng.next_f64()).cos();
    let mut app = App::new();
    let mut tube = |app: &mut App, name: &str, amount: &dyn Fn(usize) -> [f64; 3]| {
        let ev: Vec<f32> = (0..6000)
            .flat_map(|i| {
                let a = amount(i);
                let mut row = vec![50_000.0f32, 20_000.0];
                for j in 0..5 {
                    let light: f64 = (0..3).map(|k| a[k] * sig[k][j]).sum();
                    row.push((light + (400.0 + 4.0 * light).sqrt() * g()) as f32);
                }
                row
            })
            .collect();
        app.session.add_sample(LoadedSample::synthetic(name, &["FSC-A", "SSC-A", "V1-A", "V2-A", "V3-A", "V4-A", "V5-A"], vec![4_194_304.0; 7], ev));
    };
    for k in 0..3 {
        tube(&mut app, &format!("{} alone.fcs", ["BV421", "BV510", "BV605"][k]), &|i| { let mut a = [0.0; 3]; if i % 2 == 0 { a[k] = 2_000.0 + 10.0 * (i % 3000) as f64; } a });
    }
    tube(&mut app, "stained.fcs", &|_| [20_000.0, 0.0, 5_000.0]);
    let r = app.run_tool("measure_spread", &j(r#"{"controls":[{"sample":0,"dye":"BV421"},{"sample":1,"dye":"BV510"},{"sample":2,"dye":"BV605"}],"sample":3}"#));
    assert!(!r.is_error, "{}", r.text);
    let l = r.text.lines().find(|l| l.starts_with("  BV510: median")).unwrap();
    let num = |key: &str| -> f64 { l.split(key).nth(1).unwrap().trim().split([',', ' ']).next().unwrap().replace('k', "e3").parse().unwrap() };
    let (p, s) = (num("predicted SD "), num("seen "));
    assert!((p / s - 1.0).abs() < 0.1 && l.contains("mostly from BV421"), "{l}");
    assert!(app.run_tool("measure_spread", &j(r#"{"controls":[{"sample":0,"dye":"BV421"}]}"#)).is_error);
}
